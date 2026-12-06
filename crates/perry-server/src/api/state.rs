//! Shared state of the API, access checks and the runner event pump.

use std::ops::Deref;
use std::sync::{Arc, Weak};

use async_trait::async_trait;
use perry_protocol::client_ws::ServerMsg;
use perry_protocol::{SessionId, Topic, WorkspaceId};
use serde::Deserialize;
use tokio::sync::broadcast;
use tokio::sync::broadcast::error::RecvError;

use super::error::{ApiErr, ApiResult};
use super::hub::{Hub, HubLimits};
use super::mapping;
use super::runner::{RunnerClient, RunnerEvent};
use crate::db::{self, Action, Db, DbError, SessionStatus, UpdateSession};
use crate::identity::AuthenticatedUser;

/// Settings of the API (the `[api]` section of the config file).
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ApiConfig {
    /// Most queued messages for one WebSocket client. A slower client is disconnected.
    pub ws_queue: usize,
    /// Most live messages that wait for one resync.
    pub ws_resync_buffer: usize,
    /// The workspace root inside the runner (design section 8.2). It must match the
    /// `PERRY_WS_ROOT` of the runner. Project and worktree paths start with it.
    pub ws_root: String,
    /// The largest file of an upload, in bytes (WI-071). The default is 25 MiB.
    pub max_attachment_bytes: u64,
    /// The largest session import bundle, in bytes (WI-129). The default is 256 MiB. It must
    /// not be 0. The environment variable `PERRY_API_MAX_IMPORT_BYTES` replaces it. A
    /// session file can be as large as the bundle (WI-135).
    pub max_import_bytes: u64,
    /// The public URL of the server. The enrollment commands of executors use it. The app
    /// sets it from `base_url`.
    pub public_url: String,
    /// A URL where executors download the CA certificate of the server. The environment
    /// variable `PERRY_EXECUTOR_CA_URL` replaces it when it is not empty.
    pub executor_ca_url: Option<String>,
    /// The path of the CA file on the server host. The enrollment answer tells the
    /// administrator to copy it. Used only when no CA URL is set. The environment variable
    /// `PERRY_EXECUTOR_CA_FILE` replaces it when it is not empty.
    pub executor_ca_file: Option<String>,
    /// How long an unlocked SSH key stays in an agent, in seconds (WI-164, design-v11
    /// section 3.3). The default is 3600 (1 hour). The environment variable
    /// `PERRY_API_SSH_UNLOCK_TTL_SECS` replaces it. 0 means the default.
    pub ssh_unlock_ttl_secs: u64,
}

impl Default for ApiConfig {
    fn default() -> Self {
        let limits = HubLimits::default();
        Self {
            ws_queue: limits.queue,
            ws_resync_buffer: limits.resync_buffer,
            ws_root: "/ws".to_owned(),
            max_attachment_bytes: 25 * 1024 * 1024,
            max_import_bytes: perry_protocol::import::DEFAULT_MAX_BUNDLE_BYTES,
            public_url: String::new(),
            executor_ca_url: None,
            executor_ca_file: None,
            ssh_unlock_ttl_secs: crate::ssh_keys::DEFAULT_UNLOCK_TTL_SECS,
        }
    }
}

