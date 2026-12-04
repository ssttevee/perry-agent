//! A fake runner client for tests. It records calls, returns scripted answers
//! and lets a test emit live runner events.

use std::collections::HashMap;
use std::sync::Mutex;

use async_trait::async_trait;
use perry_protocol::client_ws::ResyncStatus;
use perry_protocol::rest::UiResponse;
use perry_protocol::runner::{FsOp, FsResult, GitOp, GitResult, LayerFile, RunnerSecrets};
use perry_protocol::{SessionId, TerminalId, WorkspaceId};
use serde_json::{Value, json};
use tokio::sync::broadcast;

use super::runner::*;

/// A call that the API made.
#[derive(Debug, Clone, PartialEq)]
pub enum Call {
    StartSession {
        workspace: WorkspaceId,
        request: StartSession,
    },
    StopSession {
        workspace: WorkspaceId,
        session: SessionId,
    },
    Rpc {
        workspace: WorkspaceId,
        session: SessionId,
        command: Value,
    },
    UiResponse {
        workspace: WorkspaceId,
        session: SessionId,
        request_id: String,
        response: UiResponse,
    },
    Resync {
        workspace: WorkspaceId,
        session: SessionId,
        since_seq: u64,
        epoch: Option<String>,
    },
    RemoveSession {
        workspace: WorkspaceId,
        session: SessionId,
    },
    Git {
        workspace: WorkspaceId,
        op: GitOp,
    },
    Fs {
        workspace: WorkspaceId,
        cwd: String,
        op: FsOp,
    },
    ChatDir {
        workspace: WorkspaceId,
        op: perry_protocol::runner::ChatDirOp,
    },
    Attachment {
        workspace: WorkspaceId,
        op: perry_protocol::runner::AttachmentOp,
    },
    ImportSession {
        workspace: WorkspaceId,
        op: perry_protocol::runner::ImportOp,
    },
    Models {
        workspace: WorkspaceId,
        cwd: String,
    },
    Commands {
        workspace: WorkspaceId,
        cwd: String,
    },
    Extensions {
        workspace: WorkspaceId,
        cwd: String,
    },
    ReadExport {
        workspace: WorkspaceId,
        session: SessionId,
    },
    ReloadSession {
        workspace: WorkspaceId,
        session: SessionId,
    },
    ReadThreadFile {
        workspace: WorkspaceId,
        file: String,
        status: String,
        before: Option<usize>,
        limit: Option<usize>,
        max_chars_per_item: Option<usize>,
    },
    SearchThreadFiles {
        workspace: WorkspaceId,
        query: String,
        files: Vec<perry_protocol::runner::SearchFile>,
        limit: u32,
    },
    ReadWorkspaceFiles {
        workspace: WorkspaceId,
        root: String,
        path: String,
        query: Option<String>,
        offset: Option<usize>,
        limit: Option<usize>,
    },
    ForkSession {
        workspace: WorkspaceId,
        request: super::runner::ForkSession,
    },
    PiSchemas {
        workspace: WorkspaceId,
    },
    ListProviderModels {
        workspace: WorkspaceId,
        base_url: String,
        api_key: Option<String>,
    },
    WriteLayers {
        workspace: WorkspaceId,
        files: Vec<LayerFile>,
    },
    SyncConfig {
        workspace: WorkspaceId,
        layers: Vec<LayerFile>,
        secrets: RunnerSecrets,
        env: Option<std::collections::BTreeMap<String, String>>,
    },
    SetSshKeys {
        workspace: WorkspaceId,
        keys: Vec<perry_protocol::runner::RunnerSshKey>,
    },
    SetSessionSshKeys {
        workspace: WorkspaceId,
        session: SessionId,
        keys: Vec<perry_protocol::runner::RunnerSshKey>,
    },

    SyncDotfiles {
        workspace: WorkspaceId,
        files: Vec<perry_protocol::dotfiles::DotfileEntry>,
    },
    TerminalOpen {
        workspace: WorkspaceId,
        request: TerminalOpen,
    },
    TerminalList {
        workspace: WorkspaceId,
    },
    TerminalInput {
        workspace: WorkspaceId,
        terminal: TerminalId,
        data: Vec<u8>,
    },
    TerminalResize {
        workspace: WorkspaceId,
        terminal: TerminalId,
        cols: u16,
        rows: u16,
    },
    TerminalClose {
        workspace: WorkspaceId,
        terminal: TerminalId,
    },
    TerminalSubscribe {
        workspace: WorkspaceId,
        terminal: TerminalId,
    },
    TerminalUnsubscribe {
        workspace: WorkspaceId,
        terminal: TerminalId,
    },
    ExecutorSync {
        workspace: WorkspaceId,
        session: SessionId,
        executor: perry_protocol::ExecutorId,
    },
}

/// What the fake answers to `read_thread_file` and `search_thread_files` of one workspace.
#[derive(Default, Clone)]
struct ThreadFilesScript {
    page: Option<Value>,
    /// The result of `read_workspace_files` (WI-154).
    files: Option<Value>,
    hits: Vec<perry_protocol::runner::ThreadFileHit>,
    incomplete: bool,
    error: Option<RunnerError>,
    delay: Option<std::time::Duration>,
}

