use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt;
use std::path::{Path, PathBuf};

use crate::command::{Git, args, check_ref_arg};
use crate::error::{Error, Result};

/// Prefix of every branch that Perry creates.
const BRANCH_PREFIX: &str = "perry/";
/// Attempts to find an unused slug.
const SLUG_TRIES: usize = 8;

/// A new worktree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreatedWorktree {
    /// The slug. It is the directory name and the end of the branch name.
    pub slug: String,
    /// The worktree directory: `<worktrees_dir>/<slug>`.
    pub path: PathBuf,
    /// The new branch: `perry/<slug>`.
    pub branch: String,
}

/// What happened to the branch when a worktree was removed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BranchOutcome {
    /// The branch had no commits outside the base. Perry deleted it.
    Deleted,
    /// The branch has commits that are not in the base. Perry kept it.
    KeptUnmerged,
    /// The branch did not exist.
    Missing,
}

/// The result of [`Git::remove_worktree`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RemoveOutcome {
    /// True if the worktree directory existed and git removed it.
    /// False if the directory was already gone (git pruned the entry).
    pub worktree_removed: bool,
    /// What happened to the branch.
    pub branch: BranchOutcome,
}

/// Where the branch of a restored worktree came from ([`Git::restore_worktree`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RestoreSource {
    /// The branch still existed. The worktree uses it as it is.
    Branch,
    /// The branch was gone. Perry made it again at the commit that the session started from.
    BaseCommit,
    /// The branch was gone and no usable start commit is known. Perry made it at the current
    /// tip of the base branch.
    BaseTip,
    /// The worktree already exists on that branch at that path (a repeated restore).
    AlreadyPresent,
}

/// One entry of `git worktree list`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Worktree {
    /// The worktree path.
    pub path: PathBuf,
    /// The commit at HEAD. `None` for a bare entry.
    pub head: Option<String>,
    /// The short branch name. `None` if detached or bare.
    pub branch: Option<String>,
    /// True if HEAD is detached.
    pub detached: bool,
    /// True for a bare repository entry.
    pub bare: bool,
    /// True if the worktree is locked.
    pub locked: bool,
    /// True if the directory is gone and `prune` can remove the entry.
    pub prunable: bool,
}

impl Git {
    /// Create a worktree with a new branch `perry/<slug>` from `base`.
    ///
    /// The worktree goes to `<worktrees_dir>/<slug>`. The function makes a
    /// random slug and retries on a collision. It never replaces an existing
    /// branch or directory.
    pub async fn create_worktree(
        &self,
        project: &Path,
        worktrees_dir: &Path,
        base: &str,
    ) -> Result<CreatedWorktree> {
        check_ref_arg(base, "base")?;
        self.require_commit(project, base).await?;
        let worktrees_dir = absolute(worktrees_dir)?;
        let worktrees_dir = worktrees_dir.as_path();
        tokio::fs::create_dir_all(worktrees_dir)
            .await
            .map_err(Error::Io)?;
        for _ in 0..SLUG_TRIES {
            let slug = new_slug();
            let branch = format!("{BRANCH_PREFIX}{slug}");
            let path = worktrees_dir.join(&slug);
            if tokio::fs::try_exists(&path).await.map_err(Error::Io)?
                || self.branch_exists(project, &branch).await?
            {
                continue;
            }
            self.run(
                Some(project),
                args!["worktree", "add", "-q", "-b", branch, path, base],
            )
            .await?;
            return Ok(CreatedWorktree { slug, path, branch });
        }
        Err(Error::InvalidInput(
            "no unused worktree slug found".to_owned(),
        ))
    }

