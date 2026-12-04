//! The runner boundary of the API.
//!
//! The API talks to the workspace containers through the [`RunnerClient`] trait. WI-012 builds
//! the real client (one WebSocket for each workspace container). Tests use the fake in
//! [`super::fake`]. The trait uses the message data of `perry-protocol::runner`, but it hides
//! the request IDs and the connection handling.
//!
//! Rules for an implementation:
//!
//! - A method returns when the runner answers, or fails with [`RunnerError`].
//! - [`RunnerError::Timeout`] and [`RunnerError::Disconnected`] mean the outcome is not known. The API does not retry it.
//! - `resync` returns the replayed events in `seq` order. It never sends them as live events.
//! - `seq` is only valid inside one epoch. Live events carry the epoch. A resync with another
//!   epoch is a gap.
//! - `events` returns the live events of all workspaces. A replayed event is not live.

use std::collections::BTreeMap;

use async_trait::async_trait;
use perry_protocol::client_ws::ResyncStatus;
use perry_protocol::rest::UiResponse;
use perry_protocol::runner::{
    FsOp, FsResult, GitOp, GitResult, LayerFile, RunnerRequest, RunnerResponse, RunnerSecrets,
};
use perry_protocol::{SessionId, SessionStatus, TerminalExitReason, TerminalId, WorkspaceId};
use serde_json::Value;
use tokio::sync::broadcast;

/// Error from a runner call.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RunnerError {
    /// There is no connection to the runner of the workspace.
    #[error("runner is not available: {0}")]
    Unavailable(String),
    /// The runner did not answer in time. The runner may or may not have done the work.
    #[error("runner request timed out")]
    Timeout,
    /// The connection to the runner ended after the request was sent. The runner may or may
    /// not have done the work.
    #[error("the connection to the runner was lost")]
    Disconnected,
    /// The runner answered with an `error` message.
    #[error("runner error `{code}`: {message}")]
    Rejected { code: String, message: String },
}

/// Arguments to start or resume a pi process.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartSession {
    pub session_id: SessionId,
    pub cwd: String,
    pub pi_session_file: Option<String>,
    pub model: Option<String>,
    pub env: BTreeMap<String, String>,
    /// The session is a delegate: the pi process gets no `delegate` tool.
    pub delegate: bool,
    /// Fork the new session from this pi session file (a side chat). See
    /// `perry_protocol::runner::ServerToRunner::StartSession::fork_from`.
    pub fork_from: Option<String>,
    /// Set for each start of a side chat: its parent (WI-063).
    pub side_chat_of: Option<perry_protocol::runner::SideChatOf>,
}

/// Arguments to make a session from a user message of another session (WI-064).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForkSession {
    pub session_id: SessionId,
    pub cwd: String,
    /// The pi session file of the source session.
    pub parent_pi_session_file: String,
    /// The pi entry id of a user message on the active branch.
    pub entry_id: String,
    pub model: Option<String>,
    pub env: BTreeMap<String, String>,
}

/// The answer to `fork_session`: the new session and the text of the message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionForked {
    pub pi_session_id: Option<String>,
    pub pi_session_file: Option<String>,
    pub text: String,
}

/// The answer to `import_session` with `commit` (WI-129).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionImported {
    pub pi_session_id: String,
    pub pi_session_file: String,
}

/// The answer to `start_session`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionStarted {
    pub pi_session_id: Option<String>,
    pub pi_session_file: Option<String>,
    /// The epoch of the session event stream.
    pub epoch: Option<String>,
    /// The newest `seq` of the session when the runner answered.
    pub last_seq: Option<u64>,
    /// The fork point of a side chat that the runner forked in this start.
    pub fork_entry_id: Option<String>,
}

/// The position of the event stream of a session just before a command ran in the runner.
/// Live events continue after `last_seq`. The answer of the command can already include some
/// of them.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Watermark {
    pub epoch: Option<String>,
    pub last_seq: Option<u64>,
    /// The pi queue at `last_seq` (for `get_entries`). `None`: unknown.
    pub queue: Option<perry_protocol::QueuedPrompts>,
}

/// One replayed event.
#[derive(Debug, Clone, PartialEq)]
pub struct ReplayedEvent {
    pub seq: u64,
    pub event: Value,
}

