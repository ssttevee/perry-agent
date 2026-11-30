//! Git operations for Perry projects and session worktrees.
//!
//! The crate runs the `git` CLI through `tokio::process`. It parses porcelain
//! output. It never uses a shell. Callers choose all paths. The runner follows
//! the layout in design section 8.2.
//!
//! Every operation is a method of [`Git`]. A `Git` value holds extra
//! environment variables for each child process. Use them for credentials
//! (for example `GIT_SSH_COMMAND`). Tests use them to isolate the git config.

mod branches;
mod changes;
mod command;
mod error;
mod project;
mod status;
mod worktree;

pub use branches::BranchEntry;
pub use changes::{Change, ChangeStatus, DiffText};
pub use command::Git;
pub use error::{Error, Result};
pub use status::WorktreeStatus;
pub use worktree::{BranchOutcome, CreatedWorktree, RemoveOutcome, RestoreSource, Worktree};
