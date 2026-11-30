//! Git operations (`git` messages). They run through `perry-git`.
//!
//! Git error text can contain a clone URL with a token. [`redact`] removes the
//! user info and the query of every URL in a text. The runner never logs the
//! URL of a clone.

use std::path::Path;

use perry_git::Git;
use perry_protocol::RestoredFrom;
use perry_protocol::runner::{GitOp, GitResult, WorktreeStatus};

use super::OpError;

/// Replace the user info and the query of each URL in `text`.
///
/// `https://user:token@host/path?x=1` becomes `https://***@host/path?***`.
pub fn redact(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut first = true;
    for word in text.split(' ') {
        if !first {
            out.push(' ');
        }
        first = false;
        match word.find("://") {
            Some(scheme_end) => {
                let (scheme, rest) = word.split_at(scheme_end + 3);
                let rest = rest
                    .split_once('?')
                    .map_or_else(|| rest.to_owned(), |(before, _)| format!("{before}?***"));
                // User info ends at the last `@` before the first `/`.
                let authority_end = rest.find('/').unwrap_or(rest.len());
                let rest = match rest[..authority_end].rfind('@') {
                    Some(at) => format!("***{}", &rest[at..]),
                    None => rest,
                };
                out.push_str(scheme);
                out.push_str(&rest);
            }
            None => out.push_str(word),
        }
    }
    out
}

fn git_error(e: perry_git::Error) -> OpError {
    let code = match &e {
        perry_git::Error::InvalidInput(_) => "invalid_input",
        perry_git::Error::BaseNotCommit { .. } => "base_not_commit",
        perry_git::Error::PathExists { .. } => "worktree_path_exists",
        perry_git::Error::BaseMissing { .. } => "base_missing",
        perry_git::Error::BranchMissing { .. } => "branch_missing",
        perry_git::Error::DirtyTree => "dirty_tree",
        perry_git::Error::BranchInUse { .. } => "branch_in_use",
        _ => "git_failed",
    };
    // Log the kind only. The text can hold a URL.
    tracing::warn!(code, "git operation failed");
    OpError::new(code, redact(&e.to_string()))
}

fn absolute(path: &str, what: &str) -> Result<std::path::PathBuf, OpError> {
    let p = Path::new(path);
    if p.is_absolute() {
        Ok(p.to_owned())
    } else {
        Err(OpError::new(
            "invalid_input",
            format!("{what} must be an absolute path"),
        ))
    }
}

