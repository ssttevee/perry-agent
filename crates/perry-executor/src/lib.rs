//! The Perry executor: a machine that runs commands for Perry sessions.
//!
//! An executor connects out to the Perry server with a WebSocket, proves its identity with an
//! ed25519 key, and then runs what the server sends: it applies git bundles to a checkout for
//! each session, writes forced files, runs commands, sends changes back, and opens terminals.
//! See `docs/design-v6.md` sections 4 and 6.

pub mod caps;
pub mod checkouts;
pub mod config;
pub mod conn;
pub mod doctor;
pub mod enroll;
pub mod error;
pub mod exec;
pub mod forced_files;
pub mod git;
pub mod install;
pub mod job;
pub mod prune;
pub mod pty_check;
pub mod release;
pub mod runtime;
pub mod service;
pub mod terminal;
pub mod tls;
pub mod upgrade;
pub mod urls;

pub use error::{Error, Result};

/// The version of this crate, as the bin prints it.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The text that `perry-executor --version` prints.
pub fn version_line() -> String {
    format!("perry-executor {VERSION}")
}

#[cfg(test)]
mod tests {
    #[test]
    fn version_line_has_name_and_version() {
        assert_eq!(
            super::version_line(),
            format!("perry-executor {}", env!("CARGO_PKG_VERSION"))
        );
    }
}