/// Hooks that the workspace handlers call after a change. The default does nothing.
///
/// The server wires the workspace container lifecycle (WI-013, `WorkspaceRuntime`) here:
/// start the runner on `created` and `restored`, stop it on `archived`, remove it on `deleted`.
/// `deleted` runs before the database rows are deleted. If it fails, the delete fails and
/// the rows stay. The other hooks run after the change. A failure is logged and the request
/// still succeeds.
#[async_trait]
pub trait WorkspaceHooks: Send + Sync + 'static {
    async fn created(&self, _workspace: &db::Workspace) -> Result<(), String> {
        Ok(())
    }
    async fn archived(&self, _workspace: &db::Workspace) -> Result<(), String> {
        Ok(())
    }
    async fn restored(&self, _workspace: &db::Workspace) -> Result<(), String> {
        Ok(())
    }
    async fn deleted(&self, _workspace: &db::Workspace) -> Result<(), String> {
        Ok(())
    }
    /// Replace the runner container with a new one from the current image (admin operation).
    /// The data stays. Live sessions of the workspace end.
    async fn recreate(&self, _workspace: &db::Workspace) -> Result<(), String> {
        Ok(())
    }
    /// The `deleted` hook worked, but the row delete failed. The workspace stays.
    async fn delete_failed(&self, _workspace: &db::Workspace) {}
    /// Make sure that a workspace image is on the host before a `PATCH` saves it (WI-169).
    /// With `pull`, a missing image is pulled. An error has the Docker error text, and the
    /// handler then changes nothing.
    async fn check_image(&self, _image: &str, _pull: bool) -> Result<(), String> {
        Ok(())
    }
}

/// The hooks that do nothing.
#[derive(Debug, Default)]
pub struct NoopHooks;

#[async_trait]
impl WorkspaceHooks for NoopHooks {}

/// The inside of [`AppState`].
pub struct StateInner {
    pub db: Db,
    /// The self-update manager. The app sets it after it builds the state (WI-114).
    pub updates: std::sync::OnceLock<Arc<crate::update::UpdateManager>>,
    pub runner: Arc<dyn RunnerClient>,
    pub hooks: Arc<dyn WorkspaceHooks>,
    pub hub: Hub,
    /// The open terminals (design-v2 section 8.3).
    pub terminals: super::terminals::Registry,
    /// The pi settings schemas of the runner images (WI-057).
    pub pi_schemas: super::pi_settings::SchemaCache,
    /// The workspace root inside the runner, without a trailing `/`.
    pub ws_root: String,
    /// The largest upload in bytes.
    pub max_attachment_bytes: u64,
    /// The largest session import bundle in bytes.
    pub max_import_bytes: u64,
    /// The live executor connections and the exec relay (WI-088).
    pub executors: Arc<super::executor_hub::ExecutorHub>,
    /// The public URL of the server, for the enrollment commands.
    pub public_url: String,
    /// How an executor gets the private CA of the server, for the enrollment commands.
    pub executor_ca: super::executors::ExecutorCa,
    /// One lock for each parent session. `create_delegate` and the archive take it.
    parent_locks: std::sync::Mutex<std::collections::HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    /// The last stats of each session (design-v4 section 7.1).
    pub(crate) parity: super::pi_parity::ParityState,
    /// The rate limit and the time limit of the reads and searches across workspaces (WI-146).
    pub linked_read: super::linked_read::LinkedReadState,
    /// The open confirmations of agent actions (WI-158).
    pub agent_confirms: super::agent_actions::confirm::Confirmations,
}

/// The state that all handlers share. Cloning is cheap.
#[derive(Clone)]
pub struct AppState(Arc<StateInner>);

impl Deref for AppState {
    type Target = StateInner;
    fn deref(&self) -> &StateInner {
        &self.0
    }
}

impl AppState {
    /// Wrap the shared state of a task that holds it weakly.
    pub(super) fn from_inner(inner: Arc<StateInner>) -> Self {
        Self(inner)
    }

    /// Make the state and start the task that reads the live runner events.
    /// Call it inside a tokio runtime.
    pub fn new(db: Db, runner: Arc<dyn RunnerClient>, config: &ApiConfig) -> Self {
        Self::with_hooks(db, runner, Arc::new(NoopHooks), config)
    }

