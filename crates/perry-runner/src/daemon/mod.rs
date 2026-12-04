//! The runner daemon: a WebSocket server for the runner protocol (design sections 9 and 14).
//!
//! - [`Daemon::new`] makes the daemon. [`Daemon::serve`] accepts connections.
//! - The first frame of a connection is `hello` with the token. A wrong token closes the connection.
//! - One server connection is active. A new valid `hello` replaces the old connection.
//!   Pi processes and event buffers stay alive when a connection ends.
//! - Requests of one session run in order. Git and layer requests run in their own tasks.

mod attachment_ops;
mod chat_dir;
mod config;
mod conn;
pub mod dotfiles;
mod dotfiles_fs;
mod export_ops;
mod fork_ops;
mod forward;
pub mod fs;
pub mod git_ops;
mod import_ops;
pub mod layer_ops;
pub(crate) mod pi_schemas;
pub(crate) mod provider_models;
pub mod secret_ops;
mod terminal_ops;
mod thread_ops;

use std::sync::Arc;

use perry_git::Git;
use tokio::net::TcpListener;
use tokio::sync::{Mutex, watch};

pub use config::{ConfigError, DEFAULT_LISTEN, DEFAULT_WS_ROOT, DaemonConfig};

use crate::delegates::Delegates;
use crate::error::Error;
use crate::pi::PiBackend;
use crate::supervisor::SessionSupervisor;
use crate::terminal::Terminals;

/// An error answer for one request. It becomes a runner `error` message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpError {
    pub code: String,
    pub message: String,
}

impl OpError {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }
}

/// The error code on the wire for a supervisor error.
pub(crate) fn code_of(e: &Error) -> &'static str {
    match e {
        Error::Spawn(_) => "spawn_failed",
        Error::Io(_) => "io_error",
        Error::Json(_) => "invalid_json",
        Error::InvalidCommand(_) => "invalid_command",
        Error::DuplicateCommandId(_) => "duplicate_command_id",
        Error::ProcessExited(_) => "process_exited",
        Error::Timeout(_) => "timeout",
        Error::NotRunning(_) => "not_running",
        Error::UnknownSession(_) => "unknown_session",
        Error::Busy(_) => "busy",
        Error::SessionExists(_) => "session_exists",
        Error::UiRequestNotPending(_) => "ui_request_not_pending",
        Error::Gap(_) => "gap",
    }
}

impl From<Error> for OpError {
    fn from(e: Error) -> Self {
        OpError::new(code_of(&e), e.to_string())
    }
}

/// State that all connections share.
pub(crate) struct State {
    pub config: DaemonConfig,
    pub supervisor: SessionSupervisor<PiBackend>,
    pub delegates: Delegates,
    pub git: Git,
    /// The shells on a PTY (design-v2 section 8.3).
    pub terminals: Arc<Terminals>,
    /// The environment settings of the workspace (WI-149).
    pub env_settings: Arc<crate::env_settings::EnvSettings>,
    /// Names this runner process. It is sent in `hello_ack`.
    pub boot_id: String,
    /// Serializes `write_layers`.
    pub layers_lock: Mutex<()>,
    /// The model lists of the short model queries. A layer change drops it.
    pub models: crate::models::ModelCache,
    /// The slash command lists of the short command queries. A layer change drops it.
    pub commands: crate::slash_commands::CommandCache,
    /// The extension discovery results. A layer change drops it.
    pub extensions: Arc<crate::extensions::ExtensionCache>,
    /// How to run the extension discovery.
    pub discovery: crate::extensions::Discovery,
    /// Grows with each authenticated connection. An older connection closes itself.
    pub generation: watch::Sender<u64>,
    /// One lock for each session. A request of a session holds it while it runs.
    /// So requests of an old and a new connection do not run at the same time.
    session_locks: std::sync::Mutex<std::collections::HashMap<String, Arc<Mutex<()>>>>,
    /// The answers of pi to `get_entries`, for the page requests of one read (WI-137).
    pub entries_cache: crate::entries_page::EntriesCache,
    /// The ssh-agents of the workspace and of the private sessions (WI-164).
    pub ssh: crate::ssh::SshAgents,
}

impl State {
    /// The lock of a session.
    pub fn session_lock(&self, key: &str) -> Arc<Mutex<()>> {
        self.session_locks
            .lock()
            .expect("session locks")
            .entry(key.to_owned())
            .or_default()
            .clone()
    }
}

/// An ID for this runner process: the start time and the process ID.
fn new_boot_id() -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    format!("{nanos:x}-{:x}", std::process::id())
}

/// The longest wait of the runner for the passphrase dialog of one try (the server waits 5
/// minutes).
const UNLOCK_REQUEST_WAIT: std::time::Duration = std::time::Duration::from_secs(6 * 60);

