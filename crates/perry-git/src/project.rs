use std::path::Path;

use crate::command::{Git, args};
use crate::error::{Error, Result};

impl Git {
    /// Clone `source` (a URL or a local path) into `destination`.
    ///
    /// The destination must not exist or must be empty. Pass credentials with
    /// [`Git::with_env`], for example `GIT_SSH_COMMAND`.
    pub async fn clone_project(&self, source: &str, destination: &Path) -> Result<()> {
        self.clone_branch(source, destination, None).await
    }

    /// Clone `source` and check out `branch` (the remote default if `None`).
    pub async fn clone_branch(
        &self,
        source: &str,
        destination: &Path,
        branch: Option<&str>,
    ) -> Result<()> {
        if source.is_empty() || source.starts_with('-') {
            return Err(Error::InvalidInput(format!("bad clone source: {source:?}")));
        }
        if let Some(parent) = destination.parent() {
            tokio::fs::create_dir_all(parent).await.map_err(Error::Io)?;
        }
        match branch {
            Some(branch) => {
                crate::command::check_ref_arg(branch, "branch")?;
                self.run(
                    None,
                    args!["clone", "--branch", branch, "--", source, destination],
                )
                .await?;
            }
            None => {
                self.run(None, args!["clone", "--", source, destination])
                    .await?;
            }
        }
        Ok(())
    }

    /// The short name of the checked out branch, or `None` if HEAD is detached.
    ///
    /// A repository without commits reports its unborn branch.
    pub async fn current_branch(&self, repo: &Path) -> Result<Option<String>> {
        let out = self
            .output(Some(repo), args!["symbolic-ref", "--short", "-q", "HEAD"])
            .await?;
        match out.status.code() {
            Some(0) => Ok(Some(String::from_utf8_lossy(&out.stdout).trim().to_owned())),
            Some(1) => Ok(None),
            _ => Err(crate::command::command_error(args!["symbolic-ref"], &out)),
        }
    }

    /// Check out `branch` in the checkout at `repo`. Return the commit at HEAD.
    ///
    /// - The function does nothing if the checkout is already on the branch.
    /// - A local branch is used as it is. Perry does not reset it and does not pull.
    /// - If only `origin` has the branch, the function fetches it and makes a local
    ///   branch that tracks it. A failed fetch is not an error if `origin/<branch>` is
    ///   already known.
    /// - It fails with [`Error::DirtyTree`] if a tracked file has changes. Untracked files do
    ///   not matter, because git never overwrites them silently.
    /// - It fails with [`Error::BranchInUse`] if another worktree has the branch, and with
    ///   [`Error::BranchMissing`] if the branch is nowhere.
    ///
    /// Perry never forces the checkout.
    pub async fn checkout_branch(&self, repo: &Path, branch: &str) -> Result<String> {
        crate::command::check_ref_arg(branch, "branch")?;
        self.run(None, args!["check-ref-format", "--branch", branch])
            .await
            .map_err(|_| Error::InvalidInput(format!("bad branch name: {branch:?}")))?;

        if self.current_branch(repo).await?.as_deref() != Some(branch) {
            let status = self
                .run(
                    Some(repo),
                    args!["status", "--porcelain", "--untracked-files=no"],
                )
                .await?;
            if !status.iter().all(u8::is_ascii_whitespace) {
                return Err(Error::DirtyTree);
            }
            let repo_canon = tokio::fs::canonicalize(repo).await.map_err(Error::Io)?;
            for wt in self.list_worktrees(repo).await? {
                let same = tokio::fs::canonicalize(&wt.path)
                    .await
                    .is_ok_and(|p| p == repo_canon);
                if !same && wt.branch.as_deref() == Some(branch) {
                    return Err(Error::BranchInUse {
                        branch: branch.to_owned(),
                        path: wt.path.display().to_string(),
                    });
                }
            }
            let local = format!("refs/heads/{branch}");
            if self.resolve_commit(repo, &local).await?.is_some() {
                self.run(Some(repo), args!["checkout", "-q", branch, "--"])
                    .await?;
            } else {
                let remote = format!("refs/remotes/origin/{branch}");
                let missing = || Error::BranchMissing {
                    branch: branch.to_owned(),
                };
                let has_origin = self
                    .output(Some(repo), args!["config", "--get", "remote.origin.url"])
                    .await?
                    .status
                    .success();
                if !has_origin {
                    return Err(missing());
                }
                let refspec = format!("+refs/heads/{branch}:{remote}");
                let fetched = self
                    .run(Some(repo), args!["fetch", "-q", "origin", refspec])
                    .await;
                if self.resolve_commit(repo, &remote).await?.is_none() {
                    return Err(match fetched {
                        // Network and credential failures keep their message.
                        Err(e @ Error::Command { .. }) if !is_missing_ref(&e) => e,
                        _ => missing(),
                    });
                }
                self.run(
                    Some(repo),
                    args!["checkout", "-q", "-b", branch, "--track", remote.as_str()],
                )
                .await?;
            }
        }
        self.resolve_commit(repo, "HEAD")
            .await?
            .ok_or_else(|| Error::Parse("HEAD has no commit".to_owned()))
    }