/// The answer to `resync`.
#[derive(Debug, Clone, PartialEq)]
pub struct ResyncOutcome {
    /// The events after `since_seq`, in `seq` order. Empty for a gap.
    pub events: Vec<ReplayedEvent>,
    pub status: ResyncStatus,
    pub last_seq: u64,
    /// The epoch of the session event stream in the runner.
    pub epoch: Option<String>,
}

/// Arguments to start a terminal (a shell on a PTY) in the runner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalOpen {
    pub terminal_id: TerminalId,
    pub session_id: SessionId,
    pub cwd: String,
    pub cols: u16,
    pub rows: u16,
    /// The title, creator and time that the runner keeps for `terminal_list`.
    pub title: Option<String>,
    pub created_by: Option<perry_protocol::UserId>,
    pub created_at: Option<String>,
}

/// The kept output of a terminal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalReplay {
    /// The byte offset of the first byte of `data`.
    pub offset: u64,
    pub data: Vec<u8>,
    /// The PTY size at `offset`. `None` when the runner or executor does not send sizes.
    pub start_size: Option<perry_protocol::terminal::TerminalSize>,
    /// The resizes inside the replay. The new size applies before the byte at the offset.
    pub resizes: Vec<perry_protocol::terminal::TerminalResizeAt>,
}

/// A live message from a runner. It is not an answer to a request.
#[derive(Debug, Clone, PartialEq)]
pub enum RunnerEvent {
    SessionEvent {
        workspace_id: WorkspaceId,
        session_id: SessionId,
        epoch: Option<String>,
        seq: u64,
        event: Value,
    },
    /// The server lost events of a session (the runner buffer was too small, or a receiver
    /// lagged). Clients must resync.
    Gap {
        workspace_id: WorkspaceId,
        session_id: SessionId,
    },
    SessionState {
        workspace_id: WorkspaceId,
        session_id: SessionId,
        status: SessionStatus,
        process_alive: bool,
        last_seq: u64,
    },
    UiRequest {
        workspace_id: WorkspaceId,
        session_id: SessionId,
        request: Value,
    },
    /// Live output of a terminal. `offset` is the byte offset of the first byte.
    TerminalOutput {
        workspace_id: WorkspaceId,
        terminal_id: TerminalId,
        offset: u64,
        data: Vec<u8>,
    },
    /// The PTY size of a terminal changed. It is in order with `TerminalOutput`. The new size
    /// applies before the byte at `offset`.
    TerminalResized {
        workspace_id: WorkspaceId,
        terminal_id: TerminalId,
        offset: u64,
        cols: u16,
        rows: u16,
    },
    /// A terminal ended. It is the last event of the terminal.
    TerminalExited {
        workspace_id: WorkspaceId,
        terminal_id: TerminalId,
        code: Option<i32>,
        reason: TerminalExitReason,
    },
    /// The server connected to the runner of a workspace. `restarted` is `true` when the
    /// runner is a new process: its terminals are gone. When it is `false`, the runner kept
    /// its terminals, but it lost the watches of the old connection.
    RunnerConnected {
        workspace_id: WorkspaceId,
        restarted: bool,
    },
    /// The runner of a workspace stopped. Its terminals are gone.
    RunnerStopped { workspace_id: WorkspaceId },
}

