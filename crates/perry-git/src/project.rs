use std::path::Path;

use crate::command::{Git, args};
use crate::error::{Error, Result};

impl Git {
    /// Clone `source` (a URL or a local path) into `destination`.
    ///
    /// The destination must not exist or must be empty. Pass credentials with
    /// [`Git::with_env`], for example `GIT_SSH_COMMAND`.
    pub async fn clone_project(&self, source: &str, destination: &Path) -> Result<()> {
        if source.is_empty() || source.starts_with('-') {
            return Err(Error::InvalidInput(format!("bad clone source: {source:?}")));
        }
        if let Some(parent) = destination.parent() {
            tokio::fs::create_dir_all(parent).await.map_err(Error::Io)?;
        }
        self.run(None, args!["clone", "--", source, destination])
            .await?;
        Ok(())
    }

    /// Create an empty repository at `path`.
    ///
    /// Use `initial_branch` to name the first branch. Git picks the name if
    /// it is `None`.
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
        Ok(())
    }
}
