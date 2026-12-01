//! Snapshots, bundles and sync back for remote commands (design-v6 section 5).
//!
//! All functions run `git` as a child process. They never change the branch, `HEAD` or the
//! index of the user. A snapshot uses a temporary index file in the git directory.
//!
//! - [`Repo::snapshot`] makes a snapshot commit of the worktree (design section 5.2 step 2)
//!   and keeps it with a ref `refs/perry/snapshots/<session>/<n>`. The last [`KEEP_SNAPSHOTS`]
//!   refs stay.
//! - [`Repo::bundle`] makes the bundle for an executor (step 3).
//! - [`Repo::merge_back`] merges a result commit of an executor into the worktree (step 7).
//!   It needs git 2.38 or later (`git merge-tree --write-tree`). The runner image has the
//!   git of Debian bookworm (2.39).
//! - [`SyncRules`] are the file rules of design section 5.3.

use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};

use base64::Engine as _;
use perry_protocol::executor::{ForcedFile, MAX_FORCED_FILES_BYTES, forced_path_is_valid};
use serde::Deserialize;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

/// How many snapshot refs the runner keeps for each session.
pub const KEEP_SNAPSHOTS: u64 = 20;

/// The identity of snapshot commits. It does not depend on the git config of the user.
const IDENTITY: [(&str, &str); 4] = [
    ("GIT_AUTHOR_NAME", "Perry"),
    ("GIT_AUTHOR_EMAIL", "perry@localhost"),
    ("GIT_COMMITTER_NAME", "Perry"),
    ("GIT_COMMITTER_EMAIL", "perry@localhost"),
];

/// A failure of a snapshot, bundle or merge.
#[derive(Debug, thiserror::Error)]
pub enum SnapshotError {
    /// A problem that the caller can understand and fix (shown to the agent).
    #[error("{0}")]
    Invalid(String),
    #[error("git {command} failed: {message}")]
    Git { command: String, message: String },
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}

type Result<T> = std::result::Result<T, SnapshotError>;

// ---- git helper ----