    /// Like [`AppState::new`], with workspace hooks.
    pub fn with_hooks(
        db: Db,
        runner: Arc<dyn RunnerClient>,
        hooks: Arc<dyn WorkspaceHooks>,
        config: &ApiConfig,
    ) -> Self {
        let events = runner.events();
        crate::ssh_keys::set_unlock_ttl(config.ssh_unlock_ttl_secs);
        let executors = super::executor_hub::ExecutorHub::new(runner.clone());
        let inner = Arc::new(StateInner {
            db,
            updates: std::sync::OnceLock::new(),
            runner,
            hooks,
            pi_schemas: Default::default(),
            ws_root: config.ws_root.trim_end_matches('/').to_owned(),
            max_attachment_bytes: config.max_attachment_bytes,
            max_import_bytes: config.max_import_bytes,
            executors,
            public_url: config.public_url.clone(),
            executor_ca: super::executors::ExecutorCa::from_config(config),
            terminals: Default::default(),
            parent_locks: Default::default(),
            parity: Default::default(),
            linked_read: Default::default(),
            agent_confirms: Default::default(),
            hub: Hub::new(HubLimits {
                queue: config.ws_queue.max(1),
                resync_buffer: config.ws_resync_buffer.max(1),
            }),
        });
        tokio::spawn(pump(Arc::downgrade(&inner), events));
        let (exit_tx, exit_rx) = tokio::sync::mpsc::unbounded_channel();
        inner.terminals.set_exit_sink(exit_tx);
        tokio::spawn(super::panel_tabs::pump_terminal_exits(
            Arc::downgrade(&inner),
            exit_rx,
        ));
        Self(inner)
    }

    /// A weak handle for a task that must not keep the state alive.
    pub fn downgrade(&self) -> std::sync::Weak<StateInner> {
        Arc::downgrade(&self.0)
    }

    /// The state of a weak handle, if the state still exists.
    pub fn upgrade(weak: &std::sync::Weak<StateInner>) -> Option<Self> {
        weak.upgrade().map(Self)
    }

    /// The self-update manager. `None` before the app sets it.
    pub fn updates(&self) -> Option<&Arc<crate::update::UpdateManager>> {
        self.updates.get()
    }

    /// The lock of a parent session. It serializes `create_delegate` and the archive.
    #[doc(hidden)]
    pub fn parent_lock(&self, session_id: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut locks = self.parent_locks.lock().unwrap_or_else(|e| e.into_inner());
        // Drop the locks that nobody holds or waits for.
        locks.retain(|_, lock| Arc::strong_count(lock) > 1);
        locks.entry(session_id.to_owned()).or_default().clone()
    }

    /// A handler for the runner requests. It holds the state weakly, so the runner pool that
    /// keeps the handler does not keep the state alive.
    pub fn request_handler(&self) -> Arc<dyn super::runner::RunnerRequestHandler> {
        Arc::new(WeakHandler(Arc::downgrade(&self.0)))
    }

    // ---- access checks ----

    /// Check that `user` can do `action` in a workspace. Returns the workspace row.
    ///
    /// - A missing workspace, or a user who cannot see it, gets 404. The API does not tell a
    ///   stranger that the workspace exists.
    /// - A user who can see it but lacks the role gets 403.
    pub async fn authorize(
        &self,
        user: &AuthenticatedUser,
        workspace_id: &str,
        action: Action,
    ) -> ApiResult<db::Workspace> {
        let workspace = self.db.get_workspace(workspace_id).await?;
        let visible = match &workspace {
            Some(_) => {
                self.db
                    .can(&user.user_id, Action::View, Some(workspace_id))
                    .await?
            }
            None => false,
        };
        let Some(workspace) = workspace.filter(|_| visible) else {
            return Err(ApiErr::not_found("workspace"));
        };
        if action != Action::View
            && !self
                .db
                .can(&user.user_id, action, Some(workspace_id))
                .await?
        {
            return Err(ApiErr::forbidden("your role does not allow this action"));
        }
        Ok(workspace)
    }