#[derive(Default)]
struct Inner {
    thread_files: HashMap<WorkspaceId, ThreadFilesScript>,
    calls: Vec<Call>,
    unavailable: bool,
    resync: Option<ResyncOutcome>,
    watermark: Watermark,
    fail_remove: Option<RunnerError>,
    rpc_replies: HashMap<String, Value>,
    fail_rpc: Option<RunnerError>,
    fail_ui: Option<RunnerError>,
    fail_resync: Option<RunnerError>,
    fail_git: Option<RunnerError>,
    /// The branch names that a `ListBranches` git operation lists.
    branches: Vec<String>,
    /// The answer to a `Status` git operation (default: branch `main`, all counts 0).
    git_status: Option<perry_protocol::runner::WorktreeStatus>,
    fail_fs: Option<RunnerError>,
    fs_reply: Option<FsResult>,
    fail_models: Option<RunnerError>,
    fail_pi_schemas: Option<RunnerError>,
    pi_schemas_reply: Option<perry_protocol::runner::PiSchemas>,
    fail_provider_models: Option<RunnerError>,
    provider_models_reply: Vec<String>,
    fail_chat_dir: Option<RunnerError>,
    fail_attachment: Option<RunnerError>,
    /// The next `import_session` call of this kind (`put`, `commit`, `abort`, `check` or `replace`) fails.
    fail_import: Vec<(&'static str, usize, RunnerError)>,
    models_reply: Option<Vec<perry_protocol::ModelInfo>>,
    fail_commands: Option<RunnerError>,
    commands_reply: Option<Vec<perry_protocol::SlashCommand>>,
    fail_extensions: Option<RunnerError>,
    extensions_reply: Option<perry_protocol::ExtensionsInfo>,
    fail_export: Option<RunnerError>,
    export_reply: Option<String>,
    fail_reload: Option<RunnerError>,
    fail_fork: Option<RunnerError>,
    fork_text: Option<String>,
    initial_commit_exists: bool,
    fail_start: Option<RunnerError>,
    /// Strict mode: the sessions that `start_session` started. Other sessions get
    /// `unknown_session`, like the real runner.
    strict_sessions: bool,
    started: std::collections::HashSet<SessionId>,
    fork_entry_id: Option<String>,
    fail_stop: Option<RunnerError>,
    fail_sync: Option<RunnerError>,
    sync_delay: std::time::Duration,
    resync_delay: std::time::Duration,
    /// The replay that `terminal_subscribe` returns. Empty at offset 0 when not set.
    terminal_replay: Option<TerminalReplay>,
    fail_terminal_open: Option<RunnerError>,
    /// The terminals that `terminal_list` returns.
    terminal_list: Vec<perry_protocol::Terminal>,
    fail_terminal_list: Option<RunnerError>,
    fail_terminal_subscribe: Option<RunnerError>,
    terminal_subscribe_delay: std::time::Duration,
    /// The exec messages that the server sent to the home runner (`exec_send`).
    exec_messages: Vec<(WorkspaceId, perry_protocol::runner::ServerToRunner)>,
    /// The answers of the next `executor_sync` calls. Without one, the call succeeds.
    sync_results: std::collections::VecDeque<Result<(), RunnerError>>,
    executor_sync_delay: std::time::Duration,
}

/// The fake runner.
pub struct FakeRunner {
    inner: Mutex<Inner>,
    events: broadcast::Sender<RunnerEvent>,
}

impl Default for FakeRunner {
    fn default() -> Self {
        Self {
            inner: Mutex::default(),
            events: broadcast::channel(256).0,
        }
    }
}

impl FakeRunner {
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn record(&self, call: Call) -> Result<(), RunnerError> {
        let mut inner = self.lock();
        inner.calls.push(call);
        if inner.unavailable {
            return Err(RunnerError::Unavailable("fake runner is down".to_owned()));
        }
        Ok(())
    }

    /// All calls so far.
    pub fn calls(&self) -> Vec<Call> {
        self.lock().calls.clone()
    }

    /// The exec messages that the server sent to the home runner, in order.
    pub fn exec_messages(&self) -> Vec<(WorkspaceId, perry_protocol::runner::ServerToRunner)> {
        self.lock().exec_messages.clone()
    }

    /// Queue the answer of the next `executor_sync` call.
    pub fn push_executor_sync_result(&self, result: Result<(), RunnerError>) {
        self.lock().sync_results.push_back(result);
    }

    /// Make `executor_sync` wait before it answers.
    pub fn set_executor_sync_delay(&self, delay: std::time::Duration) {
        self.lock().executor_sync_delay = delay;
    }

    /// Make every call fail with `Unavailable`.
    pub fn set_unavailable(&self, unavailable: bool) {
        self.lock().unavailable = unavailable;
    }

    /// Set the answer of the next resyncs.
    pub fn set_resync(&self, outcome: ResyncOutcome) {
        self.lock().resync = Some(outcome);
    }

    /// Set the position that `rpc_marked` returns.
    pub fn set_watermark(&self, epoch: Option<&str>, last_seq: Option<u64>) {
        let queue = self.lock().watermark.queue.take();
        self.lock().watermark = Watermark {
            epoch: epoch.map(str::to_owned),
            last_seq,
            queue,
        };
    }

    /// Set the pi queue that `rpc_marked` returns.
    pub fn set_queue(&self, queue: Option<perry_protocol::QueuedPrompts>) {
        self.lock().watermark.queue = queue;
    }

    /// Set the answer to the git operation `Status`.
    pub fn set_git_status(&self, status: perry_protocol::runner::WorktreeStatus) {
        self.lock().git_status = Some(status);
    }

    /// Make the next `remove_session` call fail.
    pub fn fail_next_remove(&self, error: RunnerError) {
        self.lock().fail_remove = Some(error);
    }