/// How the runner asks the server for the passphrase of a locked SSH key (WI-164).
fn ssh_asker(requests: Arc<crate::delegates::RunnerRequests>) -> crate::ssh::AskFn {
    use crate::ssh::UnlockError;
    use perry_protocol::runner::{RunnerRequest, RunnerResponse};
    Arc::new(move |session_id, key_id, retry| {
        let requests = requests.clone();
        Box::pin(async move {
            let request = RunnerRequest::SshUnlock {
                session_id,
                key_id,
                retry,
            };
            match requests.request_timeout(request, UNLOCK_REQUEST_WAIT).await {
                Ok(RunnerResponse::SshUnlockAnswer { passphrase }) => Ok(passphrase.0),
                Ok(RunnerResponse::Error { code, message }) => Err(match code.as_str() {
                    "denied" => UnlockError::Denied(message),
                    "timeout" => UnlockError::Timeout(message),
                    "cancelled" => UnlockError::Cancelled(message),
                    _ => UnlockError::Failed(message),
                }),
                Ok(_) => Err(UnlockError::Failed(
                    "the server answered with the wrong response".to_owned(),
                )),
                Err(e) => Err(UnlockError::Failed(format!(
                    "the server did not answer: {e}"
                ))),
            }
        })
    })
}

/// A git runner that reads the credential file of the workspace root.
fn git_with_credentials(ws_root: &std::path::Path) -> Git {
    secret_ops::git_env(ws_root)
        .into_iter()
        .fold(Git::new(), |git, (k, v)| git.with_env(k, v))
}

/// The runner daemon.
#[derive(Clone)]
pub struct Daemon {
    state: Arc<State>,
}

impl Daemon {
    /// Make the daemon. Call it inside a Tokio runtime.
    pub fn new(config: DaemonConfig) -> Self {
        let mut backend = PiBackend::new(config.pi_bin.clone());
        if let Some(extension) = &config.delegate_extension {
            backend =
                backend.with_extra_args(["--extension".into(), extension.clone().into_os_string()]);
        }
        let supervisor = SessionSupervisor::new(backend, config.supervisor.clone());
        let delegates = Delegates::new(config.delegates.clone());
        if let Err(e) = delegates.start(supervisor.clone()) {
            tracing::error!(error = %e, "cannot start the delegate service; delegates are off");
        }
        delegates
            .execs()
            .set_state_dir(config.ws_root.join(".perry").join("exec"));
        // A server that died between two steps of an import never sends the abort.
        {
            let ws_root = config.ws_root.clone();
            let session_dir = config.session_dir();
            tokio::task::spawn_blocking(move || {
                import_ops::sweep(&ws_root, &session_dir, std::time::Duration::from_secs(3600));
            });
        }
        let ssh = crate::ssh::SshAgents::new(
            config.ssh_root.clone(),
            config.ssh_agent_bin.clone(),
            config.ssh_add_bin.clone(),
        );
        ssh.set_asker(ssh_asker(delegates.requests().clone()));
        let git = git_with_credentials(&config.ws_root);
        let terminals = Terminals::new(config.terminal.clone());
        let (generation, _) = watch::channel(0);
        let env_settings = crate::env_settings::EnvSettings::new(config.ws_root.join("cache"));
        let discovery = crate::extensions::Discovery {
            node_bin: config.node_bin.clone(),
            script: config.introspect_script.clone(),
            pi_bin: config.pi_bin.clone(),
            agent_dir: config.agent_dir(),
            bundled: config.delegate_extension.clone(),
            timeout: config.discovery_timeout,
        };
        Self {
            state: Arc::new(State {
                supervisor,
                delegates,
                config,
                git,
                terminals,
                env_settings,
                boot_id: new_boot_id(),
                layers_lock: Mutex::new(()),
                models: crate::models::ModelCache::default(),
                commands: Default::default(),
                extensions: Arc::default(),
                discovery,
                generation,
                session_locks: std::sync::Mutex::new(std::collections::HashMap::new()),
                entries_cache: crate::entries_page::EntriesCache::default(),
                ssh,
            }),
        }
    }

    /// The session supervisor (for tests and for the shutdown).
    pub fn supervisor(&self) -> &SessionSupervisor<PiBackend> {
        &self.state.supervisor
    }

    /// The terminals of the runner (for tests and for the shutdown).
    pub fn terminals(&self) -> Arc<Terminals> {
        self.state.terminals.clone()
    }

    /// The delegate service (for tests).
    pub fn delegates(&self) -> &Delegates {
        &self.state.delegates
    }

    /// Accept connections until the future is dropped.
    pub async fn serve(&self, listener: TcpListener) -> std::io::Result<()> {
        loop {
            let (stream, peer) = listener.accept().await?;
            let state = self.state.clone();
            tokio::spawn(async move {
                conn::handle(state, stream, peer).await;
            });
        }
    }

    /// Stop all pi processes and all terminals.
    pub async fn shutdown(&self) {
        self.state.terminals.shutdown();
        self.state.supervisor.shutdown().await;
        self.state.ssh.shutdown().await;
    }
}