    /// Like [`AppState::authorize`], but the workspace must not be archived.
    pub async fn authorize_write(
        &self,
        user: &AuthenticatedUser,
        workspace_id: &str,
        action: Action,
    ) -> ApiResult<db::Workspace> {
        let workspace = self.authorize(user, workspace_id, action).await?;
        if workspace.archived_at.is_some() {
            return Err(ApiErr::conflict("the workspace is archived"));
        }
        Ok(workspace)
    }

    /// Load a project and check the access to its workspace.
    pub async fn project_access(
        &self,
        user: &AuthenticatedUser,
        project_id: &str,
        action: Action,
        write: bool,
    ) -> ApiResult<(db::Project, db::Workspace)> {
        let project = self
            .db
            .get_project(project_id)
            .await?
            .ok_or_else(|| ApiErr::not_found("project"))?;
        let workspace = if write {
            self.authorize_write(user, &project.workspace_id, action)
                .await
        } else {
            self.authorize(user, &project.workspace_id, action).await
        }
        .map_err(|e| {
            if e.code == "not_found" {
                ApiErr::not_found("project")
            } else {
                e
            }
        })?;
        Ok((project, workspace))
    }

    /// Load a session and check the access to its workspace and its visibility. A private
    /// session of another user is "not found", also for an instance admin (design v10 section
    /// 2.2). Every route of a session goes through this function.
    pub async fn session_access(
        &self,
        user: &AuthenticatedUser,
        session_id: &str,
        action: Action,
        write: bool,
    ) -> ApiResult<(db::Session, db::Workspace)> {
        self.session_access_inner(user, session_id, action, write, false)
            .await
    }

    /// Like [`AppState::session_access`], but an instance admin also gets a private session of
    /// another user. Only the forced delete uses it, and it checks the rest itself. Other
    /// users get 404 as before.
    pub(super) async fn session_access_any(
        &self,
        user: &AuthenticatedUser,
        session_id: &str,
        action: Action,
        write: bool,
    ) -> ApiResult<(db::Session, db::Workspace)> {
        self.session_access_inner(user, session_id, action, write, user.is_admin)
            .await
    }

    async fn session_access_inner(
        &self,
        user: &AuthenticatedUser,
        session_id: &str,
        action: Action,
        write: bool,
        skip_visibility: bool,
    ) -> ApiResult<(db::Session, db::Workspace)> {
        let session = self
            .db
            .get_session(session_id)
            .await?
            .ok_or_else(|| ApiErr::not_found("session"))?;
        // The visibility rule comes before the right in the workspace. A user who lacks the
        // right gets 404 for a private session, as for a session that does not exist, and not
        // 403, which would show that the session exists.
        if !skip_visibility && !session.visible_to(&user.user_id) {
            return Err(ApiErr::not_found("session"));
        }
        let workspace = if write {
            self.authorize_write(user, &session.workspace_id, action)
                .await
        } else {
            self.authorize(user, &session.workspace_id, action).await
        }
        .map_err(|e| {
            if e.code == "not_found" {
                ApiErr::not_found("session")
            } else {
                e
            }
        })?;
        Ok((session, workspace))
    }

    /// Load a schedule and check the access to its workspace.
    pub async fn schedule_access(
        &self,
        user: &AuthenticatedUser,
        schedule_id: &str,
        action: Action,
        write: bool,
    ) -> ApiResult<(db::Schedule, db::Workspace)> {
        let schedule = self
            .db
            .get_schedule(schedule_id)
            .await?
            .ok_or_else(|| ApiErr::not_found("schedule"))?;
        // A private schedule is visible only to its owner (design v10 section 2.2). The rule
        // comes before the right in the workspace, so the answer is 404 for every other user.
        if schedule.private && schedule.created_by != user.user_id {
            return Err(ApiErr::not_found("schedule"));
        }
        let workspace = if write {
            self.authorize_write(user, &schedule.workspace_id, action)
                .await
        } else {
            self.authorize(user, &schedule.workspace_id, action).await
        }
        .map_err(|e| {
            if e.code == "not_found" {
                ApiErr::not_found("schedule")
            } else {
                e
            }
        })?;
        Ok((schedule, workspace))
    }