    /// Set the raw pi response for an RPC command type, for example `get_entries`.
    pub fn set_rpc_reply(&self, command_type: &str, reply: Value) {
        self.lock()
            .rpc_replies
            .insert(command_type.to_owned(), reply);
    }

    /// Make the next `rpc` call fail.
    pub fn fail_next_rpc(&self, error: RunnerError) {
        self.lock().fail_rpc = Some(error);
    }

    /// Make `resync` wait before it answers. Tests use this to let live events overtake it.
    pub fn set_resync_delay(&self, delay: std::time::Duration) {
        self.lock().resync_delay = delay;
    }

    /// Make the next `resync` call fail.
    pub fn fail_next_resync(&self, error: RunnerError) {
        self.lock().fail_resync = Some(error);
    }

    /// Make the next `ui_response` call fail.
    pub fn fail_next_ui_response(&self, error: RunnerError) {
        self.lock().fail_ui = Some(error);
    }

    /// Set the branch names that the fake lists (a name that starts with `origin/` counts as remote).
    pub fn set_branches(&self, names: &[&str]) {
        self.lock().branches = names.iter().map(|n| (*n).to_owned()).collect();
    }

    /// Make the next attachment call fail.
    pub fn fail_next_attachment(&self, error: RunnerError) {
        self.lock().fail_attachment = Some(error);
    }

    /// Make the next git call fail.
    pub fn fail_next_git(&self, error: RunnerError) {
        self.lock().fail_git = Some(error);
    }

    /// Make the next `fs` call fail.
    pub fn fail_next_fs(&self, error: RunnerError) {
        self.lock().fail_fs = Some(error);
    }

    /// Make the next `chat_dir` call fail.
    pub fn fail_next_chat_dir(&self, error: RunnerError) {
        self.lock().fail_chat_dir = Some(error);
    }

    /// Make the next `models` call fail.
    pub fn fail_next_models(&self, error: RunnerError) {
        self.lock().fail_models = Some(error);
    }

    /// Make the next `pi_schemas` call fail.
    pub fn fail_next_pi_schemas(&self, error: RunnerError) {
        self.lock().fail_pi_schemas = Some(error);
    }

    /// Make the next `list_provider_models` call fail.
    pub fn fail_next_provider_models(&self, error: RunnerError) {
        self.lock().fail_provider_models = Some(error);
    }

    /// Set the answer of the `list_provider_models` calls.
    pub fn set_provider_models(&self, ids: Vec<String>) {
        self.lock().provider_models_reply = ids;
    }

    /// Set the answer of the `pi_schemas` calls. The default answer is a small schema.
    pub fn set_pi_schemas(&self, schemas: perry_protocol::runner::PiSchemas) {
        self.lock().pi_schemas_reply = Some(schemas);
    }

    /// Set the answer of the `models` calls. The default answer is a list of two providers.
    pub fn set_models(&self, models: Vec<perry_protocol::ModelInfo>) {
        self.lock().models_reply = Some(models);
    }

    /// Make the next `extensions` call fail.
    pub fn fail_next_extensions(&self, error: RunnerError) {
        self.lock().fail_extensions = Some(error);
    }

    /// Set the answer of the `extensions` calls. The default answer has one extension.
    pub fn set_extensions(&self, info: perry_protocol::ExtensionsInfo) {
        self.lock().extensions_reply = Some(info);
    }

    /// Make the next `commands` call fail.
    pub fn fail_next_commands(&self, error: RunnerError) {
        self.lock().fail_commands = Some(error);
    }

    /// Set the answer of the `commands` calls. The default answer is one prompt command.
    pub fn set_commands(&self, commands: Vec<perry_protocol::SlashCommand>) {
        self.lock().commands_reply = Some(commands);
    }

    /// Make the next `read_export` call fail.
    pub fn fail_next_export(&self, error: RunnerError) {
        self.lock().fail_export = Some(error);
    }

    /// Set the HTML that `read_export` returns. The default answer is a rejected `not_found`.
    pub fn set_export(&self, html: &str) {
        self.lock().export_reply = Some(html.to_owned());
    }

    /// Set the page that `read_thread_file` returns for a workspace. The default answer is
    /// `not_found`.
    pub fn set_thread_file_page(&self, workspace: WorkspaceId, page: Value) {
        self.lock().thread_files.entry(workspace).or_default().page = Some(page);
    }

    /// Set the hits that `search_thread_files` returns for a workspace, and whether the runner
    /// says that it stopped early.
    pub fn set_thread_file_hits(
        &self,
        workspace: WorkspaceId,
        hits: Vec<perry_protocol::runner::ThreadFileHit>,
        incomplete: bool,
    ) {
        let mut inner = self.lock();
        let script = inner.thread_files.entry(workspace).or_default();
        script.hits = hits;
        script.incomplete = incomplete;
    }

    /// Set the result that `read_workspace_files` returns for a workspace. The default answer is
    /// `not_found`. `fail_thread_files` and `delay_thread_files` apply to it too.
    pub fn set_workspace_files(&self, workspace: WorkspaceId, result: Value) {
        self.lock().thread_files.entry(workspace).or_default().files = Some(result);
    }

    /// Make all `read_thread_file` and `search_thread_files` calls of a workspace fail (for
    /// example with `Rejected` `unsupported`, as an old runner does).
    pub fn fail_thread_files(&self, workspace: WorkspaceId, error: RunnerError) {
        self.lock().thread_files.entry(workspace).or_default().error = Some(error);
    }

