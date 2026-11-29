//! Error types for the runner library.

use serde::Serialize;

/// The requested event `seq` is no longer in the ring buffer.
///
/// The caller must reload the session from the durable source (the pi
/// JSONL file) and then follow live events.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, thiserror::Error)]
#[error(
    "event gap: requested events after seq {requested}, but the oldest available seq is {oldest} (last seq {last})"
)]
pub struct Gap {
    /// The `since` value the caller sent.
    pub requested: u64,
    /// The oldest `seq` that the buffer still holds (0 when it is empty).
    pub oldest: u64,
    /// The newest `seq` that the buffer produced (0 when there is none).
    pub last: u64,
}

/// Errors from backends and from the supervisor.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("failed to start the agent process: {0}")]
    Spawn(#[source] std::io::Error),
    #[error("i/o error: {0}")]
    Io(#[from] std::io::Error),
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("invalid command: {0}")]
    InvalidCommand(String),
    #[error("a command with id `{0}` is already in flight")]
    DuplicateCommandId(String),
    #[error("the agent process exited{}", stderr_suffix(.0))]
    ProcessExited(String),
    #[error("timeout while waiting for a response to `{0}`")]
    Timeout(String),
    #[error("session `{0}` is not running")]
    NotRunning(String),
    #[error("session `{0}` is not known")]
    UnknownSession(String),
    #[error("session `{0}` is busy")]
    Busy(String),
    #[error("session `{0}` already exists")]
    SessionExists(String),
    #[error("extension UI request `{0}` is not pending")]
    UiRequestNotPending(String),
    #[error(transparent)]
    Gap(#[from] Gap),
}

fn stderr_suffix(tail: &str) -> String {
    if tail.is_empty() {
        String::new()
    } else {
        format!(" (stderr: {tail})")
    }
}

/// Result type of this crate.
pub type Result<T, E = Error> = std::result::Result<T, E>;