    // ---- publishing ----

    /// The protocol view of a session row.
    pub async fn session_view(&self, row: &db::Session) -> ApiResult<perry_protocol::Session> {
        let worktree = match &row.worktree_id {
            Some(id) => self.db.get_worktree(id).await?,
            None => None,
        };
        let mut view = mapping::session(row, worktree.as_ref())?;
        view.links = super::links::links_view(self, row).await?;
        Ok(view)
    }

    /// Send `session_updated` to the subscribers of the session and of its workspace.
    pub async fn publish_session_updated(&self, row: &db::Session) {
        let view = match self.session_view(row).await {
            Ok(view) => view,
            Err(err) => {
                tracing::error!(session = %row.id, code = err.code, "cannot map session");
                return;
            }
        };
        let topics = [Topic::Session(view.id), Topic::Workspace(view.workspace_id)];
        let workspace = view.workspace_id;
        self.publish_for_session(
            row,
            workspace,
            &topics,
            &ServerMsg::SessionUpdated { session: view },
        );
    }

    /// Send a message about a session. A shared session goes to all subscribers of `topics`. A
    /// private session goes only to the connections of its owner, so the workspace topic never
    /// shows it to another user (design v10 section 2.2).
    pub fn publish_for_session(
        &self,
        row: &db::Session,
        workspace: WorkspaceId,
        topics: &[Topic],
        msg: &ServerMsg,
    ) {
        if row.private {
            self.hub
                .publish_to_user(&row.created_by, workspace, topics, msg);
        } else {
            self.hub.publish(workspace, topics, msg);
        }
    }

    /// Send `session_updated` for the parent of a child session. The count of the children of
    /// the parent (`child_count`) and its `rev` change with each create, archive, restore and
    /// delete of a child. The row is read again, because the database triggers made the change.
    pub async fn publish_parent_updated(&self, child: &db::Session) {
        let Some(parent_id) = &child.parent_session_id else {
            return;
        };
        match self.db.get_session(parent_id).await {
            Ok(Some(parent)) => self.publish_session_updated(&parent).await,
            Ok(None) => {}
            Err(err) => tracing::error!(%err, session = %parent_id, "cannot read a parent session"),
        }
    }

    /// Send `workspace_updated`. Each subscriber gets its own `my_role`.
    pub async fn publish_workspace_updated(&self, row: &db::Workspace) {
        let Ok(workspace_id) = mapping::id::<WorkspaceId>(&row.id) else {
            return;
        };
        let recipients = self
            .hub
            .recipients(workspace_id, &[Topic::Workspace(workspace_id)]);
        for (conn, user_id) in recipients {
            let role = match self.db.member_role(&user_id, &row.id).await {
                Ok(role) => role,
                Err(err) => {
                    tracing::error!(%err, "cannot read member role");
                    continue;
                }
            };
            if let Ok(mut view) = mapping::workspace(row, role) {
                view.runner_image_outdated = self.runner.runner_image_outdated(view.id);
                view.data_place = self.runner.data_place(view.id);
                self.hub
                    .send_to(conn, ServerMsg::WorkspaceUpdated { workspace: view });
            }
        }
    }

    // ---- runner events ----