    /// Create a worktree at exactly `path` with a new branch `branch` from `base`.
    ///
    /// Use this when the caller chose the path and the branch name. It never
    /// replaces an existing branch or directory. The function resolves `base` once and
    /// starts the branch at that commit. It returns the commit ID, so that a restore can
    /// make the branch again at the same commit.
    pub async fn add_worktree(
        &self,
        project: &Path,
        path: &Path,
        branch: &str,
        base: &str,
    ) -> Result<String> {
        check_ref_arg(branch, "branch")?;
        check_ref_arg(base, "base")?;
        let commit =
            self.resolve_commit(project, base)
                .await?
                .ok_or_else(|| Error::BaseNotCommit {
                    base: base.to_owned(),
                })?;
        let path = absolute(path)?;
        if tokio::fs::try_exists(&path).await.map_err(Error::Io)? {
            return Err(Error::InvalidInput(format!(
                "worktree path exists: {}",
                path.display()
            )));
        }
        if let Some(parent) = path.parent() {
            tokio::fs::create_dir_all(parent).await.map_err(Error::Io)?;
        }
        self.run(
            Some(project),
            args!["worktree", "add", "-q", "-b", branch, path, commit.as_str()],
        )
        .await?;
        Ok(commit)
    }

    /// Make a worktree and a new branch at the commit of HEAD in the worktree `from`. Uncommitted
    /// changes of `from` do not go with the new worktree. Return the commit.
    pub async fn fork_worktree(
        &self,
        project: &Path,
        path: &Path,
        branch: &str,
        from: &Path,
    ) -> Result<String> {
        let head =
            self.resolve_commit(from, "HEAD")
                .await?
                .ok_or_else(|| Error::BaseNotCommit {
                    base: "HEAD".to_owned(),
                })?;
        self.add_worktree(project, path, branch, &head).await
    }

    /// Make the worktree of an archived session again, at exactly `path`.
    ///
    /// - The path exists and is a worktree of this project on `branch`: nothing to do
    ///   ([`RestoreSource::AlreadyPresent`]). A repeated call after a failure is safe.
    /// - The path exists otherwise: [`Error::PathExists`]. The function never uses it.
    /// - `branch` exists: add the worktree on it ([`RestoreSource::Branch`]).
    /// - Else make `branch` at `base_commit` ([`RestoreSource::BaseCommit`]). When `base_commit`
    ///   is `None` or the commit is gone, use the tip of `base_branch`
    ///   ([`RestoreSource::BaseTip`]). If that is not a commit, the result is
    ///   [`Error::BaseMissing`].
    pub async fn restore_worktree(
        &self,
        project: &Path,
        path: &Path,
        branch: &str,
        base_branch: &str,
        base_commit: Option<&str>,
    ) -> Result<RestoreSource> {
        check_ref_arg(branch, "branch")?;
        check_ref_arg(base_branch, "base")?;
        if let Some(commit) = base_commit {
            check_ref_arg(commit, "base commit")?;
        }
        let path = absolute(path)?;
        // An entry of a removed worktree can be left behind. It would make git refuse the path.
        self.prune_worktrees(project).await?;
        if tokio::fs::try_exists(&path).await.map_err(Error::Io)? {
            // Compare real paths: git can report a path with symlinks resolved.
            let real = tokio::fs::canonicalize(&path).await.map_err(Error::Io)?;
            let mut known = false;
            for w in self.list_worktrees(project).await? {
                if !w.prunable
                    && w.branch.as_deref() == Some(branch)
                    && tokio::fs::canonicalize(&w.path)
                        .await
                        .is_ok_and(|p| p == real)
                {
                    known = true;
                    break;
                }
            }
            return if known {
                Ok(RestoreSource::AlreadyPresent)
            } else {
                Err(Error::PathExists {
                    path: path.display().to_string(),
                })
            };
        }
        if let Some(parent) = path.parent() {
            tokio::fs::create_dir_all(parent).await.map_err(Error::Io)?;
        }
        if self.branch_exists(project, branch).await? {
            self.run(Some(project), args!["worktree", "add", "-q", path, branch])
                .await?;
            return Ok(RestoreSource::Branch);
        }
        let (start, source) = match base_commit {
            Some(commit) => match self.resolve_commit(project, commit).await? {
                Some(id) => (Some(id), RestoreSource::BaseCommit),
                None => (None, RestoreSource::BaseTip),
            },
            None => (None, RestoreSource::BaseTip),
        };
        let start = match start {
            Some(id) => id,
            None => {
                let tip = format!("refs/heads/{base_branch}");
                match self.resolve_commit(project, &tip).await? {
                    Some(id) => id,
                    None => {
                        return Err(Error::BaseMissing {
                            base: base_branch.to_owned(),
                        });
                    }
                }
            }
        };
        self.run(
            Some(project),
            args!["worktree", "add", "-q", "-b", branch, path, start.as_str()],
        )
        .await?;
        Ok(source)
    }