async fn git_raw(
    dir: &Path,
    env: &[(&str, &OsStr)],
    args: &[&str],
    stdin: Option<Vec<u8>>,
) -> Result<std::process::Output> {
    let mut cmd = Command::new("git");
    cmd.args(args)
        .current_dir(dir)
        .stdin(if stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env("GIT_TERMINAL_PROMPT", "0")
        .kill_on_drop(true);
    for (key, value) in env {
        cmd.env(key, value);
    }
    let mut child = cmd.spawn()?;
    if let Some(data) = stdin
        && let Some(mut pipe) = child.stdin.take()
    {
        // A task writes the input, so a big output cannot block the child.
        tokio::spawn(async move {
            let _ = pipe.write_all(&data).await;
        });
    }
    Ok(child.wait_with_output().await?)
}

async fn git(
    dir: &Path,
    env: &[(&str, &OsStr)],
    args: &[&str],
    stdin: Option<Vec<u8>>,
) -> Result<Vec<u8>> {
    let out = git_raw(dir, env, args, stdin).await?;
    if out.status.success() {
        Ok(out.stdout)
    } else {
        Err(SnapshotError::Git {
            command: args.first().copied().unwrap_or_default().to_owned(),
            message: String::from_utf8_lossy(&out.stderr).trim().to_owned(),
        })
    }
}

async fn git_text(dir: &Path, env: &[(&str, &OsStr)], args: &[&str]) -> Result<String> {
    let out = git(dir, env, args, None).await?;
    Ok(String::from_utf8_lossy(&out).trim().to_owned())
}

fn nul_list(data: &[u8]) -> Vec<String> {
    data.split(|b| *b == 0)
        .filter(|s| !s.is_empty())
        .map(|s| String::from_utf8_lossy(s).into_owned())
        .collect()
}

/// Is `text` an object id (40 or 64 lowercase hex digits)?
pub fn is_object_id(text: &str) -> bool {
    matches!(text.len(), 40 | 64)
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

// ---- file rules ----

/// One gitignore-style pattern.
#[derive(Debug, Clone)]
struct Glob {
    segments: Vec<String>,
    negate: bool,
    dir_only: bool,
}

fn parse_glob(pattern: &str) -> Option<Glob> {
    let mut p = pattern.trim();
    if p.is_empty() || p.starts_with('#') {
        return None;
    }
    let negate = p.starts_with('!');
    if negate {
        p = &p[1..];
    }
    let dir_only = p.ends_with('/');
    p = p.trim_end_matches('/');
    let mut anchored = p.starts_with('/');
    p = p.trim_start_matches('/');
    if p.is_empty() {
        return None;
    }
    if p.contains('/') {
        anchored = true;
    }
    let mut segments: Vec<String> = Vec::new();
    if !anchored {
        segments.push("**".to_owned());
    }
    segments.extend(p.split('/').map(str::to_owned));
    Some(Glob {
        segments,
        negate,
        dir_only,
    })
}

/// Match one path part with `*`, `?`, `[...]` and `\` escapes.
fn wild(pattern: &[char], text: &[char]) -> bool {
    match pattern.first() {
        None => text.is_empty(),
        Some('*') => (0..=text.len()).any(|i| wild(&pattern[1..], &text[i..])),
        Some('?') => !text.is_empty() && wild(&pattern[1..], &text[1..]),
        Some('[') => {
            let Some(close) = pattern[1..].iter().skip(1).position(|c| *c == ']') else {
                return !text.is_empty() && text[0] == '[' && wild(&pattern[1..], &text[1..]);
            };
            let class = &pattern[1..close + 2];
            let (negated, class) = match class.first() {
                Some('!' | '^') => (true, &class[1..]),
                _ => (false, class),
            };
            let Some(c) = text.first() else {
                return false;
            };
            let mut hit = false;
            let mut i = 0;
            while i < class.len() {
                if i + 2 < class.len() && class[i + 1] == '-' {
                    hit |= class[i] <= *c && *c <= class[i + 2];
                    i += 3;
                } else {
                    hit |= class[i] == *c;
                    i += 1;
                }
            }
            hit != negated && wild(&pattern[close + 3..], &text[1..])
        }
        Some('\\') if pattern.len() > 1 => {
            !text.is_empty() && text[0] == pattern[1] && wild(&pattern[2..], &text[1..])
        }
        Some(c) => !text.is_empty() && text[0] == *c && wild(&pattern[1..], &text[1..]),
    }
}

fn match_segments(pattern: &[String], path: &[&str]) -> bool {
    match pattern.first() {
        None => path.is_empty(),
        Some(head) if head == "**" => {
            (0..=path.len()).any(|i| match_segments(&pattern[1..], &path[i..]))
        }
        Some(head) => {
            !path.is_empty()
                && {
                    let p: Vec<char> = head.chars().collect();
                    let t: Vec<char> = path[0].chars().collect();
                    wild(&p, &t)
                }
                && match_segments(&pattern[1..], &path[1..])
        }
    }
}

/// A list of patterns with the semantics of a `.gitignore` file: the last match wins, `!`
/// negates, and a match on a parent directory matches the files below it.
#[derive(Debug, Clone, Default)]
struct Matcher {
    globs: Vec<Glob>,
}

impl Matcher {
    fn new(patterns: &[String]) -> Self {
        Self {
            globs: patterns.iter().filter_map(|p| parse_glob(p)).collect(),
        }
    }

    fn is_empty(&self) -> bool {
        self.globs.is_empty()
    }

    fn matches(&self, path: &str) -> bool {
        let parts: Vec<&str> = path.split('/').collect();
        for end in 1..=parts.len() {
            let is_dir = end < parts.len();
            let mut state = None;
            for glob in &self.globs {
                if glob.dir_only && !is_dir {
                    continue;
                }
                if match_segments(&glob.segments, &parts[..end]) {
                    state = Some(!glob.negate);
                }
            }
            if is_dir && state == Some(true) {
                return true;
            }
            if !is_dir {
                return state == Some(true);
            }
        }
        false
    }
}

/// What the rules say about a path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// No rule matches. Git decides: tracked and untracked files that git does not ignore go.
    Default,
    /// Send the file, also when git ignores it.
    Include,
    /// Do not send the file.
    Exclude,
}

#[derive(Debug, Clone, Default)]
struct RuleSet {
    include: Matcher,
    exclude: Matcher,
}

/// The file rules of design section 5.3. The sets come from the lowest priority to the
/// highest: `.perry/sync.toml`, then the call. A later set that matches wins.
#[derive(Debug, Clone, Default)]
pub struct SyncRules {
    sets: Vec<RuleSet>,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct SyncFile {
    #[serde(default)]
    include: Vec<String>,
    #[serde(default)]
    exclude: Vec<String>,
}

impl SyncRules {
    /// Rules from `<root>/.perry/sync.toml` (when it exists) and the patterns of the call.
    pub fn load(root: &Path, include: &[String], exclude: &[String]) -> Result<Self> {
        let mut sets = Vec::new();
        let file = root.join(".perry").join("sync.toml");
        match std::fs::read_to_string(&file) {
            Ok(text) => {
                let parsed: SyncFile = toml::from_str(&text).map_err(|e| {
                    SnapshotError::Invalid(format!(".perry/sync.toml is not valid: {e}"))
                })?;
                sets.push(RuleSet {
                    include: Matcher::new(&parsed.include),
                    exclude: Matcher::new(&parsed.exclude),
                });
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => {
                return Err(SnapshotError::Invalid(format!(
                    "cannot read .perry/sync.toml: {e}"
                )));
            }
        }
        sets.push(RuleSet {
            include: Matcher::new(include),
            exclude: Matcher::new(exclude),
        });
        Ok(Self { sets })
    }

    /// The rules for a path (relative, with `/`).
    pub fn verdict(&self, path: &str) -> Verdict {
        let mut verdict = Verdict::Default;
        for set in &self.sets {
            if set.include.matches(path) {
                verdict = Verdict::Include;
            }
            if set.exclude.matches(path) {
                verdict = Verdict::Exclude;
            }
        }
        verdict
    }

    fn has_includes(&self) -> bool {
        self.sets.iter().any(|s| !s.include.is_empty())
    }
}

// ---- the repository ----

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// A temporary index file. It goes away when the value drops.
struct TempIndex(PathBuf);

impl Drop for TempIndex {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// A temporary file in the git directory, with a unique name.
fn temp_path(gitdir: &Path, kind: &str) -> PathBuf {
    let n = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    gitdir.join(format!("perry-{kind}-{}-{n}", std::process::id()))
}

/// A snapshot that the runner made (or reused).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snapshot {
    /// The commit.
    pub commit: String,
    /// The ref that keeps the commit.
    pub ref_name: String,
    pub tree: String,
    /// The `HEAD` commit at the time. `None` in a repository with no commit.
    pub head: Option<String>,
    /// The commit was made earlier: the worktree has not changed since.
    pub reused: bool,
    /// The ignored files that the rules force. They are not in the commit.
    pub forced: Vec<ForcedFile>,
}

/// What a merge of a result changed in the worktree.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MergeReport {
    /// Files that the merge wrote (new or changed).
    pub written: Vec<String>,
    /// Files that the merge removed.
    pub deleted: Vec<String>,
    /// Files that the merge did not change, with the reason.
    pub conflicts: Vec<Conflict>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Conflict {
    pub path: String,
    pub reason: String,
}

/// A git repository (the root of the worktree of a session).
#[derive(Debug, Clone)]
pub struct Repo {
    root: PathBuf,
    gitdir: PathBuf,
    index: PathBuf,
}

impl Repo {
    /// Find the repository of a directory.
    pub async fn open(cwd: &Path) -> Result<Self> {
        let root = git_text(cwd, &[], &["rev-parse", "--show-toplevel"])
            .await
            .map_err(|_| {
                SnapshotError::Invalid(format!(
                    "{} is not inside a git repository, so it cannot go to an executor",
                    cwd.display()
                ))
            })?;
        let root = PathBuf::from(root);
        let gitdir = git_text(&root, &[], &["rev-parse", "--absolute-git-dir"]).await?;
        let index = git_text(
            &root,
            &[],
            &["rev-parse", "--path-format=absolute", "--git-path", "index"],
        )
        .await?;
        Ok(Self {
            root,
            gitdir: PathBuf::from(gitdir),
            index: PathBuf::from(index),
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    async fn git(&self, args: &[&str]) -> Result<Vec<u8>> {
        git(&self.root, &[], args, None).await
    }

    async fn text(&self, args: &[&str]) -> Result<String> {
        git_text(&self.root, &[], args).await
    }

    /// The `HEAD` commit, or `None` when there is none.
    pub async fn head(&self) -> Result<Option<String>> {
        let out = git_raw(
            &self.root,
            &[],
            &["rev-parse", "-q", "--verify", "HEAD^{commit}"],
            None,
        )
        .await?;
        Ok(out
            .status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned()))
    }

    /// Does the repository have this commit?
    pub async fn has_commit(&self, id: &str) -> bool {
        if !is_object_id(id) {
            return false;
        }
        let spec = format!("{id}^{{commit}}");
        git_raw(&self.root, &[], &["cat-file", "-e", &spec], None)
            .await
            .is_ok_and(|o| o.status.success())
    }

    /// Build a tree of the worktree with a temporary index. The real index is not touched.
    async fn stage(&self, rules: &SyncRules) -> Result<(String, TempIndex)> {
        let path = temp_path(&self.gitdir, "index");
        let temp = TempIndex(path.clone());
        // Start from the real index, so that tracked files stay tracked, also when git
        // ignores them. A missing index is an empty index.
        match tokio::fs::copy(&self.index, &path).await {
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
        let env: [(&str, &OsStr); 1] = [("GIT_INDEX_FILE", path.as_os_str())];
        git(&self.root, &env, &["add", "-A"], None).await?;
        let listed = git(&self.root, &env, &["ls-files", "-z"], None).await?;
        let excluded: Vec<String> = nul_list(&listed)
            .into_iter()
            .filter(|p| rules.verdict(p) == Verdict::Exclude)
            .collect();
        if !excluded.is_empty() {
            let mut input = Vec::new();
            for p in &excluded {
                input.extend_from_slice(p.as_bytes());
                input.push(0);
            }
            git(
                &self.root,
                &env,
                &["update-index", "--force-remove", "-z", "--stdin"],
                Some(input),
            )
            .await?;
        }
        let tree = git_text(&self.root, &env, &["write-tree"]).await?;
        Ok((tree, temp))
    }

    /// The tree of the files of the worktree that a snapshot would hold.
    pub async fn worktree_tree(&self, rules: &SyncRules) -> Result<String> {
        Ok(self.stage(rules).await?.0)
    }

    async fn snapshot_refs(&self, session: &str) -> Result<Vec<(u64, String)>> {
        let prefix = format!("refs/perry/snapshots/{session}/");
        let out = self
            .text(&["for-each-ref", "--format=%(refname)", &prefix])
            .await?;
        let mut refs: Vec<(u64, String)> = out
            .lines()
            .filter_map(|name| {
                let n = name.strip_prefix(&prefix)?.parse().ok()?;
                Some((n, name.to_owned()))
            })
            .collect();
        refs.sort();
        Ok(refs)
    }

    /// Make a snapshot of the worktree (design section 5.2 step 2). The caller holds a lock
    /// for the session, so that two calls do not take the same number.
    pub async fn snapshot(&self, session: &str, rules: &SyncRules) -> Result<Snapshot> {
        let (tree, temp) = self.stage(rules).await?;
        let head = self.head().await?;
        let forced = self.forced_files(rules, &temp).await?;
        drop(temp);

        let refs = self.snapshot_refs(session).await?;
        // Reuse the last snapshot when nothing changed: the executor has it already.
        if let Some((_, name)) = refs.last() {
            let line = self
                .text(&["rev-list", "--parents", "-n", "1", name])
                .await?;
            let mut ids = line.split_whitespace();
            let commit = ids.next().unwrap_or_default().to_owned();
            let parents: Vec<&str> = ids.collect();
            let same_head = match &head {
                Some(h) => parents == [h.as_str()],
                None => parents.is_empty(),
            };
            if same_head
                && self
                    .text(&["rev-parse", &format!("{commit}^{{tree}}")])
                    .await?
                    == tree
            {
                return Ok(Snapshot {
                    commit,
                    ref_name: name.clone(),
                    tree,
                    head,
                    reused: true,
                    forced,
                });
            }
        }

        let mut args = vec!["commit-tree", &tree, "-m", "perry snapshot"];
        if let Some(h) = &head {
            args.extend(["-p", h]);
        }
        let env: Vec<(&str, &OsStr)> = IDENTITY.iter().map(|(k, v)| (*k, v.as_ref())).collect();
        let commit = git_text(&self.root, &env, &args).await?;
        let n = refs.last().map_or(1, |(n, _)| n + 1);
        let ref_name = format!("refs/perry/snapshots/{session}/{n}");
        self.git(&["update-ref", &ref_name, &commit]).await?;
        for (old, name) in &refs {
            if old + KEEP_SNAPSHOTS <= n {
                self.git(&["update-ref", "-d", name]).await?;
            }
        }
        Ok(Snapshot {
            commit,
            ref_name,
            tree,
            head,
            reused: false,
            forced,
        })
    }

    /// The ignored files that the rules include (design section 5.3).
    async fn forced_files(&self, rules: &SyncRules, temp: &TempIndex) -> Result<Vec<ForcedFile>> {
        if !rules.has_includes() {
            return Ok(Vec::new());
        }
        let env: [(&str, &OsStr); 1] = [("GIT_INDEX_FILE", temp.0.as_os_str())];
        let listed = git(
            &self.root,
            &env,
            &["ls-files", "-o", "-i", "--exclude-standard", "-z"],
            None,
        )
        .await?;
        let mut files = Vec::new();
        let mut total: u64 = 0;
        for path in nul_list(&listed) {
            if rules.verdict(&path) != Verdict::Include {
                continue;
            }
            if !forced_path_is_valid(&path) {
                return Err(SnapshotError::Invalid(format!(
                    "the file {path} cannot go to an executor: the path is not valid"
                )));
            }
            let full = self.root.join(&path);
            let meta = tokio::fs::symlink_metadata(&full).await?;
            if !meta.is_file() {
                // A symbolic link or a special file does not go.
                continue;
            }
            total += meta.len();
            if total > MAX_FORCED_FILES_BYTES as u64 {
                return Err(SnapshotError::Invalid(format!(
                    "the files that the include rules add are larger than {} MiB (stopped at {path}); \
                     narrow the include patterns",
                    MAX_FORCED_FILES_BYTES / (1024 * 1024)
                )));
            }
            let data = tokio::fs::read(&full).await?;
            files.push(ForcedFile {
                path,
                data_base64: base64::engine::general_purpose::STANDARD.encode(data),
            });
        }
        Ok(files)
    }

    /// The bundle with the commits of `ref_name` that the executor does not have. `base` is
    /// the snapshot that the executor acknowledged. Without it, the bundle holds the whole
    /// history. Returns `None` when the executor needs nothing (`base` is the snapshot).
    pub async fn bundle(&self, snapshot: &Snapshot, base: Option<&str>) -> Result<Option<Vec<u8>>> {
        if base == Some(snapshot.commit.as_str()) {
            return Ok(None);
        }
        let mut args = vec!["bundle", "create", "-", snapshot.ref_name.as_str()];
        if let Some(base) = base {
            args.extend(["--not", base]);
        }
        Ok(Some(self.git(&args).await?))
    }

    /// Keep a commit under a ref (`refs/perry/<kind>/<session>/<name>`), so that git does not
    /// collect it.
    pub async fn keep(&self, kind: &str, session: &str, name: &str, commit: &str) -> Result<()> {
        let ref_name = format!("refs/perry/{kind}/{session}/{name}");
        self.git(&["update-ref", &ref_name, commit]).await?;
        Ok(())
    }

    /// Put the objects of a result bundle into the repository and check the result commit:
    /// it must have `snapshot` as its only parent.
    pub async fn import_result(
        &self,
        bundle: &[u8],
        snapshot: &str,
        result_commit: &str,
    ) -> Result<()> {
        if !is_object_id(result_commit) {
            return Err(SnapshotError::Invalid(
                "the executor sent a result commit that is not valid".into(),
            ));
        }
        let file = temp_path(&self.gitdir, "result");
        tokio::fs::write(&file, bundle).await?;
        let path = file.display().to_string();
        let imported = self.git(&["bundle", "unbundle", &path]).await;
        let _ = tokio::fs::remove_file(&file).await;
        imported?;
        if !self.has_commit(result_commit).await {
            return Err(SnapshotError::Invalid(
                "the result bundle does not hold the result commit".into(),
            ));
        }
        let parents = self
            .text(&["rev-list", "--parents", "-n", "1", result_commit])
            .await?;
        let parents: Vec<&str> = parents.split_whitespace().skip(1).collect();
        if parents != [snapshot] {
            return Err(SnapshotError::Invalid(
                "the result commit is not a child of the snapshot".into(),
            ));
        }
        Ok(())
    }

    /// Merge the result commit of an executor into the worktree (design section 5.2 step 7).
    ///
    /// The merge is a three-way merge of the snapshot (the base), the worktree now and the
    /// result. Only the changed paths go into the worktree. A path with a conflict stays as
    /// it is. The caller holds a lock for the session.
    pub async fn merge_back(
        &self,
        snapshot: &str,
        result_commit: &str,
        rules: &SyncRules,
    ) -> Result<MergeReport> {
        // The worktree now as a commit on the snapshot. `merge-tree` finds the snapshot as the
        // merge base, because the result is a child of it too.
        let current_tree = self.worktree_tree(rules).await?;
        let env: Vec<(&str, &OsStr)> = IDENTITY.iter().map(|(k, v)| (*k, v.as_ref())).collect();
        let current = git_text(
            &self.root,
            &env,
            &[
                "commit-tree",
                &current_tree,
                "-p",
                snapshot,
                "-m",
                "perry worktree",
            ],
        )
        .await?;

        let out = git_raw(
            &self.root,
            &[],
            &[
                "merge-tree",
                "--write-tree",
                "--name-only",
                "-z",
                "--no-messages",
                &current,
                result_commit,
            ],
            None,
        )
        .await?;
        // Exit 1 means conflicts. Other codes are errors.
        if !matches!(out.status.code(), Some(0 | 1)) {
            return Err(SnapshotError::Git {
                command: "merge-tree".into(),
                message: format!(
                    "{} (git 2.38 or later is needed)",
                    String::from_utf8_lossy(&out.stderr).trim()
                ),
            });
        }
        let mut parts = nul_list(&out.stdout).into_iter();
        let merged_tree = parts.next().ok_or_else(|| SnapshotError::Git {
            command: "merge-tree".into(),
            message: "no tree in the output".into(),
        })?;
        // A directory and file clash has a name like `path~<object id>`. Both names are
        // conflicts, and so is each path below or above a conflict.
        let conflicted: BTreeSet<String> = parts
            .map(|name| match name.rsplit_once('~') {
                Some((base, id)) if is_object_id(id) => base.to_owned(),
                _ => name,
            })
            .collect();

        let diff = git(
            &self.root,
            &[],
            &[
                "diff-tree",
                "-r",
                "-z",
                "--no-renames",
                &current_tree,
                &merged_tree,
            ],
            None,
        )
        .await?;
        let mut report = MergeReport::default();
        for path in &conflicted {
            report.conflicts.push(Conflict {
                path: path.clone(),
                reason: "both the worktree and the executor changed it".into(),
            });
        }
        let tokens = nul_list(&diff);
        for pair in tokens.chunks(2) {
            let [meta, path] = pair else {
                continue;
            };
            if conflicted.iter().any(|c| {
                c == path
                    || path.starts_with(&format!("{c}/"))
                    || c.starts_with(&format!("{path}/"))
            }) {
                continue;
            }
            let fields: Vec<&str> = meta.trim_start_matches(':').split(' ').collect();
            let [_old_mode, new_mode, old_id, new_id, status] = fields[..] else {
                continue;
            };
            match self
                .apply_change(path, new_mode, old_id, new_id, status)
                .await
            {
                Ok(Applied::Written) => report.written.push(path.clone()),
                Ok(Applied::Deleted) => report.deleted.push(path.clone()),
                Ok(Applied::Skipped) => {}
                Err(reason) => report.conflicts.push(Conflict {
                    path: path.clone(),
                    reason,
                }),
            }
        }
        Ok(report)
    }

    /// Write one changed path into the worktree. `Err` is the reason that the path stays.
    async fn apply_change(
        &self,
        path: &str,
        mode: &str,
        old_id: &str,
        id: &str,
        status: &str,
    ) -> std::result::Result<Applied, String> {
        let deleted = status.starts_with('D');
        if !forced_path_is_valid(path) {
            return Err("the path is not valid".into());
        }
        let target = self.root.join(path);
        // No parent may be a symbolic link: a write must stay in the worktree.
        let mut dir = self.root.clone();
        let parents: Vec<Component> = Path::new(path).components().collect();
        for part in &parents[..parents.len().saturating_sub(1)] {
            dir.push(part);
            match std::fs::symlink_metadata(&dir) {
                Ok(m) if m.file_type().is_symlink() => {
                    return Err("a parent directory is a symbolic link".into());
                }
                Ok(m) if !m.is_dir() => return Err("a parent is a file".into()),
                _ => {}
            }
        }
        let existing = std::fs::symlink_metadata(&target).ok();
        // The worktree must still be as the merge saw it. The user or the agent can edit a
        // file while the merge runs. Then the file stays.
        if mode != "160000" {
            let expected = (!old_id.bytes().all(|b| b == b'0')).then_some(old_id);
            let found = self.blob_id_of(&target, existing.as_ref()).await?;
            if found.as_deref() != expected {
                return Err("the file changed in the worktree while the command ran".into());
            }
        }
        if deleted {
            return match existing {
                None => Ok(Applied::Skipped),
                Some(m) if m.is_dir() => Err("the path is a directory in the worktree".into()),
                Some(_) => {
                    std::fs::remove_file(&target).map_err(|e| e.to_string())?;
                    // Remove directories that the delete left empty, like git does.
                    let mut parent = target.parent();
                    while let Some(p) = parent {
                        if p == self.root || std::fs::remove_dir(p).is_err() {
                            break;
                        }
                        parent = p.parent();
                    }
                    Ok(Applied::Deleted)
                }
            };
        }
        if mode == "160000" {
            // A submodule: the executor has no content for it.
            return Ok(Applied::Skipped);
        }
        if existing.as_ref().is_some_and(|m| m.is_dir()) {
            return Err("the path is a directory in the worktree".into());
        }
        if status.starts_with('A') && existing.is_some() {
            // The snapshot had no such file, so the worktree file is ignored or excluded.
            return Err("a file with this name exists in the worktree and git ignores it".into());
        }
        let blob = self
            .git(&["cat-file", "blob", id])
            .await
            .map_err(|e| e.to_string())?;
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        if mode == "120000" {
            use std::os::unix::ffi::OsStrExt;
            if existing.is_some() {
                std::fs::remove_file(&target).map_err(|e| e.to_string())?;
            }
            std::os::unix::fs::symlink(OsStr::from_bytes(&blob), &target)
                .map_err(|e| e.to_string())?;
            return Ok(Applied::Written);
        }
        use std::os::unix::fs::PermissionsExt;
        // The temporary file is in the directory of the target, so that the rename stays on
        // one file system (a linked worktree can be on another one than the git directory).
        let temp = temp_path(target.parent().unwrap_or(&self.root), "write");
        std::fs::write(&temp, &blob).map_err(|e| e.to_string())?;
        let bits = if mode == "100755" { 0o755 } else { 0o644 };
        let result = std::fs::set_permissions(&temp, std::fs::Permissions::from_mode(bits))
            .and_then(|()| std::fs::rename(&temp, &target));
        if let Err(e) = result {
            let _ = std::fs::remove_file(&temp);
            return Err(e.to_string());
        }
        Ok(Applied::Written)
    }
}

impl Repo {
    /// The object id that git would give the file now. `None` when there is no file. A
    /// directory has no id: the caller sees a mismatch.
    async fn blob_id_of(
        &self,
        path: &Path,
        meta: Option<&std::fs::Metadata>,
    ) -> std::result::Result<Option<String>, String> {
        let Some(meta) = meta else {
            return Ok(None);
        };
        if meta.is_dir() {
            return Ok(Some("directory".into()));
        }
        let text = if meta.file_type().is_symlink() {
            use std::os::unix::ffi::OsStrExt;
            let link = std::fs::read_link(path).map_err(|e| e.to_string())?;
            git(
                &self.root,
                &[],
                &["hash-object", "--stdin"],
                Some(link.as_os_str().as_bytes().to_vec()),
            )
            .await
        } else {
            let file = path.display().to_string();
            git(&self.root, &[], &["hash-object", "--", &file], None).await
        }
        .map_err(|e| e.to_string())?;
        Ok(Some(String::from_utf8_lossy(&text).trim().to_owned()))
    }
}

enum Applied {
    Written,
    Deleted,
    Skipped,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rules(include: &[&str], exclude: &[&str]) -> SyncRules {
        let own = |v: &[&str]| v.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        SyncRules {
            sets: vec![RuleSet {
                include: Matcher::new(&own(include)),
                exclude: Matcher::new(&own(exclude)),
            }],
        }
    }

    #[test]
    fn patterns_follow_gitignore_rules() {
        let m = Matcher::new(&["*.log".into(), "/build".into(), "docs/**/tmp".into()]);
        assert!(m.matches("a.log"));
        assert!(m.matches("x/y/a.log"));
        assert!(m.matches("build/out.o"));
        assert!(!m.matches("x/build/out.o"));
        assert!(m.matches("docs/a/b/tmp"));
        assert!(!m.matches("docs/tmp2"));
        let m = Matcher::new(&["target/".into(), "!target/keep".into()]);
        assert!(m.matches("target/x"));
        assert!(m.matches("a/target/x"));
        assert!(
            !m.matches("target"),
            "a file named target is not a directory"
        );
        let m = Matcher::new(&["*.env".into(), "!ok.env".into()]);
        assert!(m.matches("a.env"));
        assert!(!m.matches("ok.env"));
        let m = Matcher::new(&["[a-c]?.txt".into(), "x\\*y".into()]);
        assert!(m.matches("bz.txt"));
        assert!(!m.matches("dz.txt"));
        assert!(m.matches("x*y"));
        assert!(!m.matches("xay"));
    }

    #[test]
    fn a_later_set_wins() {
        let mut r = rules(&[".env"], &[]);
        r.sets.push(RuleSet {
            include: Matcher::default(),
            exclude: Matcher::new(&[".env".into()]),
        });
        assert_eq!(r.verdict(".env"), Verdict::Exclude);
        r.sets.push(RuleSet {
            include: Matcher::new(&[".env".into()]),
            exclude: Matcher::default(),
        });
        assert_eq!(r.verdict(".env"), Verdict::Include);
        assert_eq!(r.verdict("a.txt"), Verdict::Default);
        // In one set an exclude wins over an include.
        assert_eq!(
            rules(&["*.env"], &["prod.env"]).verdict("prod.env"),
            Verdict::Exclude
        );
    }

    #[test]
    fn object_ids() {
        assert!(is_object_id(&"a".repeat(40)));
        assert!(is_object_id(&"0".repeat(64)));
        assert!(!is_object_id("abc"));
        assert!(!is_object_id(&"A".repeat(40)));
    }
}
