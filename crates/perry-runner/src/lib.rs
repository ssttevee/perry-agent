//! perry-runner library. See docs/design.md.
//!
//! - [`AgentBackend`] hides the agent process behind a trait.
//! - [`PiBackend`] runs `pi --mode rpc`.
//! - [`SessionSupervisor`] owns one process per session, the idle timeout
//!   and the per-session [`EventBuffer`].
//!
//! - [`Daemon`] serves the runner protocol over WebSocket (module `daemon`).
//! - [`terminal::Terminals`] runs shells on a PTY with a replay buffer.
//! - Module `client` (feature `client`) has the server-side `RunnerClient`.
//!
//! Event payloads are raw `serde_json::Value`.

pub mod backend;
pub mod buffer;
#[cfg(feature = "client")]
pub mod client;
pub mod commands;
pub mod daemon;
pub mod delegates;
pub mod entries_page;
pub mod env_settings;
pub mod error;
pub mod exec;
pub mod extensions;
pub mod link;
pub mod links;
pub mod models;
pub mod pi;
pub mod short_pi;
pub mod side_chat;
pub mod slash_commands;
pub mod ssh;
pub mod snapshot;
pub mod stats;
pub mod supervisor;
pub mod terminal;
pub mod thread_search;
pub mod workspace_files;
pub mod workspace_messages;

pub use backend::{AgentBackend, AgentSession, ArgsHook, EnvHook, EventStream, SessionConfig};
pub use buffer::{EventBuffer, SeqEvent};
pub use daemon::{Daemon, DaemonConfig};
pub use error::{Error, Gap, Result};
pub use pi::{PiBackend, PiSession};
pub use supervisor::{
    Observer, ResponseFuture, SESSION_RELOADED_EVENT, SESSION_STOPPED_EVENT, SessionStatus,
    SessionSupervisor, StopReason, SupervisorConfig, queue_file_path,
};

/// The build id of this runner: `<version>+<git sha>[.dirty]`. See `build/build_id.rs`.
pub const BUILD_ID: &str = env!("PERRY_BUILD_ID");

#[cfg(test)]
mod build_id_tests {
    #[test]
    fn the_build_id_starts_with_the_version() {
        assert!(
            super::BUILD_ID.starts_with(&format!("{}+", env!("CARGO_PKG_VERSION"))),
            "{}",
            super::BUILD_ID
        );
    }
}