/// The API view of the runners of all workspaces.
#[async_trait]
pub trait RunnerClient: Send + Sync + 'static {
    /// `Some(true)` when the runner of the workspace uses an old image (the last check of the
    /// server). `None` when the server has not checked or cannot tell.
    fn runner_image_outdated(&self, _workspace: WorkspaceId) -> Option<bool> {
        None
    }

    /// Where `/ws` of the runner container is. `None` when the server cannot tell.
    fn data_place(&self, _workspace: WorkspaceId) -> Option<perry_protocol::DataPlace> {
        None
    }

    async fn start_session(
        &self,
        workspace: WorkspaceId,
        request: StartSession,
    ) -> Result<SessionStarted, RunnerError>;

    async fn stop_session(
        &self,
        workspace: WorkspaceId,
        session: SessionId,
    ) -> Result<(), RunnerError>;

    /// Send a pi RPC command and return the raw pi response.
    async fn rpc(
        &self,
        workspace: WorkspaceId,
        session: SessionId,
        command: Value,
    ) -> Result<Value, RunnerError>;

    async fn ui_response(
        &self,
        workspace: WorkspaceId,
        session: SessionId,
        request_id: &str,
        response: UiResponse,
    ) -> Result<(), RunnerError>;

    /// Replay the events after `since_seq`. `epoch` is the epoch that `since_seq` belongs to.
    /// The runner answers with a gap when it has another epoch.
    async fn resync(
        &self,
        workspace: WorkspaceId,
        session: SessionId,
        since_seq: u64,
        epoch: Option<String>,
    ) -> Result<ResyncOutcome, RunnerError>;

    /// Like `rpc`. Also returns the position of the event stream before the command ran.
    /// The default body returns an unknown position.
    async fn rpc_marked(
        &self,
        workspace: WorkspaceId,
        session: SessionId,
        command: Value,
    ) -> Result<(Value, Watermark), RunnerError> {
        Ok((
            self.rpc(workspace, session, command).await?,
            Watermark::default(),
        ))
    }

    /// Stop the process of a session and drop its events in the runner. A session that the
    /// runner does not know is a success. The default body does nothing.
    async fn remove_session(
        &self,
        _workspace: WorkspaceId,
        _session: SessionId,
    ) -> Result<(), RunnerError> {
        Ok(())
    }

    async fn git(&self, workspace: WorkspaceId, op: GitOp) -> Result<GitResult, RunnerError>;

    /// Run a file system operation in the directory `cwd` of a session (design-v2 section
    /// 8.2). The runner needs no pi process. The default body fails, so an adapter without
    /// this method still builds.
    async fn fs(
        &self,
        _workspace: WorkspaceId,
        _cwd: String,
        _op: FsOp,
    ) -> Result<FsResult, RunnerError> {
        Err(RunnerError::Unavailable(
            "this runner client cannot read files".to_owned(),
        ))
    }

    /// Make or remove the directory of a chat (WI-046). Both are idempotent. The default body
    /// fails, so an adapter without this method still builds.
    async fn chat_dir(
        &self,
        _workspace: WorkspaceId,
        _op: perry_protocol::runner::ChatDirOp,
    ) -> Result<(), RunnerError> {
        Err(RunnerError::Unavailable(
            "this runner client cannot make chat directories".to_owned(),
        ))
    }

    /// Store a chunk of an uploaded file, or remove an uploaded file (WI-071). The default body
    /// fails, so an adapter without this method still builds.
    async fn attachment(
        &self,
        _workspace: WorkspaceId,
        _op: perry_protocol::runner::AttachmentOp,
    ) -> Result<(), RunnerError> {
        Err(RunnerError::Unavailable(
            "this runner client cannot store files".to_owned(),
        ))
    }

    /// Stage a chunk of an imported file, install the staged files, or abort an import
    /// (WI-129). `commit` answers `Some`, the other operations `None`. A runner that is too
    /// old answers `Rejected` with the code `unsupported`. The default body fails.
    async fn import_session(
        &self,
        _workspace: WorkspaceId,
        _op: perry_protocol::runner::ImportOp,
    ) -> Result<Option<SessionImported>, RunnerError> {
        Err(RunnerError::Unavailable(
            "this runner client cannot import sessions".to_owned(),
        ))
    }

    /// List the models of pi in `cwd` with the thinking levels of each model (design-v3
    /// section 3). The runner uses a short pi process, never a live session. The default body
    /// fails, so an adapter without this method still builds.
    async fn models(
        &self,
        _workspace: WorkspaceId,
        _cwd: String,
    ) -> Result<Vec<perry_protocol::ModelInfo>, RunnerError> {
        Err(RunnerError::Unavailable(
            "this runner client cannot list models".to_owned(),
        ))
    }

    /// List the slash commands of pi in `cwd` (design-v4 section 7.1). The runner uses a short
    /// pi process and caches the answer. The default body fails, so an adapter without this
    /// method still builds.
    async fn commands(
        &self,
        _workspace: WorkspaceId,
        _cwd: String,
    ) -> Result<Vec<perry_protocol::SlashCommand>, RunnerError> {
        Err(RunnerError::Unavailable(
            "this runner client cannot list commands".to_owned(),
        ))
    }

    /// Make a new session from a user message of another session (WI-064). The runner answers
    /// with the code `fork_cancelled` when an extension cancels, `invalid_input` when pi does not
    /// accept the entry, `not_found` when the source has no file, and `unsupported` when it is
    /// too old. The default body fails.
    async fn fork_session(
        &self,
        _workspace: WorkspaceId,
        _request: ForkSession,
    ) -> Result<SessionForked, RunnerError> {
        Err(RunnerError::Unavailable(
            "this runner client cannot fork sessions".to_owned(),
        ))
    }

    /// Describe the extensions and packages that a pi session in `cwd` loads (WI-059). A runner
    /// that is too old answers `Rejected` with the code `unsupported`. The default body fails.
    async fn extensions(
        &self,
        _workspace: WorkspaceId,
        _cwd: String,
    ) -> Result<perry_protocol::ExtensionsInfo, RunnerError> {
        Err(RunnerError::Unavailable(
            "this runner client cannot list extensions".to_owned(),
        ))
    }

    /// Read the HTML export of a session. The default body fails.
    async fn read_export(
        &self,
        _workspace: WorkspaceId,
        _session: SessionId,
    ) -> Result<String, RunnerError> {
        Err(RunnerError::Unavailable(
            "this runner client cannot read exports".to_owned(),
        ))
    }

    /// Read one page of a session file in the workspace (WI-146). The runner starts no pi. An
    /// old runner answers `Rejected` with the code `unsupported`. The default body fails.
    async fn read_thread_file(
        &self,
        _workspace: WorkspaceId,
        _file: String,
        _status: String,
        _before: Option<usize>,
        _limit: Option<usize>,
        _max_chars_per_item: Option<usize>,
    ) -> Result<Value, RunnerError> {
        Err(RunnerError::Unavailable(
            "this runner client cannot read session files".to_owned(),
        ))
    }

    /// Search session files in the workspace (WI-146). Returns the hits and `true` when the
    /// runner stopped early. An old runner answers `Rejected` with the code `unsupported`. The
    /// default body fails.
    async fn search_thread_files(
        &self,
        _workspace: WorkspaceId,
        _query: String,
        _files: Vec<perry_protocol::runner::SearchFile>,
        _limit: u32,
    ) -> Result<(Vec<perry_protocol::runner::ThreadFileHit>, bool), RunnerError> {
        Err(RunnerError::Unavailable(
            "this runner client cannot search session files".to_owned(),
        ))
    }

    /// Read or search files under a root of the workspace (WI-154). The root is a worktree or
    /// a project checkout that the server names. An old runner answers `Rejected` with the code
    /// `unsupported`. The default body fails.
    async fn read_workspace_files(
        &self,
        _workspace: WorkspaceId,
        _root: String,
        _path: String,
        _query: Option<String>,
        _offset: Option<usize>,
        _limit: Option<usize>,
    ) -> Result<Value, RunnerError> {
        Err(RunnerError::Unavailable(
            "this runner client cannot read workspace files".to_owned(),
        ))
    }

    /// Restart the idle pi process of a session on the same session file. The runner answers
    /// with the code `busy` while the agent runs. The default body fails.
    async fn reload_session(
        &self,
        _workspace: WorkspaceId,
        _session: SessionId,
    ) -> Result<(), RunnerError> {
        Err(RunnerError::Unavailable(
            "this runner client cannot reload sessions".to_owned(),
        ))
    }

    /// Read the JSON Schema files of the pi package in the runner (WI-057). The runner reads
    /// files only. A runner that is too old answers `Rejected` with the code `unsupported`.
    /// The default body fails, so an adapter without this method still builds.
    async fn pi_schemas(
        &self,
        _workspace: WorkspaceId,
    ) -> Result<perry_protocol::runner::PiSchemas, RunnerError> {
        Err(RunnerError::Unavailable(
            "this runner client cannot read the pi schemas".to_owned(),
        ))
    }

    /// Ask a model endpoint for its model ids through the runner (WI-139). A runner that is
    /// too old answers `Rejected` with the code `unsupported`.
    async fn list_provider_models(
        &self,
        _workspace: WorkspaceId,
        _base_url: String,
        _api_key: Option<String>,
    ) -> Result<Vec<String>, RunnerError> {
        Err(RunnerError::Unavailable(
            "this runner client cannot list provider models".to_owned(),
        ))
    }

    /// Write config layer files to the runner of the workspace. The runner builds the agent
    /// dir again (design section 10). A file with `content: None` is deleted.
    async fn write_layers(
        &self,
        workspace: WorkspaceId,
        files: Vec<LayerFile>,
    ) -> Result<(), RunnerError>;

    /// Replace both config layers and the secrets of the workspace in one step (design
    /// section 10). `layers` is the full state. The runner removes the files that it does not
    /// list. The default body fails, so an adapter without this method still builds.
    /// Use `crate::layers::push_workspace` to call it.
    async fn sync_config(
        &self,
        _workspace: WorkspaceId,
        _layers: Vec<LayerFile>,
        _secrets: RunnerSecrets,
        _env: Option<std::collections::BTreeMap<String, String>>,
    ) -> Result<(), RunnerError> {
        Err(RunnerError::Unavailable(
            "this runner client cannot sync the config".to_owned(),
        ))
    }

    /// Replace the SSH keys of the workspace agent in the runner (WI-164). `keys` are the
    /// instance and workspace keys. The default body fails. Use
    /// `crate::ssh_keys::push_workspace_keys` to call it.
    async fn set_ssh_keys(
        &self,
        _workspace: WorkspaceId,
        _keys: Vec<perry_protocol::runner::RunnerSshKey>,
    ) -> Result<(), RunnerError> {
        Err(RunnerError::Unavailable(
            "this runner client cannot set SSH keys".to_owned(),
        ))
    }

    /// Replace the user keys of a private session in the runner (WI-164). An empty list takes
    /// them back. The default body fails.
    async fn set_session_ssh_keys(
        &self,
        _workspace: WorkspaceId,
        _session: SessionId,
        _keys: Vec<perry_protocol::runner::RunnerSshKey>,
    ) -> Result<(), RunnerError> {
        Err(RunnerError::Unavailable(
            "this runner client cannot set SSH keys".to_owned(),
        ))
    }

    /// Replace the dotfiles of the workspace (design-v11 section 4). `files` is the full
    /// effective set. The runner removes the files that it wrote earlier and that the list does
    /// not have. The default body does nothing, so a test double without dotfiles still builds.
    /// Use `crate::layers::push_workspace` to call it.
    async fn sync_dotfiles(
        &self,
        _workspace: WorkspaceId,
        _files: Vec<perry_protocol::dotfiles::DotfileEntry>,
    ) -> Result<(), RunnerError> {
        Ok(())
    }

    /// Start a terminal in the runner (design-v2 section 8.3). The default body fails.
    async fn terminal_open(
        &self,
        _workspace: WorkspaceId,
        _request: TerminalOpen,
    ) -> Result<(), RunnerError> {
        unavailable_terminal()
    }

    /// The terminals that the runner holds. The server rebuilds its registry from it after a
    /// restart. The default body fails.
    async fn terminal_list(
        &self,
        _workspace: WorkspaceId,
    ) -> Result<Vec<perry_protocol::Terminal>, RunnerError> {
        unavailable_terminal()
    }

    /// Write bytes to a terminal. The call does not wait for the answer of the runner.
    async fn terminal_input(
        &self,
        _workspace: WorkspaceId,
        _terminal: TerminalId,
        _data: Vec<u8>,
    ) -> Result<(), RunnerError> {
        unavailable_terminal()
    }

    /// Set the size of a terminal. The call does not wait for the answer of the runner.
    async fn terminal_resize(
        &self,
        _workspace: WorkspaceId,
        _terminal: TerminalId,
        _cols: u16,
        _rows: u16,
    ) -> Result<(), RunnerError> {
        unavailable_terminal()
    }

    /// End a terminal. An unknown terminal is a success.
    async fn terminal_close(
        &self,
        _workspace: WorkspaceId,
        _terminal: TerminalId,
    ) -> Result<(), RunnerError> {
        unavailable_terminal()
    }

    /// Get the replay of a terminal. The first call also starts the live
    /// [`RunnerEvent::TerminalOutput`] events and holds the runner active. A later call gives
    /// a new replay and the live events go on without a break: the caller skips the bytes
    /// that are before the end of the replay. Fails with the code `unknown_terminal` when the
    /// runner does not have the terminal.
    async fn terminal_subscribe(
        &self,
        _workspace: WorkspaceId,
        _terminal: TerminalId,
    ) -> Result<TerminalReplay, RunnerError> {
        unavailable_terminal()
    }

    /// Stop the live output of a terminal. The runner is no longer held for it.
    async fn terminal_unsubscribe(
        &self,
        _workspace: WorkspaceId,
        _terminal: TerminalId,
    ) -> Result<(), RunnerError> {
        unavailable_terminal()
    }

    /// Send an exec message to the home runner of a workspace: `exec_output`, `exec_exit`,
    /// `exec_result_chunk` or `exec_failed` (design-v6 section 6.2). The call does not wait.
    /// Returns `false` when the message could not be queued. A message for a connection that
    /// is down is lost, and the runner has failed its execs already. The default body drops
    /// the message.
    fn exec_send(
        &self,
        _workspace: WorkspaceId,
        _msg: perry_protocol::runner::ServerToRunner,
    ) -> bool {
        false
    }

    /// Make the home runner sync a snapshot of a session to an executor, so that a terminal
    /// can open there (`executor_sync`). Waits up to `timeout`. The runner answers `Rejected`
    /// with the code `offline`, `forbidden`, `executor_lost`, `snapshot_failed`, `sync_failed`
    /// or `unsupported`. The default body fails.
    async fn executor_sync(
        &self,
        _workspace: WorkspaceId,
        _session: SessionId,
        _executor: perry_protocol::ExecutorId,
        _timeout: std::time::Duration,
    ) -> Result<(), RunnerError> {
        Err(RunnerError::Unavailable(
            "this runner client cannot sync executors".to_owned(),
        ))
    }

    /// Subscribe to the live messages of all runners. A slow receiver can lose messages
    /// (`RecvError::Lagged`). Clients find the gap with the `seq` numbers.
    fn events(&self) -> broadcast::Receiver<RunnerEvent>;
}

