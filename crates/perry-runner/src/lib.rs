//! perry-runner library. See docs/design.md.
//!
//! - [`AgentBackend`] hides the agent process behind a trait.
//! - [`PiBackend`] runs `pi --mode rpc`.
//! - [`SessionSupervisor`] owns one process per session, the idle timeout
//!   and the per-session [`EventBuffer`].
//!
//! Event payloads are raw `serde_json::Value`.

pub mod backend;
pub mod buffer;
pub mod commands;
pub mod error;
pub mod pi;
pub mod supervisor;

pub use backend::{AgentBackend, AgentSession, EventStream, SessionConfig};
pub use buffer::{EventBuffer, SeqEvent};
pub use error::{Error, Gap, Result};
pub use pi::{PiBackend, PiSession};
pub use supervisor::{
    SESSION_STOPPED_EVENT, SessionStatus, SessionSupervisor, StopReason, SupervisorConfig,
};
