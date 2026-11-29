use std::io;

/// Result type of this crate.
pub type Result<T> = std::result::Result<T, Error>;

/// Errors of git operations.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The `git` process did not start.
    #[error("cannot start git: {0}")]
    Spawn(#[source] io::Error),
    /// A file system step failed.
    #[error("file system error: {0}")]
    Io(#[source] io::Error),
    /// Git ran and returned a failure.
    #[error("git {subcommand} failed ({code}): {stderr}")]
    Command {
        /// The first git argument, for example `worktree`.
        subcommand: String,
        /// The exit code, or `signal` if a signal ended the process.
        code: String,
        /// The trimmed standard error text.
        stderr: String,
    },
    /// The base of a new worktree does not name a commit.
    ///
    /// The user can fix this. A repository without commits is the usual cause.
    #[error(
        "base {base:?} does not name a commit; make a first commit in the project or choose another base branch"
    )]
    BaseNotCommit {
        /// The base that the caller gave.
        base: String,
    },
    /// The path of a worktree that Perry should restore exists, and it is not that worktree.
    #[error("worktree path exists: {path}")]
    PathExists {
        /// The path.
        path: String,
    },
    /// A restore needs the base branch, and it is gone.
    #[error("base branch {base:?} does not exist, so the branch cannot be made again")]
    BaseMissing {
        /// The base branch of the worktree.
        base: String,
    },
    /// A checkout needs a branch that is neither local nor on `origin`.
    #[error("branch {branch:?} does not exist locally or on origin")]
    BranchMissing {
        /// The branch.
        branch: String,
    },
    /// A checkout cannot run, because the working tree has changes to tracked files.
    #[error("the working tree has uncommitted changes, so the branch cannot change")]
    DirtyTree,
    /// A checkout cannot run, because another worktree has the branch.
    #[error("branch {branch:?} is checked out in another worktree: {path}")]
    BranchInUse {
        /// The branch.
        branch: String,
        /// The other worktree.
        path: String,
    },
    /// The caller gave a value that is not safe or not valid.
    #[error("invalid input: {0}")]
    InvalidInput(String),
    /// Git output did not have the expected format.
    #[error("cannot parse git output: {0}")]
    Parse(String),
}