    async fn handle_runner_event(&self, event: RunnerEvent) {
        match event {
            RunnerEvent::SessionEvent {
                workspace_id,
                session_id,
                epoch,
                seq,
                event,
            } => {
                let run_ended = event.get("type").and_then(|v| v.as_str()) == Some("agent_end");
                let usage = super::pi_parity::usage_of_event(&event);
                self.parity.observe(session_id, &event);
                // A thread links message of the session means the links are delivered (WI-072).
                let delivered = super::links::delivered_links_id(&event);
                self.hub.publish(
                    workspace_id,
                    &[Topic::Session(session_id)],
                    &ServerMsg::SessionEvent {
                        session_id,
                        epoch,
                        seq,
                        event,
                    },
                );
                if let Some(delivery_id) = delivered
                    && self
                        .runner_session(workspace_id, session_id)
                        .await
                        .is_some()
                {
                    super::links::mark_delivered(self, &session_id.to_string(), &delivery_id).await;
                }
                if let Some((cost, tokens_in, tokens_out)) = usage
                    && self
                        .runner_session(workspace_id, session_id)
                        .await
                        .is_some()
                {
                    // The totals are absolute, so a replay changes nothing.
                    match self
                        .db
                        .set_session_usage(&session_id.to_string(), cost, tokens_in, tokens_out)
                        .await
                    {
                        Ok(Some(row)) => self.publish_session_updated(&row).await,
                        Ok(None) | Err(DbError::NotFound) => {}
                        Err(err) => tracing::error!(%err, "cannot record the usage"),
                    }
                }
                if run_ended
                    && self
                        .runner_session(workspace_id, session_id)
                        .await
                        .is_some()
                {
                    // The end of a run is meaningful activity (design v2 section 4.4). The
                    // check above keeps a runner from changing a session of another workspace.
                    match self.db.record_run_end(&session_id.to_string()).await {
                        Ok(row) => self.publish_session_updated(&row).await,
                        Err(DbError::NotFound) => {}
                        Err(err) => tracing::error!(%err, "cannot record the end of a run"),
                    }
                }
            }
            RunnerEvent::Gap {
                workspace_id,
                session_id,
            } => self.hub.publish_gap(workspace_id, session_id),
            RunnerEvent::TerminalOutput {
                workspace_id,
                terminal_id,
                offset,
                data,
            } => {
                let idle =
                    self.terminals
                        .output(&self.hub, workspace_id, terminal_id, offset, &data);
                self.release_terminals(idle);
            }
            RunnerEvent::TerminalResized {
                workspace_id,
                terminal_id,
                offset,
                cols,
                rows,
            } => self.terminals.resized(
                &self.hub,
                workspace_id,
                terminal_id,
                offset,
                perry_protocol::terminal::TerminalSize { cols, rows },
            ),
            RunnerEvent::TerminalExited {
                workspace_id,
                terminal_id,
                code,
                reason,
            } => self
                .terminals
                .exited_in(&self.hub, workspace_id, terminal_id, code, reason),
            RunnerEvent::RunnerStopped { workspace_id } => {
                self.terminals
                    .runner_connected(&self.hub, workspace_id, true)
            }
            RunnerEvent::RunnerConnected {
                workspace_id,
                restarted,
            } => {
                self.terminals
                    .runner_connected(&self.hub, workspace_id, restarted);
                // A server restart forgot the registry. Ask the runner for its terminals.
                let st = self.clone();
                tokio::spawn(async move { st.recover_terminals(workspace_id).await });
                // The runner is ready. Continue the turns that a restart stopped, also those
                // that an earlier server process recorded.
                let st = self.clone();
                tokio::spawn(async move {
                    super::sessions::continue_workspace(&st, &workspace_id.to_string()).await;
                });
            }
            RunnerEvent::UiRequest {
                workspace_id,
                session_id,
                request,
            } => {
                let Some(request_id) = request.get("id").and_then(|v| v.as_str()) else {
                    tracing::warn!(%session_id, "ui_request without a string id");
                    return;
                };
                let Some(session) = self.runner_session(workspace_id, session_id).await else {
                    return;
                };
                if !self
                    .hub
                    .add_pending_ui(workspace_id, session_id, request_id, request.clone())
                {
                    return;
                }
                self.hub.publish(
                    workspace_id,
                    &[Topic::Session(session_id)],
                    &ServerMsg::UiRequest {
                        session_id,
                        request,
                    },
                );
                // The start of a UI request is meaningful activity. A request that the hub
                // already knows returned above, so a replay does not count twice.
                if let Err(err) = self.db.record_ui_request(&session.id).await {
                    tracing::error!(%err, "cannot record a UI request");
                }
                self.set_status(&session, SessionStatus::WaitingUi).await;
            }
            RunnerEvent::SessionState {
                workspace_id,
                session_id,
                status,
                process_alive,
                ..
            } => {
                let Some(session) = self.runner_session(workspace_id, session_id).await else {
                    return;
                };
                let mut status = mapping::status_to_db(status);
                // A confirmation of an agent action (WI-158) is a request that the runner does
                // not know. While one is open, the session waits for the user, also when the
                // runner says that it runs.
                if status == SessionStatus::Running && self.agent_confirms.has_session(session_id) {
                    status = SessionStatus::WaitingUi;
                }
                // A busy session whose process ended: record the loss and set `stopped` in
                // one step. The session is then a candidate for the continue.
                let lost = !process_alive
                    && matches!(status, SessionStatus::Stopped | SessionStatus::Error)
                    && matches!(
                        session.status,
                        SessionStatus::Running | SessionStatus::WaitingUi
                    );
                if lost {
                    match self
                        .db
                        .record_interruption(&session.id, "process_exit")
                        .await
                    {
                        Ok(Some(row)) => {
                            self.drop_pending_ui(workspace_id, session_id);
                            self.agent_confirms.cancel_session(session_id);
                            self.publish_session_updated(&row).await;
                            self.spawn_continue(&row);
                            return;
                        }
                        Ok(None) => {}
                        Err(err) => tracing::error!(%err, "cannot record an interruption"),
                    }
                }
                if status != SessionStatus::WaitingUi {
                    self.drop_pending_ui(workspace_id, session_id);
                }
                // The turn ended (idle, stopped, error): no user can confirm an action of it
                // any more.
                if !matches!(status, SessionStatus::Running | SessionStatus::WaitingUi) {
                    self.agent_confirms.cancel_session(session_id);
                }
                self.set_status(&session, status).await;
                // The pool wrote a loss to the row before it sent this event (a new runner
                // epoch, `unknown_session`). Continue the turn.
                //
                // The server stops the container itself (`recreate`, `new_image`): the new
                // runner is not ready yet. The `RunnerConnected` event continues the turn.
                if status == SessionStatus::Stopped
                    && let Ok(Some(row)) = self.db.get_session(&session.id).await
                    && !matches!(
                        row.interrupt_reason.as_deref(),
                        Some("recreate" | "new_image")
                    )
                {
                    self.spawn_continue(&row);
                }
            }
        }
    }