    /// Remove a worktree. Keep `branch` if it has commits outside `base`.
    ///
    /// Git refuses to remove a dirty worktree unless `force` is true. The
    /// branch is deleted only if `base` contains all its commits.
    pub async fn remove_worktree(
        &self,
        project: &Path,
        worktree: &Path,
        branch: &str,
        base: &str,
        force: bool,
    ) -> Result<RemoveOutcome> {
        check_ref_arg(branch, "branch")?;
        check_ref_arg(base, "base")?;
        let worktree = absolute(worktree)?;

        // Check everything that can fail before any change. Then a failure
        // leaves the worktree as it was.
        let base_id = self
            .resolve_commit(project, base)
            .await?
            .ok_or_else(|| Error::InvalidInput(format!("base does not name a commit: {base:?}")))?;
        let branch_ref = format!("refs/heads/{branch}");
        let branch_id = self.resolve_commit(project, &branch_ref).await?;
        let merged = match &branch_id {
            Some(id) => self.is_ancestor(project, id, &base_id).await?,
            None => false,
        };

        let worktree_removed = tokio::fs::try_exists(&worktree).await.map_err(Error::Io)?;
        if worktree_removed {
            if force {
                self.run(
                    Some(project),
                    args!["worktree", "remove", "--force", "--force", "--", worktree],
                )
                .await?;
            } else {
                self.run(Some(project), args!["worktree", "remove", "--", worktree])
                    .await?;
            }
        } else {
            self.prune_worktrees(project).await?;
        }

        let outcome = match branch_id {
            None => BranchOutcome::Missing,
            Some(id) if merged => {
                // Delete only if the branch still points to the commit that
                // we checked. A new commit in the meantime keeps the branch.
                self.run(Some(project), args!["update-ref", "-d", branch_ref, id])
                    .await?;
                BranchOutcome::Deleted
            }
            Some(_) => BranchOutcome::KeptUnmerged,
        };
        Ok(RemoveOutcome {
            worktree_removed,
            branch: outcome,
        })
    }

    /// List all worktrees of a project, with the main checkout first.
    pub async fn list_worktrees(&self, project: &Path) -> Result<Vec<Worktree>> {
        let out = self
            .run(
                Some(project),
                args!["worktree", "list", "--porcelain", "-z"],
            )
            .await?;
        parse_worktree_list(&out)
    }

    /// Remove the entries of worktrees whose directory is gone.
    pub async fn prune_worktrees(&self, project: &Path) -> Result<()> {
        self.run(Some(project), args!["worktree", "prune"]).await?;
        Ok(())
    }

    async fn branch_exists(&self, project: &Path, branch: &str) -> Result<bool> {
        let full = format!("refs/heads/{branch}");
        Ok(self.resolve_commit(project, &full).await?.is_some())
    }