    /// Make all `read_thread_file` and `search_thread_files` calls of a workspace wait first.
    pub fn delay_thread_files(&self, workspace: WorkspaceId, delay: std::time::Duration) {
        self.lock().thread_files.entry(workspace).or_default().delay = Some(delay);
    }

    /// Make the next `reload_session` call fail.
    pub fn fail_next_reload(&self, error: RunnerError) {
        self.lock().fail_reload = Some(error);
    }

    /// Make the next `import_session` call with this operation (`put`, `commit`, `abort`, `check` or `replace`)
    /// fail.
    pub fn fail_next_import(&self, op: &'static str, error: RunnerError) {
        self.fail_import_after(op, 0, error);
    }

    /// Like [`Self::fail_next_import`], after `skip` calls with this operation succeeded.
    pub fn fail_import_after(&self, op: &'static str, skip: usize, error: RunnerError) {
        self.lock().fail_import.push((op, skip, error));
    }

    /// Make the next `fork_session` call fail.
    pub fn fail_next_fork(&self, error: RunnerError) {
        self.lock().fail_fork = Some(error);
    }

    /// Set the text that `fork_session` returns (default: "forked text").
    pub fn set_fork_text(&self, text: &str) {
        self.lock().fork_text = Some(text.to_owned());
    }

    /// Set the answer of the next `fs` calls. The default answer is an empty one for the op.
    pub fn set_fs_reply(&self, reply: FsResult) {
        self.lock().fs_reply = Some(reply);
    }

    /// Make `InitialCommit` report that the project already has a commit.
    pub fn set_initial_commit_exists(&self, exists: bool) {
        self.lock().initial_commit_exists = exists;
    }

    /// Make `rpc` refuse a session that `start_session` did not start (`unknown_session`),
    /// like the real runner.
    pub fn set_strict_sessions(&self, strict: bool) {
        self.lock().strict_sessions = strict;
    }

    fn check_started(&self, session: SessionId) -> Result<(), RunnerError> {
        let inner = self.lock();
        if inner.strict_sessions && !inner.started.contains(&session) {
            return Err(RunnerError::Rejected {
                code: "unknown_session".to_owned(),
                message: format!("unknown session {session}"),
            });
        }
        Ok(())
    }

    /// Make the next `stop_session` call fail.
    pub fn fail_next_stop(&self, error: RunnerError) {
        self.lock().fail_stop = Some(error);
    }

    /// Make the next `sync_config` call fail.
    pub fn fail_next_sync(&self, error: RunnerError) {
        self.lock().fail_sync = Some(error);
    }

    /// Make `sync_config` wait before it answers (after it records the call).
    pub fn set_sync_delay(&self, delay: std::time::Duration) {
        self.lock().sync_delay = delay;
    }

    /// Make the next `start_session` call fail.
    pub fn fail_next_start(&self, error: RunnerError) {
        self.lock().fail_start = Some(error);
    }

    /// The fork point that the next side chat starts report.
    pub fn set_fork_entry_id(&self, id: Option<String>) {
        self.lock().fork_entry_id = id;
    }

    /// Set the replay that the next `terminal_subscribe` calls return.
    pub fn set_terminal_replay(&self, offset: u64, data: &[u8]) {
        self.lock().terminal_replay = Some(TerminalReplay {
            offset,
            data: data.to_vec(),
            start_size: None,
            resizes: Vec::new(),
        });
    }

    /// Make each `terminal_subscribe` call wait before it answers.
    pub fn set_terminal_subscribe_delay(&self, delay: std::time::Duration) {
        self.lock().terminal_subscribe_delay = delay;
    }

    /// Set the terminals that `terminal_list` returns (the terminals of a runner that the
    /// server does not know, for example after a server restart).
    pub fn set_terminal_list(&self, terminals: Vec<perry_protocol::Terminal>) {
        self.lock().terminal_list = terminals;
    }

    /// Make the next `terminal_list` call fail.
    pub fn fail_next_terminal_list(&self, error: RunnerError) {
        self.lock().fail_terminal_list = Some(error);
    }

    /// Make the next `terminal_open` call fail.
    pub fn fail_next_terminal_open(&self, error: RunnerError) {
        self.lock().fail_terminal_open = Some(error);
    }

    /// Make the next `terminal_subscribe` call fail.
    pub fn fail_next_terminal_subscribe(&self, error: RunnerError) {
        self.lock().fail_terminal_subscribe = Some(error);
    }

    /// Send a live runner event to the API.
    pub fn emit(&self, event: RunnerEvent) {
        let _ = self.events.send(event);
    }
}

#[async_trait]
impl RunnerClient for FakeRunner {
    async fn start_session(
        &self,
        workspace: WorkspaceId,
        request: StartSession,
    ) -> Result<SessionStarted, RunnerError> {
        let session = request.session_id;
        self.record(Call::StartSession {
            workspace,
            request: request.clone(),
        })?;
        if let Some(err) = self.lock().fail_start.take() {
            return Err(err);
        }
        self.lock().started.insert(session);
        Ok(SessionStarted {
            pi_session_id: Some(format!("pi-{session}")),
            pi_session_file: Some(format!("/ws/sessions/{session}.jsonl")),
            epoch: None,
            last_seq: None,
            fork_entry_id: self.lock().fork_entry_id.clone(),
        })
    }