    /// Tell the clients that the questions of a session got no answer.
    fn drop_pending_ui(&self, workspace_id: WorkspaceId, session_id: SessionId) {
        for request_id in self.hub.take_session_pending_ui(session_id) {
            self.hub.publish(
                workspace_id,
                &[Topic::Session(session_id)],
                &ServerMsg::UiResolved {
                    session_id,
                    request_id,
                },
            );
        }
    }

    /// Start the automatic continue of a session in the background. It does nothing when the
    /// row does not wait for a continue.
    fn spawn_continue(&self, row: &db::Session) {
        if row.continue_state.as_deref() != Some("pending") {
            return;
        }
        let st = self.clone();
        let id = row.id.clone();
        tokio::spawn(async move {
            if let Err(err) = super::sessions::continue_session(&st, &id, false).await {
                tracing::warn!(session = %id, %err.message, "the automatic continue failed");
            }
        });
    }

    /// Load the session of a runner message. The session must belong to the workspace of the runner.
    async fn runner_session(
        &self,
        workspace_id: WorkspaceId,
        session_id: SessionId,
    ) -> Option<db::Session> {
        match self.db.get_session(&session_id.to_string()).await {
            Ok(Some(row)) if row.workspace_id == workspace_id.to_string() => Some(row),
            Ok(_) => {
                tracing::warn!(%workspace_id, %session_id, "runner message for an unknown session");
                None
            }
            Err(err) => {
                tracing::error!(%err, "cannot load session");
                None
            }
        }
    }