    /// Resolve a revision to a commit ID. Return `None` if it does not exist.
    pub(crate) async fn resolve_commit(&self, project: &Path, rev: &str) -> Result<Option<String>> {
        let spec = format!("{rev}^{{commit}}");
        let out = self
            .output(
                Some(project),
                args!["rev-parse", "--verify", "--quiet", spec],
            )
            .await?;
        match out.status.code() {
            Some(0) => Ok(Some(String::from_utf8_lossy(&out.stdout).trim().to_owned())),
            Some(1) => Ok(None),
            _ => Err(crate::command::command_error(args!["rev-parse"], &out)),
        }
    }

    /// Fail with [`Error::BaseNotCommit`] if `base` does not name a commit.
    async fn require_commit(&self, project: &Path, base: &str) -> Result<()> {
        match self.resolve_commit(project, base).await? {
            Some(_) => Ok(()),
            None => Err(Error::BaseNotCommit {
                base: base.to_owned(),
            }),
        }
    }

    /// True if commit `id` is an ancestor of commit `base_id`.
    async fn is_ancestor(&self, project: &Path, id: &str, base_id: &str) -> Result<bool> {
        let out = self
            .output(
                Some(project),
                args!["merge-base", "--is-ancestor", id, base_id],
            )
            .await?;
        match out.status.code() {
            Some(0) => Ok(true),
            Some(1) => Ok(false),
            _ => Err(crate::command::command_error(args!["merge-base"], &out)),
        }
    }
}

/// Make a path absolute, so that git and this crate use the same path.
fn absolute(path: &Path) -> Result<PathBuf> {
    std::path::absolute(path).map_err(Error::Io)
}

/// A random slug of 12 hex characters.
fn new_slug() -> String {
    let id = uuid::Uuid::new_v4().simple().to_string();
    id[..12].to_owned()
}

/// Parse `git worktree list --porcelain -z`.
///
/// Each field ends with a NUL byte. An empty field ends a record.
fn parse_worktree_list(out: &[u8]) -> Result<Vec<Worktree>> {
    let mut list = Vec::new();
    let mut current: Option<Worktree> = None;
    for field in out.split(|b| *b == 0) {
        if field.is_empty() {
            list.extend(current.take());
            continue;
        }
        let (key, value) = match field.iter().position(|b| *b == b' ') {
            Some(i) => (&field[..i], Some(&field[i + 1..])),
            None => (field, None),
        };
        if key == b"worktree" {
            list.extend(current.take());
            let path = value.ok_or_else(|| Error::Parse("worktree without path".to_owned()))?;
            current = Some(Worktree {
                path: PathBuf::from(OsString::from_vec(path.to_vec())),
                head: None,
                branch: None,
                detached: false,
                bare: false,
                locked: false,
                prunable: false,
            });
            continue;
        }
        let wt = current
            .as_mut()
            .ok_or_else(|| Error::Parse("field before worktree".to_owned()))?;
        let text = || value.map(|v| String::from_utf8_lossy(v).into_owned());
        match key {
            b"HEAD" => wt.head = text(),
            b"branch" => {
                wt.branch = text().map(|b| b.strip_prefix("refs/heads/").unwrap_or(&b).to_owned());
            }
            b"detached" => wt.detached = true,
            b"bare" => wt.bare = true,
            b"locked" => wt.locked = true,
            b"prunable" => wt.prunable = true,
            _ => {}
        }
    }
    list.extend(current);
    Ok(list)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_list() {
        let out = b"worktree /a\0HEAD abc\0branch refs/heads/main\0\0worktree /b c\0HEAD def\0detached\0locked why\0prunable gone\0\0";
        let list = parse_worktree_list(out).unwrap();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].path, PathBuf::from("/a"));
        assert_eq!(list[0].branch.as_deref(), Some("main"));
        assert_eq!(list[1].path, PathBuf::from("/b c"));
        assert!(list[1].detached && list[1].locked && list[1].prunable);
    }

    #[test]
    fn slug_is_safe() {
        let s = new_slug();
        assert_eq!(s.len(), 12);
        assert!(s.bytes().all(|b| b.is_ascii_hexdigit()));
    }
}