    async fn stop_session(
        &self,
        workspace: WorkspaceId,
        session: SessionId,
    ) -> Result<(), RunnerError> {
        self.record(Call::StopSession { workspace, session })?;
        match self.lock().fail_stop.take() {
            Some(err) => Err(err),
            None => {
                self.lock().started.remove(&session);
                Ok(())
            }
        }
    }

    async fn rpc(
        &self,
        workspace: WorkspaceId,
        session: SessionId,
        command: Value,
    ) -> Result<Value, RunnerError> {
        self.record(Call::Rpc {
            workspace,
            session,
            command: command.clone(),
        })?;
        self.check_started(session)?;
        if let Some(error) = self.lock().fail_rpc.take() {
            return Err(error);
        }
        let kind = command
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let reply = self.lock().rpc_replies.get(kind).cloned();
        Ok(reply.unwrap_or_else(|| match kind {
            "get_entries" => json!({"type": "response", "success": true, "data": {"entries": [], "cursor": null}}),
            _ => json!({"type": "response", "command": kind, "success": true}),
        }))
    }

    async fn rpc_marked(
        &self,
        workspace: WorkspaceId,
        session: SessionId,
        command: Value,
    ) -> Result<(Value, Watermark), RunnerError> {
        let response = self.rpc(workspace, session, command).await?;
        Ok((response, self.lock().watermark.clone()))
    }

    async fn remove_session(
        &self,
        workspace: WorkspaceId,
        session: SessionId,
    ) -> Result<(), RunnerError> {
        self.record(Call::RemoveSession { workspace, session })?;
        match self.lock().fail_remove.take() {
            Some(err) => Err(err),
            None => Ok(()),
        }
    }

    async fn ui_response(
        &self,
        workspace: WorkspaceId,
        session: SessionId,
        request_id: &str,
        response: UiResponse,
    ) -> Result<(), RunnerError> {
        self.record(Call::UiResponse {
            workspace,
            session,
            request_id: request_id.to_owned(),
            response,
        })?;
        match self.lock().fail_ui.take() {
            Some(err) => Err(err),
            None => Ok(()),
        }
    }

    async fn resync(
        &self,
        workspace: WorkspaceId,
        session: SessionId,
        since_seq: u64,
        epoch: Option<String>,
    ) -> Result<ResyncOutcome, RunnerError> {
        self.record(Call::Resync {
            workspace,
            session,
            since_seq,
            epoch,
        })?;
        self.check_started(session)?;
        let delay = self.lock().resync_delay;
        if !delay.is_zero() {
            tokio::time::sleep(delay).await;
        }
        if let Some(err) = self.lock().fail_resync.take() {
            return Err(err);
        }
        Ok(self.lock().resync.clone().unwrap_or(ResyncOutcome {
            events: Vec::new(),
            status: ResyncStatus::Replayed,
            last_seq: since_seq,
            epoch: None,
        }))
    }

    async fn git(&self, workspace: WorkspaceId, op: GitOp) -> Result<GitResult, RunnerError> {
        self.record(Call::Git {
            workspace,
            op: op.clone(),
        })?;
        if let Some(err) = self.lock().fail_git.take() {
            return Err(err);
        }
        Ok(match op {
            GitOp::Clone { .. } => GitResult::Clone {
                default_branch: "main".to_owned(),
            },
            GitOp::Init { .. } => GitResult::Init,
            GitOp::WorktreeAdd { .. } => GitResult::WorktreeAdd {
                base_commit: Some("0123456789abcdef0123456789abcdef01234567".to_owned()),
            },
            GitOp::WorktreeFork { .. } => GitResult::WorktreeAdd {
                base_commit: Some("fedcba9876543210fedcba9876543210fedcba98".to_owned()),
            },
            GitOp::WorktreeRestore { base_commit, .. } => GitResult::WorktreeRestore {
                restored_from: match base_commit {
                    Some(_) => perry_protocol::RestoredFrom::BaseCommit,
                    None => perry_protocol::RestoredFrom::BaseTip,
                },
            },
            GitOp::WorktreeRemove { .. } => GitResult::WorktreeRemove { branch_kept: false },
            GitOp::InitialCommit { .. } => GitResult::InitialCommit {
                created: !self.lock().initial_commit_exists,
            },
            GitOp::Checkout { .. } => GitResult::Checkout {
                commit: "0123456789abcdef0123456789abcdef01234567".to_owned(),
            },
            GitOp::ListBranches { query, limit, .. } => {
                let names = self.lock().branches.clone();
                GitResult::Branches {
                    items: names
                        .into_iter()
                        .filter(|n| {
                            query
                                .as_deref()
                                .is_none_or(|q| n.to_lowercase().contains(&q.to_lowercase()))
                        })
                        .take(limit as usize)
                        .map(|name| perry_protocol::rest::BranchItem {
                            remote: name.starts_with("origin/"),
                            name,
                        })
                        .collect(),
                }
            }
            GitOp::Status { .. } => GitResult::Status {
                status: self.lock().git_status.clone().unwrap_or(
                    perry_protocol::runner::WorktreeStatus {
                        branch: "main".to_owned(),
                        ahead: 0,
                        behind: 0,
                        changed_files: 0,
                    },
                ),
            },
        })
    }

    async fn chat_dir(
        &self,
        workspace: WorkspaceId,
        op: perry_protocol::runner::ChatDirOp,
    ) -> Result<(), RunnerError> {
        self.record(Call::ChatDir { workspace, op })?;
        match self.lock().fail_chat_dir.take() {
            Some(err) => Err(err),
            None => Ok(()),
        }
    }