    /// Create a repository at `path` with one empty first commit.
    ///
    /// If HEAD already has a commit, the function adds none.
    ///
    /// Use `initial_branch` to name the first branch. Git picks the name if
    /// it is `None`. The first commit gives the branch a base commit, so a
    /// worktree can start from it. The author is `Perry <perry@localhost>`.
    /// The function does not change the git configuration. Git hooks do not run.
    pub async fn init_project(&self, path: &Path, initial_branch: Option<&str>) -> Result<()> {
        tokio::fs::create_dir_all(path).await.map_err(Error::Io)?;
        match initial_branch {
            Some(branch) => {
                crate::command::check_ref_arg(branch, "initial branch")?;
                let flag = format!("--initial-branch={branch}");
                self.run(None, args!["init", "-q", flag, path]).await?;
            }
            None => {
                self.run(None, args!["init", "-q", path]).await?;
            }
        }
        self.make_initial_commit(path).await?;
        Ok(())
    }

    /// Make an empty first commit in `repo` if HEAD has no commit.
    ///
    /// Return `true` if the function made the commit. Return `false` if HEAD
    /// already has a commit; then nothing changes. The author is
    /// `Perry <perry@localhost>`. The function builds the commit with plumbing
    /// commands, so the index, hooks and signing settings have no effect.
    pub async fn make_initial_commit(&self, repo: &Path) -> Result<bool> {
        if self.resolve_commit(repo, "HEAD").await?.is_some() {
            return Ok(false);
        }
        let author = self
            .clone()
            .with_env("GIT_AUTHOR_NAME", "Perry")
            .with_env("GIT_AUTHOR_EMAIL", "perry@localhost")
            .with_env("GIT_COMMITTER_NAME", "Perry")
            .with_env("GIT_COMMITTER_EMAIL", "perry@localhost");
        let tree = author
            .run_text(
                Some(repo),
                args!["hash-object", "-t", "tree", "-w", "--stdin"],
            )
            .await?;
        let commit = author
            .run_text(
                Some(repo),
                args!["commit-tree", tree, "-m", "Initial commit"],
            )
            .await?;
        // The old value "0000..." makes git refuse the update if a commit
        // appeared in the meantime. Then report `false` if HEAD has a commit now.
        let zero = "0".repeat(40);
        match self
            .run(Some(repo), args!["update-ref", "HEAD", commit, zero])
            .await
        {
            Ok(_) => Ok(true),
            Err(e) => {
                if self.resolve_commit(repo, "HEAD").await?.is_some() {
                    Ok(false)
                } else {
                    Err(e)
                }
            }
        }
    }
}

/// True if a failed `git fetch` says that the remote has no such ref.
fn is_missing_ref(e: &Error) -> bool {
    matches!(e, Error::Command { stderr, .. } if stderr.contains("couldn't find remote ref"))
}
