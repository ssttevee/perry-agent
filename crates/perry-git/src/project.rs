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

    /// Create a repository at `path` with one empty first commit.
    ///
    /// Use `initial_branch` to name the first branch. Git picks the name if
    /// it is `None`. The first commit gives the branch a base commit, so a
    /// worktree can start from it. The author is `Perry <perry@localhost>`.
    /// The function does not change the git configuration.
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
        self.run(
            Some(path),
            args![
                "-c",
                "user.name=Perry",
                "-c",
                "user.email=perry@localhost",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-q",
                "--allow-empty",
                "--no-verify",
                "-m",
                "Initial commit",
            ],
        )
        .await?;
        Ok(())
    }
}