    async fn attachment(
        &self,
        workspace: WorkspaceId,
        op: perry_protocol::runner::AttachmentOp,
    ) -> Result<(), RunnerError> {
        self.record(Call::Attachment { workspace, op })?;
        match self.lock().fail_attachment.take() {
            Some(err) => Err(err),
            None => Ok(()),
        }
    }

    async fn import_session(
        &self,
        workspace: WorkspaceId,
        op: perry_protocol::runner::ImportOp,
    ) -> Result<Option<super::runner::SessionImported>, RunnerError> {
        use perry_protocol::runner::ImportOp;
        let kind = match &op {
            ImportOp::Put { .. } => "put",
            ImportOp::Commit { .. } | ImportOp::CommitLinked { .. } => "commit",
            ImportOp::Abort { .. } => "abort",
            ImportOp::CheckUnchanged { .. } => "check",
            ImportOp::Replace { .. } => "replace",
        };
        self.record(Call::ImportSession {
            workspace,
            op: op.clone(),
        })?;
        {
            let mut inner = self.lock();
            if let Some(at) = inner.fail_import.iter().position(|(k, _, _)| *k == kind) {
                if inner.fail_import[at].1 == 0 {
                    return Err(inner.fail_import.remove(at).2);
                }
                inner.fail_import[at].1 -= 1;
            }
        }
        Ok(match op {
            ImportOp::Commit { import_id, .. } | ImportOp::CommitLinked { import_id, .. } => {
                Some(super::runner::SessionImported {
                    pi_session_id: format!("pi-{import_id}"),
                    pi_session_file: format!(
                        "/ws/sessions/2026-11-01T10-00-00-000Z_pi-{import_id}.jsonl"
                    ),
                })
            }
            ImportOp::Replace {
                pi_session_file, ..
            } => Some(super::runner::SessionImported {
                pi_session_id: "replaced".to_owned(),
                pi_session_file,
            }),
            _ => None,
        })
    }

    async fn commands(
        &self,
        workspace: WorkspaceId,
        cwd: String,
    ) -> Result<Vec<perry_protocol::SlashCommand>, RunnerError> {
        self.record(Call::Commands { workspace, cwd })?;
        if let Some(err) = self.lock().fail_commands.take() {
            return Err(err);
        }
        Ok(self.lock().commands_reply.clone().unwrap_or_else(|| {
            vec![perry_protocol::SlashCommand {
                name: "review".to_owned(),
                description: Some("Review the diff".to_owned()),
                source: perry_protocol::CommandSource::Prompt,
            }]
        }))
    }

    async fn extensions(
        &self,
        workspace: WorkspaceId,
        cwd: String,
    ) -> Result<perry_protocol::ExtensionsInfo, RunnerError> {
        self.record(Call::Extensions { workspace, cwd })?;
        if let Some(err) = self.lock().fail_extensions.take() {
            return Err(err);
        }
        Ok(self
            .lock()
            .extensions_reply
            .clone()
            .unwrap_or_else(|| perry_protocol::ExtensionsInfo {
                extensions: vec![perry_protocol::ExtensionInfo {
                    path: "/ext/index.ts".to_owned(),
                    source: "/ext".to_owned(),
                    scope: "user".to_owned(),
                    bundled: false,
                    flags: vec![perry_protocol::ExtensionFlag {
                        name: "plan".to_owned(),
                        kind: perry_protocol::FlagKind::Boolean,
                        default: None,
                        description: Some("Start in plan mode".to_owned()),
                    }],
                    commands: Vec::new(),
                    tools: Vec::new(),
                    settings: None,
                }],
                packages: vec![perry_protocol::PackageInfo {
                    source: "/ext".to_owned(),
                    scope: "user".to_owned(),
                    installed: true,
                    version: Some("0.1.0".to_owned()),
                }],
                errors: Vec::new(),
                warnings: Vec::new(),
            }))
    }

    async fn read_export(
        &self,
        workspace: WorkspaceId,
        session: SessionId,
    ) -> Result<String, RunnerError> {
        self.record(Call::ReadExport { workspace, session })?;
        if let Some(err) = self.lock().fail_export.take() {
            return Err(err);
        }
        self.lock()
            .export_reply
            .clone()
            .ok_or_else(|| RunnerError::Rejected {
                code: "not_found".to_owned(),
                message: "the session has no export".to_owned(),
            })
    }

    async fn read_thread_file(
        &self,
        workspace: WorkspaceId,
        file: String,
        status: String,
        before: Option<usize>,
        limit: Option<usize>,
        max_chars_per_item: Option<usize>,
    ) -> Result<Value, RunnerError> {
        self.record(Call::ReadThreadFile {
            workspace,
            file,
            status,
            before,
            limit,
            max_chars_per_item,
        })?;
        let script = self
            .lock()
            .thread_files
            .get(&workspace)
            .cloned()
            .unwrap_or_default();
        if let Some(delay) = script.delay {
            tokio::time::sleep(delay).await;
        }
        if let Some(err) = script.error {
            return Err(err);
        }
        script.page.ok_or_else(|| RunnerError::Rejected {
            code: "not_found".to_owned(),
            message: "the session file is missing".to_owned(),
        })
    }

