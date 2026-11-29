//! The adapter trait that hides the agent (pi) from the rest of the runner.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fmt;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;
use tokio::sync::mpsc;

use crate::error::Result;

/// Makes extra environment values each time the backend starts a process. The values win over
/// `SessionConfig::env`. The delegate service uses it for a new token at each process start.
#[derive(Clone)]
pub struct EnvHook(pub Arc<dyn Fn() -> BTreeMap<String, String> + Send + Sync>);

impl fmt::Debug for EnvHook {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("EnvHook(..)")
    }
}

/// The answer of an [`ArgsHook`]: extra pi arguments, or a text for the user when the hook fails.
pub type ArgsFuture =
    Pin<Box<dyn Future<Output = std::result::Result<Vec<OsString>, String>> + Send>>;

/// Makes extra pi arguments at each process start. The argument is the working directory. When
/// it fails, the process starts without the arguments and the supervisor publishes the text as
/// a warning of the session. The extension flags use it (WI-059).
#[derive(Clone)]
pub struct ArgsHook(pub Arc<dyn Fn(PathBuf) -> ArgsFuture + Send + Sync>);

impl fmt::Debug for ArgsHook {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ArgsHook(..)")
    }
}

/// How to start one agent session.
#[derive(Debug, Clone, Default)]
pub struct SessionConfig {
    /// Working directory of the agent process.
    pub cwd: PathBuf,
    /// Extra environment variables (for example `PI_CODING_AGENT_DIR` and provider keys).
    pub env: BTreeMap<String, String>,
    /// Directory for the agent session files.
    pub session_dir: PathBuf,
    /// Session file to resume. `None` starts a new session.
    pub session_file: Option<PathBuf>,
    /// The pi session id for a new session (`--session-id`). Ignored when `session_file` is
    /// set. Pi finds the session of this id in `session_dir`, or makes it.
    pub session_id: Option<String>,
    /// Fork this session file into the new session (`--fork`). Needs `session_id`. Ignored
    /// when `session_file` is set, because pi does not allow `--fork` with `--session`.
    pub fork_from: Option<PathBuf>,
    /// Model id for `--model`.
    pub model: Option<String>,
    /// Start without a session file (`--no-session`). The backend ignores `session_dir` and
    /// `session_file` then. The model query of the runner uses this.
    pub no_session: bool,
    /// Environment that the backend asks for at each process start.
    pub env_hook: Option<EnvHook>,
    /// Extra pi arguments. The backend adds them after its own arguments.
    pub extra_args: Vec<OsString>,
    /// Extra pi arguments that the supervisor asks for at each process start. They replace
    /// `extra_args`.
    pub args_hook: Option<ArgsHook>,
}

/// The raw events of one running agent process.
///
/// The stream ends (`recv` returns `None`) when the process exits.
pub type EventStream = mpsc::UnboundedReceiver<Value>;

/// Starts agent processes.
pub trait AgentBackend: Send + Sync + 'static {
    type Session: AgentSession;

    /// Start a session. Returns the control handle and the event stream.
    /// The stream is the single subscription to the events of this process.
    fn start(
        &self,
        config: &SessionConfig,
    ) -> impl Future<Output = Result<(Self::Session, EventStream)>> + Send;
}

/// Control handle of one running agent process.
pub trait AgentSession: Send + Sync + 'static {
    /// Send one RPC command (a JSON object) and wait for its response record.
    /// The backend adds an `id` when the command has none.
    fn send(&self, command: Value) -> impl Future<Output = Result<Value>> + Send;

    /// Send an `extension_ui_response` record. It has no response from the agent.
    fn send_ui_response(&self, response: Value) -> impl Future<Output = Result<()>> + Send;

    /// Stop the process. Close stdin, wait `grace`, send SIGTERM, wait `grace`, then kill.
    fn stop(&self, grace: Duration) -> impl Future<Output = Result<()>> + Send;
}