fn unavailable_terminal<T>() -> Result<T, RunnerError> {
    Err(RunnerError::Unavailable(
        "this runner client has no terminals".to_owned(),
    ))
}

/// Answers the requests of a runner (`create_delegate`, design-v2 section 7.2.1).
///
/// The pool calls it in a task of its own for each request. It never blocks the reader of the
/// connection. The handler can call the runner (for example `start_session`).
#[async_trait]
pub trait RunnerRequestHandler: Send + Sync + 'static {
    async fn handle(&self, workspace: WorkspaceId, body: RunnerRequest) -> RunnerResponse;

    /// The exec hooks below run in the pump of the runner connection, in the order of the
    /// frames, before the handler task starts. They must not block. The default bodies do
    /// nothing.
    ///
    /// A request arrived. Called before `handle` runs.
    fn request_begin(&self, _workspace: WorkspaceId, _body: &RunnerRequest) {}
    /// The answer to the `exec_start` request of `exec_id` was queued for the runner. Output of
    /// the exec can follow now.
    fn exec_responded(&self, _workspace: WorkspaceId, _exec_id: &str) {}
    /// A bundle chunk of an exec arrived from the runner.
    fn exec_chunk(&self, _workspace: WorkspaceId, _exec_id: String, _index: u32, _data: String) {}
    /// The runner cancels an exec.
    fn exec_cancel(&self, _workspace: WorkspaceId, _exec_id: String) {}
    /// The connection to the runner of a workspace ended. Its execs are over.
    fn runner_disconnected(&self, _workspace: WorkspaceId) {}
}