    async fn search_thread_files(
        &self,
        workspace: WorkspaceId,
        query: String,
        files: Vec<perry_protocol::runner::SearchFile>,
        limit: u32,
    ) -> Result<(Vec<perry_protocol::runner::ThreadFileHit>, bool), RunnerError> {
        self.record(Call::SearchThreadFiles {
            workspace,
            query,
            files,
            limit,
        })?;
        let script = self
            .lock()
            .thread_files
            .get(&workspace)
            .cloned()
            .unwrap_or_default();
        if let Some(delay) = script.delay {
            tokio::time::sleep(delay).await;
        }
        if let Some(err) = script.error {
            return Err(err);
        }
        Ok((script.hits, script.incomplete))
    }

    async fn read_workspace_files(
        &self,
        workspace: WorkspaceId,
        root: String,
        path: String,
        query: Option<String>,
        offset: Option<usize>,
        limit: Option<usize>,
    ) -> Result<Value, RunnerError> {
        self.record(Call::ReadWorkspaceFiles {
            workspace,
            root,
            path,
            query,
            offset,
            limit,
        })?;
        let script = self
            .lock()
            .thread_files
            .get(&workspace)
            .cloned()
            .unwrap_or_default();
        if let Some(delay) = script.delay {
            tokio::time::sleep(delay).await;
        }
        if let Some(err) = script.error {
            return Err(err);
        }
        script.files.ok_or_else(|| RunnerError::Rejected {
            code: "not_found".to_owned(),
            message: "no such file or directory".to_owned(),
        })
    }

    async fn fork_session(
        &self,
        workspace: WorkspaceId,
        request: super::runner::ForkSession,
    ) -> Result<super::runner::SessionForked, RunnerError> {
        let session = request.session_id;
        self.record(Call::ForkSession { workspace, request })?;
        if let Some(err) = self.lock().fail_fork.take() {
            return Err(err);
        }
        Ok(super::runner::SessionForked {
            pi_session_id: Some(format!("pi-{session}")),
            pi_session_file: Some(format!("/ws/sessions/{session}.jsonl")),
            text: self
                .lock()
                .fork_text
                .clone()
                .unwrap_or_else(|| "forked text".to_owned()),
        })
    }

    async fn reload_session(
        &self,
        workspace: WorkspaceId,
        session: SessionId,
    ) -> Result<(), RunnerError> {
        self.record(Call::ReloadSession { workspace, session })?;
        match self.lock().fail_reload.take() {
            Some(err) => Err(err),
            None => Ok(()),
        }
    }

    async fn list_provider_models(
        &self,
        workspace: WorkspaceId,
        base_url: String,
        api_key: Option<String>,
    ) -> Result<Vec<String>, RunnerError> {
        self.record(Call::ListProviderModels {
            workspace,
            base_url,
            api_key,
        })?;
        if let Some(err) = self.lock().fail_provider_models.take() {
            return Err(err);
        }
        Ok(self.lock().provider_models_reply.clone())
    }

    async fn pi_schemas(
        &self,
        workspace: WorkspaceId,
    ) -> Result<perry_protocol::runner::PiSchemas, RunnerError> {
        self.record(Call::PiSchemas { workspace })?;
        if let Some(err) = self.lock().fail_pi_schemas.take() {
            return Err(err);
        }
        if let Some(reply) = self.lock().pi_schemas_reply.clone() {
            return Ok(reply);
        }
        Ok(perry_protocol::runner::PiSchemas {
            pi_version: "1.7.0".to_owned(),
            settings: serde_json::json!({
                "type": "object",
                "properties": {
                    "defaultModel": {"type": "string"},
                    "retry": {"type": "object"},
                    "extensions": {"type": "array", "items": {"type": "string"}},
                    "apiKeyHelper": {"type": "string"},
                    "compaction": {"type": "object"},
                    "defaultProjectTrust": {"type": "string"}
                }
            }),
            models: None,
        })
    }

    async fn models(
        &self,
        workspace: WorkspaceId,
        cwd: String,
    ) -> Result<Vec<perry_protocol::ModelInfo>, RunnerError> {
        self.record(Call::Models { workspace, cwd })?;
        if let Some(err) = self.lock().fail_models.take() {
            return Err(err);
        }
        if let Some(models) = self.lock().models_reply.clone() {
            return Ok(models);
        }
        let model = |provider: &str, id: &str, reasoning: bool| perry_protocol::ModelInfo {
            provider: provider.to_owned(),
            id: id.to_owned(),
            name: id.to_owned(),
            reasoning,
            thinking_levels: if reasoning {
                ["off", "low", "high"].map(str::to_owned).to_vec()
            } else {
                vec!["off".to_owned()]
            },
            input: if provider == "fast" {
                vec!["text".to_owned()]
            } else {
                vec!["text".to_owned(), "image".to_owned()]
            },
        };
        Ok(vec![
            model("fast", "f1", false),
            model("deep", "d1", true),
            model("deep", "d2", true),
        ])
    }

    async fn fs(
        &self,
        workspace: WorkspaceId,
        cwd: String,
        op: FsOp,
    ) -> Result<FsResult, RunnerError> {
        self.record(Call::Fs {
            workspace,
            cwd,
            op: op.clone(),
        })?;
        if let Some(err) = self.lock().fail_fs.take() {
            return Err(err);
        }
        if let Some(reply) = self.lock().fs_reply.clone() {
            return Ok(reply);
        }
        Ok(match op {
            FsOp::List { .. } => FsResult::List {
                items: Vec::new(),
                truncated: false,
            },
            FsOp::Read { path } => FsResult::Read {
                content: perry_protocol::rest::FileContent {
                    path,
                    size: 0,
                    binary: false,
                    too_large: false,
                    text: Some(String::new()),
                },
            },
            FsOp::Changes => FsResult::Changes { items: Vec::new() },
            FsOp::Diff { path } => FsResult::Diff {
                diff: perry_protocol::rest::FileDiff {
                    path,
                    diff: String::new(),
                    truncated: false,
                },
            },
        })
    }