/// Run one git operation.
pub async fn run(git: &Git, op: GitOp) -> Result<GitResult, OpError> {
    match op {
        GitOp::Clone { url, path, branch } => {
            let dest = absolute(&path, "path")?;
            tracing::info!(path = %dest.display(), "git clone");
            git.clone_branch(&url, &dest, branch.as_deref())
                .await
                .map_err(git_error)?;
            let default_branch = git
                .current_branch(&dest)
                .await
                .map_err(git_error)?
                .unwrap_or_default();
            Ok(GitResult::Clone { default_branch })
        }
        GitOp::Init {
            path,
            default_branch,
        } => {
            let dest = absolute(&path, "path")?;
            tracing::info!(path = %dest.display(), "git init");
            git.init_project(&dest, Some(&default_branch))
                .await
                .map_err(git_error)?;
            Ok(GitResult::Init)
        }
        GitOp::WorktreeAdd {
            repo_path,
            worktree_path,
            branch,
            base_branch,
        } => {
            let repo = absolute(&repo_path, "repo_path")?;
            let wt = absolute(&worktree_path, "worktree_path")?;
            tracing::info!(path = %wt.display(), "git worktree add");
            let base_commit = git
                .add_worktree(&repo, &wt, &branch, &base_branch)
                .await
                .map_err(git_error)?;
            Ok(GitResult::WorktreeAdd {
                base_commit: Some(base_commit),
            })
        }
        GitOp::WorktreeFork {
            repo_path,
            worktree_path,
            branch,
            from_worktree_path,
        } => {
            let repo = absolute(&repo_path, "repo_path")?;
            let wt = absolute(&worktree_path, "worktree_path")?;
            let from = absolute(&from_worktree_path, "from_worktree_path")?;
            tracing::info!(path = %wt.display(), "git worktree fork");
            let base_commit = git
                .fork_worktree(&repo, &wt, &branch, &from)
                .await
                .map_err(git_error)?;
            Ok(GitResult::WorktreeAdd {
                base_commit: Some(base_commit),
            })
        }
        GitOp::WorktreeRestore {
            repo_path,
            worktree_path,
            branch,
            base_branch,
            base_commit,
        } => {
            let repo = absolute(&repo_path, "repo_path")?;
            let wt = absolute(&worktree_path, "worktree_path")?;
            tracing::info!(path = %wt.display(), "git worktree restore");
            let source = git
                .restore_worktree(&repo, &wt, &branch, &base_branch, base_commit.as_deref())
                .await
                .map_err(git_error)?;
            Ok(GitResult::WorktreeRestore {
                restored_from: match source {
                    perry_git::RestoreSource::Branch => RestoredFrom::Branch,
                    perry_git::RestoreSource::BaseCommit => RestoredFrom::BaseCommit,
                    perry_git::RestoreSource::BaseTip => RestoredFrom::BaseTip,
                    perry_git::RestoreSource::AlreadyPresent => RestoredFrom::Existing,
                },
            })
        }
        GitOp::WorktreeRemove {
            repo_path,
            worktree_path,
            branch,
            base_branch,
        } => {
            let repo = absolute(&repo_path, "repo_path")?;
            let wt = absolute(&worktree_path, "worktree_path")?;
            tracing::info!(path = %wt.display(), "git worktree remove");
            let first = git
                .remove_worktree(&repo, &wt, &branch, &base_branch, false)
                .await;
            let outcome = match first {
                Ok(o) => o,
                Err(e) => {
                    // The call can fail after git removed the worktree (for example
                    // when the branch update fails). A second call is safe and
                    // finishes the job. Do not retry when the worktree still exists:
                    // then the first step failed (for example a dirty worktree).
                    if tokio::fs::try_exists(&wt).await.unwrap_or(true) {
                        return Err(git_error(e));
                    }
                    tracing::info!("worktree is gone after an error, calling remove again");
                    git.remove_worktree(&repo, &wt, &branch, &base_branch, false)
                        .await
                        .map_err(git_error)?
                }
            };
            Ok(GitResult::WorktreeRemove {
                branch_kept: outcome.branch == perry_git::BranchOutcome::KeptUnmerged,
            })
        }
        GitOp::ListBranches {
            repo_path,
            query,
            limit,
        } => {
            let repo = absolute(&repo_path, "repo_path")?;
            let items = git
                .list_branches(&repo, query.as_deref(), limit as usize)
                .await
                .map_err(git_error)?
                .into_iter()
                .map(|b| perry_protocol::rest::BranchItem {
                    name: b.name,
                    remote: b.remote,
                })
                .collect();
            Ok(GitResult::Branches { items })
        }
        GitOp::InitialCommit { repo_path } => {
            let repo = absolute(&repo_path, "repo_path")?;
            tracing::info!(path = %repo.display(), "git initial commit");
            let created = git.make_initial_commit(&repo).await.map_err(git_error)?;
            Ok(GitResult::InitialCommit { created })
        }
        GitOp::Checkout { repo_path, branch } => {
            let repo = absolute(&repo_path, "repo_path")?;
            tracing::info!(path = %repo.display(), %branch, "git checkout");
            let commit = git
                .checkout_branch(&repo, &branch)
                .await
                .map_err(git_error)?;
            Ok(GitResult::Checkout { commit })
        }
        GitOp::Status {
            worktree_path,
            base_branch,
        } => {
            let wt = absolute(&worktree_path, "worktree_path")?;
            let s = git
                .worktree_status(&wt, &base_branch)
                .await
                .map_err(git_error)?;
            let clamp = |n: u64| u32::try_from(n).unwrap_or(u32::MAX);
            Ok(GitResult::Status {
                status: WorktreeStatus {
                    branch: s.branch.unwrap_or_else(|| "HEAD".to_owned()),
                    ahead: clamp(s.ahead),
                    behind: clamp(s.behind),
                    changed_files: u32::try_from(s.changed_files).unwrap_or(u32::MAX),
                },
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restore_errors_have_their_own_codes() {
        let e = git_error(perry_git::Error::PathExists { path: "/w".into() });
        assert_eq!(e.code, "worktree_path_exists");
        let e = git_error(perry_git::Error::BaseMissing {
            base: "main".into(),
        });
        assert_eq!(e.code, "base_missing");
    }

    #[test]
    fn redact_removes_user_info_and_query() {
        assert_eq!(
            redact("fatal: unable to access 'https://user:tok3n@example.com/a/b.git/': denied"),
            "fatal: unable to access 'https://***@example.com/a/b.git/': denied"
        );
        assert_eq!(
            redact("https://example.com/a?token=abc and more"),
            "https://example.com/a?*** and more"
        );
        assert_eq!(
            redact("ssh://git@host/x"),
            "ssh://***@host/x",
            "user info of ssh URLs is removed too"
        );
        assert_eq!(redact("no url here"), "no url here");
        assert_eq!(redact("https://example.com/a"), "https://example.com/a");
    }
}