/// A runner client that fails every call. The server uses it until the real client exists.
#[derive(Debug)]
pub struct UnavailableRunner {
    events: broadcast::Sender<RunnerEvent>,
}

impl Default for UnavailableRunner {
    fn default() -> Self {
        Self {
            events: broadcast::channel(16).0,
        }
    }
}

fn unavailable<T>() -> Result<T, RunnerError> {
    Err(RunnerError::Unavailable(
        "no runner client is configured".to_owned(),
    ))
}

#[async_trait]
impl RunnerClient for UnavailableRunner {
    async fn start_session(
        &self,
        _: WorkspaceId,
        _: StartSession,
    ) -> Result<SessionStarted, RunnerError> {
        unavailable()
    }
    async fn stop_session(&self, _: WorkspaceId, _: SessionId) -> Result<(), RunnerError> {
        unavailable()
    }
    async fn rpc(&self, _: WorkspaceId, _: SessionId, _: Value) -> Result<Value, RunnerError> {
        unavailable()
    }
    async fn ui_response(
        &self,
        _: WorkspaceId,
        _: SessionId,
        _: &str,
        _: UiResponse,
    ) -> Result<(), RunnerError> {
        unavailable()
    }
    async fn resync(
        &self,
        _: WorkspaceId,
        _: SessionId,
        _: u64,
        _: Option<String>,
    ) -> Result<ResyncOutcome, RunnerError> {
        unavailable()
    }
    async fn git(&self, _: WorkspaceId, _: GitOp) -> Result<GitResult, RunnerError> {
        unavailable()
    }
    async fn write_layers(&self, _: WorkspaceId, _: Vec<LayerFile>) -> Result<(), RunnerError> {
        unavailable()
    }
    fn events(&self) -> broadcast::Receiver<RunnerEvent> {
        self.events.subscribe()
    }
}