    async fn write_layers(
        &self,
        workspace: WorkspaceId,
        files: Vec<LayerFile>,
    ) -> Result<(), RunnerError> {
        self.record(Call::WriteLayers { workspace, files })
    }

    async fn sync_config(
        &self,
        workspace: WorkspaceId,
        layers: Vec<LayerFile>,
        secrets: RunnerSecrets,
        env: Option<std::collections::BTreeMap<String, String>>,
    ) -> Result<(), RunnerError> {
        self.record(Call::SyncConfig {
            workspace,
            layers,
            secrets,
            env,
        })?;
        let delay = self.lock().sync_delay;
        if !delay.is_zero() {
            tokio::time::sleep(delay).await;
        }
        match self.lock().fail_sync.take() {
            Some(err) => Err(err),
            None => Ok(()),
        }
    }

    async fn set_ssh_keys(
        &self,
        workspace: WorkspaceId,
        keys: Vec<perry_protocol::runner::RunnerSshKey>,
    ) -> Result<(), RunnerError> {
        self.record(Call::SetSshKeys { workspace, keys })
    }

    async fn set_session_ssh_keys(
        &self,
        workspace: WorkspaceId,
        session: SessionId,
        keys: Vec<perry_protocol::runner::RunnerSshKey>,
    ) -> Result<(), RunnerError> {
        self.record(Call::SetSessionSshKeys {
            workspace,
            session,
            keys,
        })
    }

    async fn sync_dotfiles(
        &self,
        workspace: WorkspaceId,
        files: Vec<perry_protocol::dotfiles::DotfileEntry>,
    ) -> Result<(), RunnerError> {
        self.record(Call::SyncDotfiles { workspace, files })
    }

    fn exec_send(
        &self,
        workspace: WorkspaceId,
        msg: perry_protocol::runner::ServerToRunner,
    ) -> bool {
        self.lock().exec_messages.push((workspace, msg));
        true
    }

    async fn executor_sync(
        &self,
        workspace: WorkspaceId,
        session: SessionId,
        executor: perry_protocol::ExecutorId,
        _timeout: std::time::Duration,
    ) -> Result<(), RunnerError> {
        self.record(Call::ExecutorSync {
            workspace,
            session,
            executor,
        })?;
        let delay = self.lock().executor_sync_delay;
        if !delay.is_zero() {
            tokio::time::sleep(delay).await;
        }
        self.lock().sync_results.pop_front().unwrap_or(Ok(()))
    }

    async fn terminal_open(
        &self,
        workspace: WorkspaceId,
        request: TerminalOpen,
    ) -> Result<(), RunnerError> {
        self.record(Call::TerminalOpen { workspace, request })?;
        match self.lock().fail_terminal_open.take() {
            Some(err) => Err(err),
            None => Ok(()),
        }
    }

    async fn terminal_list(
        &self,
        workspace: WorkspaceId,
    ) -> Result<Vec<perry_protocol::Terminal>, RunnerError> {
        self.record(Call::TerminalList { workspace })?;
        let mut inner = self.lock();
        if let Some(err) = inner.fail_terminal_list.take() {
            return Err(err);
        }
        Ok(inner.terminal_list.clone())
    }

    async fn terminal_input(
        &self,
        workspace: WorkspaceId,
        terminal: TerminalId,
        data: Vec<u8>,
    ) -> Result<(), RunnerError> {
        self.record(Call::TerminalInput {
            workspace,
            terminal,
            data,
        })
    }

    async fn terminal_resize(
        &self,
        workspace: WorkspaceId,
        terminal: TerminalId,
        cols: u16,
        rows: u16,
    ) -> Result<(), RunnerError> {
        self.record(Call::TerminalResize {
            workspace,
            terminal,
            cols,
            rows,
        })
    }

    async fn terminal_close(
        &self,
        workspace: WorkspaceId,
        terminal: TerminalId,
    ) -> Result<(), RunnerError> {
        self.record(Call::TerminalClose {
            workspace,
            terminal,
        })
    }

    async fn terminal_subscribe(
        &self,
        workspace: WorkspaceId,
        terminal: TerminalId,
    ) -> Result<TerminalReplay, RunnerError> {
        self.record(Call::TerminalSubscribe {
            workspace,
            terminal,
        })?;
        let delay = self.lock().terminal_subscribe_delay;
        if !delay.is_zero() {
            tokio::time::sleep(delay).await;
        }
        let mut inner = self.lock();
        if let Some(err) = inner.fail_terminal_subscribe.take() {
            return Err(err);
        }
        Ok(inner.terminal_replay.clone().unwrap_or(TerminalReplay {
            offset: 0,
            data: Vec::new(),
            start_size: None,
            resizes: Vec::new(),
        }))
    }

    async fn terminal_unsubscribe(
        &self,
        workspace: WorkspaceId,
        terminal: TerminalId,
    ) -> Result<(), RunnerError> {
        self.record(Call::TerminalUnsubscribe {
            workspace,
            terminal,
        })
    }

    fn events(&self) -> broadcast::Receiver<RunnerEvent> {
        self.events.subscribe()
    }
}