    /// Save a new status and tell the clients.
    pub async fn set_status(&self, session: &db::Session, status: SessionStatus) {
        let update = UpdateSession {
            status: Some(status),
            last_activity_at: Some(db::now()),
            // A continue is on its way: the record stays until pi accepts the prompt. After a
            // continue that failed, the record stays while the new process is idle, so the
            // user can press "Continue". Work (`running`) ends it.
            keep_interruption: match session.continue_state.as_deref() {
                Some("sent") => true,
                Some("manual") => status == SessionStatus::Idle,
                _ => false,
            },
            ..Default::default()
        };
        match self.db.update_session(&session.id, update).await {
            Ok(row) => self.publish_session_updated(&row).await,
            Err(DbError::NotFound) => {}
            Err(err) => tracing::error!(%err, "cannot update session status"),
        }
    }
}

struct WeakHandler(Weak<StateInner>);

#[async_trait]
impl super::runner::RunnerRequestHandler for WeakHandler {
    async fn handle(
        &self,
        workspace: WorkspaceId,
        body: perry_protocol::runner::RunnerRequest,
    ) -> perry_protocol::runner::RunnerResponse {
        match self.0.upgrade() {
            Some(inner) => AppState(inner).handle(workspace, body).await,
            None => perry_protocol::runner::RunnerResponse::Error {
                code: "unavailable".to_owned(),
                message: "the server stops".to_owned(),
            },
        }
    }

    fn request_begin(&self, workspace: WorkspaceId, body: &perry_protocol::runner::RunnerRequest) {
        if let perry_protocol::runner::RunnerRequest::ExecStart { exec_id, .. } = body
            && let Some(inner) = self.0.upgrade()
        {
            inner.executors.begin(workspace, exec_id);
        }
    }

    fn exec_responded(&self, workspace: WorkspaceId, exec_id: &str) {
        if let Some(inner) = self.0.upgrade() {
            inner.executors.responded(workspace, exec_id);
        }
    }

    fn exec_chunk(&self, workspace: WorkspaceId, exec_id: String, index: u32, data: String) {
        if let Some(inner) = self.0.upgrade() {
            inner
                .executors
                .runner_chunk(workspace, exec_id, index, data);
        }
    }

    fn exec_cancel(&self, workspace: WorkspaceId, exec_id: String) {
        if let Some(inner) = self.0.upgrade() {
            inner.executors.runner_cancel(workspace, exec_id);
        }
    }

    fn runner_disconnected(&self, workspace: WorkspaceId) {
        if let Some(inner) = self.0.upgrade() {
            // The calls that wait for a user have no runner to answer. End them: an action
            // that nobody waits for does not run.
            inner.agent_confirms.cancel_workspace(workspace);
            inner.executors.runner_disconnected(workspace);
        }
    }
}

/// Read the live runner events until the state is gone.
async fn pump(state: Weak<StateInner>, mut events: broadcast::Receiver<RunnerEvent>) {
    loop {
        match events.recv().await {
            Ok(event) => {
                let Some(inner) = state.upgrade() else { break };
                AppState(inner).handle_runner_event(event).await;
            }
            Err(RecvError::Lagged(missed)) => {
                // The server lost runner events and does not know for which sessions. Tell
                // all subscribers of sessions. They resync.
                tracing::warn!(missed, "runner event pump lagged");
                if let Some(inner) = state.upgrade() {
                    inner.hub.publish_gap_all();
                    inner.terminals.gap_all(&inner.hub);
                }
            }
            Err(RecvError::Closed) => break,
        }
    }
}
