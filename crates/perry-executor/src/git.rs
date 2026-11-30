//! Plain `git` commands on one checkout (no libgit2).
//!
//! Each command runs with `GIT_DIR` and `GIT_WORK_TREE` set to the checkout. Inherited `GIT_*`
//! variables are removed. The global and system config are off, and hooks are off, so that the
//! user's own git setup cannot change the result.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use tokio::process::Command;

use crate::error::{Error, Result};

#[cfg(windows)]
const NULL_DEVICE: &str = "NUL";
#[cfg(not(windows))]
const NULL_DEVICE: &str = "/dev/null";

/// The name of the control directory in a checkout (the exec log, a marker file).
pub const CONTROL_DIR: &str = ".perry-exec";

/// Make sure the control directory of a checkout is a real directory in the checkout. A snapshot
/// can hold a symbolic link or a file with that name. This removes it and makes the directory,
/// so that the executor never writes through a link.
pub fn ensure_control_dir(checkout: &Path) -> std::io::Result<PathBuf> {
    let dir = checkout.join(CONTROL_DIR);
    match std::fs::symlink_metadata(&dir) {
        Ok(meta) if meta.is_dir() && !meta.file_type().is_symlink() => return Ok(dir),
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_dir() {
                // A symbolic link to a directory needs `remove_dir` on Windows.
                std::fs::remove_file(&dir).or_else(|_| std::fs::remove_dir(&dir))?;
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    std::fs::create_dir(&dir)?;
    Ok(dir)
}

/// The ref of the snapshot that was checked out last.
const REF_CURRENT: &str = "refs/perry/snapshot";
/// The ref of the snapshot before it. It is the base of the next incremental bundle, so it
/// stays in the repository.
const REF_PREVIOUS: &str = "refs/perry/previous";
const REF_INCOMING: &str = "refs/perry/incoming";
const REF_RESULT: &str = "refs/perry/result";

const IDENTITY: [(&str, &str); 4] = [
    ("GIT_AUTHOR_NAME", "perry-executor"),
    ("GIT_AUTHOR_EMAIL", "perry-executor@localhost"),
    ("GIT_COMMITTER_NAME", "perry-executor"),
    ("GIT_COMMITTER_EMAIL", "perry-executor@localhost"),
];

/// The output of a git command that succeeded.
#[derive(Debug)]
pub struct Output {
    pub stdout: String,
}

/// One checkout directory (the work tree). Its repository is `<dir>/.git`.
#[derive(Debug, Clone)]
pub struct Git {
    dir: PathBuf,
}

/// The result of a sync back.
#[derive(Debug)]
pub struct ResultBundle {
    pub commit: String,
    pub bundle: Vec<u8>,
}

impl Git {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn command(&self, envs: &BTreeMap<&str, String>) -> Command {
        let mut cmd = Command::new("git");
        for (key, _) in std::env::vars_os() {
            if key.to_string_lossy().starts_with("GIT_") {
                cmd.env_remove(key);
            }
        }
        cmd.current_dir(&self.dir)
            .env("GIT_DIR", self.dir.join(".git"))
            .env("GIT_WORK_TREE", &self.dir)
            .env("GIT_CONFIG_GLOBAL", NULL_DEVICE)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_OPTIONAL_LOCKS", "0")
            .arg("-c")
            .arg(format!("core.hooksPath={NULL_DEVICE}"))
            .stdin(Stdio::null())
            .kill_on_drop(true);
        for (k, v) in envs {
            cmd.env(k, v);
        }
        cmd
    }

    /// Run `git <args>`. A non-zero status is an error with the text of stderr.
    pub async fn run(&self, args: &[&str]) -> Result<Output> {
        self.run_env(args, &BTreeMap::new()).await
    }

    async fn run_env(&self, args: &[&str], envs: &BTreeMap<&str, String>) -> Result<Output> {
        let out = self
            .command(envs)
            .args(args)
            .output()
            .await
            .map_err(|e| Error::Git(format!("cannot run git: {e}")))?;
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr);
            return Err(Error::Git(format!(
                "git {} failed ({}): {}",
                args.first().copied().unwrap_or(""),
                out.status,
                stderr.trim()
            )));
        }
        Ok(Output {
            stdout: String::from_utf8_lossy(&out.stdout).trim().to_owned(),
        })
    }

    /// Make the repository when it does not exist.
    pub async fn ensure_repo(&self) -> Result<()> {
        tokio::fs::create_dir_all(&self.dir).await?;
        if !self.dir.join(".git").join("HEAD").exists() {
            self.run(&["init", "-q"]).await?;
        }
        // The control directory is ignored, so `git clean` and `git add -A` leave it alone.
        let exclude = self.dir.join(".git").join("info").join("exclude");
        if let Some(parent) = exclude.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        tokio::fs::write(&exclude, format!("{CONTROL_DIR}/\n")).await?;
        for (key, value) in [
            ("gc.auto", "0"),
            ("core.autocrlf", "false"),
            ("core.longpaths", "true"),
            ("core.quotepath", "off"),
            ("advice.detachedHead", "false"),
        ] {
            self.run(&["config", key, value]).await?;
        }
        Ok(())
    }

    /// Keep paths out of git: add them to `.git/info/exclude`, so that `add -A` in `sync_back`
    /// never commits them. The paths are relative to the work tree. A forced file (for example
    /// `.env`) may be ignored on the home runner by a rule that this checkout does not have.
    pub async fn exclude_paths(&self, paths: &[&str]) -> Result<()> {
        if paths.is_empty() {
            return Ok(());
        }
        let exclude = self.dir.join(".git").join("info").join("exclude");
        let mut text = tokio::fs::read_to_string(&exclude)
            .await
            .unwrap_or_default();
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        for path in paths {
            text.push_str(&exclude_pattern(path));
            text.push('\n');
        }
        tokio::fs::write(&exclude, text).await?;
        Ok(())
    }

    /// Does the repository have this commit?
    pub async fn has_commit(&self, commit: &str) -> bool {
        if !is_object_id(commit) {
            return false;
        }
        let spec = format!("{commit}^{{commit}}");
        self.run(&["cat-file", "-e", &spec]).await.is_ok()
    }

    /// Verify a bundle file and fetch the ref that points at `snapshot`. The prerequisites of an
    /// incremental bundle must be in the repository (`git bundle verify` checks it).
    pub async fn fetch_bundle(&self, bundle: &Path, snapshot: &str) -> Result<()> {
        let file = bundle.to_string_lossy().into_owned();
        self.run(&["bundle", "verify", "-q", &file])
            .await
            .map_err(|e| Error::Bundle(format!("bad bundle: {e}")))?;
        let heads = self.run(&["bundle", "list-heads", &file]).await?;
        let refname = heads
            .stdout
            .lines()
            .filter_map(|line| line.split_once(' '))
            .find(|(sha, _)| *sha == snapshot)
            .map(|(_, name)| name.to_owned())
            .ok_or_else(|| Error::Bundle("the bundle does not hold the snapshot".into()))?;
        let spec = format!("+{refname}:{REF_INCOMING}");
        self.run(&[
            "fetch",
            "-q",
            "--no-tags",
            "--no-write-fetch-head",
            &file,
            &spec,
        ])
        .await?;
        let got = self
            .run(&["rev-parse", "--verify", REF_INCOMING])
            .await?
            .stdout;
        if got != snapshot {
            return Err(Error::Bundle("the bundle ref is not the snapshot".into()));
        }
        Ok(())
    }

    /// Check out the snapshot. This discards all changes of tracked files, removes untracked
    /// files that are not ignored, and keeps ignored files (build output). Tracked files that the
    /// snapshot does not hold are removed.
    pub async fn checkout_snapshot(&self, snapshot: &str) -> Result<()> {
        if !self.has_commit(snapshot).await {
            return Err(Error::Bundle(format!(
                "the checkout does not have {snapshot}"
            )));
        }
        // Keep the snapshot and the one before it, so a later bundle can use the old one as a base.
        if let Ok(old) = self.run(&["rev-parse", "--verify", REF_CURRENT]).await
            && old.stdout != snapshot
        {
            self.run(&["update-ref", REF_PREVIOUS, &old.stdout]).await?;
        }
        self.run(&["update-ref", REF_CURRENT, snapshot]).await?;
        self.run(&["checkout", "-q", "--force", "--detach", snapshot])
            .await?;
        self.run(&["reset", "-q", "--hard", snapshot]).await?;
        let exclude = format!("{CONTROL_DIR}/");
        self.run(&["clean", "-q", "-f", "-f", "-d", "-e", &exclude])
            .await?;
        Ok(())
    }

    /// Commit the changes of the work tree (changed, deleted and new files that git does not ignore) as a child of `snapshot`, with a temporary
    /// index, and make a bundle of it. `None` when no such file changed.
    pub async fn sync_back(&self, snapshot: &str) -> Result<Option<ResultBundle>> {
        let index = self.dir.join(".git").join("perry-sync-index");
        let _ = tokio::fs::remove_file(&index).await;
        let result = self.sync_back_inner(snapshot, &index).await;
        let _ = tokio::fs::remove_file(&index).await;
        let _ = self.run(&["update-ref", "-d", REF_RESULT]).await;
        result
    }

    async fn sync_back_inner(&self, snapshot: &str, index: &Path) -> Result<Option<ResultBundle>> {
        let mut envs: BTreeMap<&str, String> = BTreeMap::new();
        envs.insert("GIT_INDEX_FILE", index.to_string_lossy().into_owned());
        for (k, v) in IDENTITY {
            envs.insert(k, v.to_owned());
        }
        self.run_env(&["read-tree", snapshot], &envs).await?;
        // `-A` also adds new files that git does not ignore (generated files, lock files).
        self.run_env(&["add", "-A", "--", "."], &envs).await?;
        let tree = self.run_env(&["write-tree"], &envs).await?.stdout;
        let base_tree = self
            .run(&["rev-parse", "--verify", &format!("{snapshot}^{{tree}}")])
            .await?
            .stdout;
        if tree == base_tree {
            return Ok(None);
        }
        let commit = self
            .run_env(
                &[
                    "commit-tree",
                    &tree,
                    "-p",
                    snapshot,
                    "-m",
                    "perry: changes on the executor",
                ],
                &envs,
            )
            .await?
            .stdout;
        self.run(&["update-ref", REF_RESULT, &commit]).await?;
        let file = self.dir.join(".git").join("perry-result.bundle");
        let _ = tokio::fs::remove_file(&file).await;
        let file_arg = file.to_string_lossy().into_owned();
        let not_snapshot = format!("^{snapshot}");
        let created = self
            .run(&[
                "bundle",
                "create",
                "-q",
                &file_arg,
                REF_RESULT,
                &not_snapshot,
            ])
            .await;
        let bytes = match created {
            Ok(_) => tokio::fs::read(&file).await.map_err(Error::from),
            Err(e) => Err(e),
        };
        let _ = tokio::fs::remove_file(&file).await;
        Ok(Some(ResultBundle {
            commit,
            bundle: bytes?,
        }))
    }
}

/// A gitignore pattern that matches exactly one path from the root of the work tree.
fn exclude_pattern(path: &str) -> String {
    let mut out = String::from("/");
    for c in path.chars() {
        if matches!(c, '\\' | '*' | '?' | '[' | ' ' | '#' | '!') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// Is the text a full git object id (40 or 64 lowercase hex digits)?
pub fn is_object_id(text: &str) -> bool {
    matches!(text.len(), 40 | 64) && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// The version from `git --version` (for example `2.47.1`), when git runs.
pub async fn git_version() -> Option<String> {
    let out = Command::new("git").arg("--version").output().await.ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let version = text.trim().strip_prefix("git version ")?;
    Some(version.to_owned())
}
