//! The state store. The UI reads state from it, sends commands to it and listens for changes.
//!
//! The store does not call UI code, and it never holds a lock across an `await`. A UI
//! subscribes with [`ClientStore::subscribe`] and gets [`Change`] values on a channel. The
//! channel works on tokio and in the browser. After a change, the UI reads the new state with the
//! getter methods.

use crate::actor::{self, ActorCmd};
use crate::cache::{Cache, ServerConfig};
use crate::credentials::CredentialStore;
use crate::error::{Error, Result};
use crate::http::Api;
use crate::ids::{ServerId, SessionKey};
use crate::session::{SessionView, SyncStatus};
use crate::settings::{ConfigTarget, ConfigWrite, SyncState, Synced};
use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use perry_protocol::env_settings::{GlobalEnv, PutGlobalEnv, PutWorkspaceEnv, WorkspaceEnv};
use perry_protocol::rest::{
    AddMemberRequest, ChangesResponse, CreateChatRequest, CreateProjectRequest,
    CreateScheduleRequest, CreateSessionRequest, CreateSessionResponse, CreateSideChatRequest,
    CreateWorkspaceRequest, FileContent, FileDiff, FilesResponse, ImageInput, ModelsResponse,
    PromptRequest, PutSessionMarks, SetModelRequest, UiResponse, UiResponseRequest,
    UpdateMemberRequest, UpdateProjectRequest, UpdateScheduleRequest, UpdateSessionRequest,
    UpdateWorkspaceRequest,
};
use perry_protocol::workspace_links::{CreateWorkspaceLinkRequest, WorkspaceLink};
use perry_protocol::{
    ConfigFile, Member, Project, ProjectId, PromptBehavior, Role, Schedule, ScheduleId,
    ScheduleRun, SecretInfo, Session, SessionId, SessionMarks, SessionStatus, SessionTrigger, User,
    UserId, Workspace, WorkspaceId,
};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Delays between reconnect attempts. The delay doubles for each failed attempt up to `max`.
/// The actor takes a random part off each delay (jitter).
#[derive(Debug, Clone, Copy)]
pub struct Backoff {
    pub base: Duration,
    pub max: Duration,
}

impl Default for Backoff {
    fn default() -> Self {
        Self {
            base: Duration::from_millis(500),
            max: Duration::from_secs(30),
        }
    }
}

impl Backoff {
    /// The delay for the attempt number `attempt` (0 is the first retry). `jitter` is in
    /// `0.0..1.0`. The result is between half of and the full delay.
    pub fn delay(&self, attempt: u32, jitter: f64) -> Duration {
        let factor = 1u32.checked_shl(attempt.min(20)).unwrap_or(u32::MAX);
        let full = self.base.saturating_mul(factor).min(self.max);
        full.mul_f64(0.5 + 0.5 * jitter.clamp(0.0, 1.0))
    }
}

/// Settings of the store.
#[derive(Debug, Clone)]
pub struct Options {
    pub backoff: Backoff,
    /// The connection sends a `ping` when it was idle for this long. Two pings without any
    /// answer end the connection.
    pub ping_interval: Duration,
    /// The HTTP client to use. The default is `reqwest::Client::new()`.
    pub http: Option<reqwest::Client>,
    /// The web client that a server serves sets this to the base URL of that server. The
    /// browser sends its session cookie, so the server needs no token. Every other server needs
    /// a token.
    pub cookie_origin: Option<String>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            backoff: Backoff::default(),
            ping_interval: Duration::from_secs(20),
            http: None,
            cookie_origin: None,
        }
    }
}

/// State of the connection to one server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectionStatus {
    Connecting,
    Connected,
    /// The connection failed. The actor waits and tries again. `attempt` counts from 0.
    Disconnected {
        attempt: u32,
        error: String,
    },
    /// The server needs a sign-in. The actor waits for [`ClientStore::set_token`] or
    /// [`ClientStore::reconnect`].
    AuthRequired,
}

/// What changed. Read the new state with the getters of [`ClientStore`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    /// A server was added or removed.
    Servers,
    Connection(ServerId),
    Workspaces(ServerId),
    Projects(ServerId),
    Sessions(ServerId),
    /// The session marks (settle and seen) of the user changed.
    SessionMarks(ServerId),
    /// The shared panel tabs of a session changed (WI-097).
    PanelTabs(SessionKey),
    /// The runs of a schedule changed (a `schedule_run` event or a history answer).
    ScheduleRuns(ServerId, ScheduleId),
    /// The view of an open session changed.
    SessionView(SessionKey),
    /// The pending UI requests of a session changed.
    UiRequests(SessionKey),
    /// Events of a watched terminal are ready. Call `take_terminal_events`.
    Terminal(crate::ids::TerminalKey),
    /// An executor list or an executor status changed (WI-091).
    Executors(ServerId),
    /// The links of a workspace may have changed (WI-144). An open links page loads its list
    /// again.
    WorkspaceLinks(ServerId, WorkspaceId),
    /// The environment settings of a level changed (design v9 section 11). `None` is the
    /// instance level. A page that shows the settings loads them again.
    EnvSettings(ServerId, Option<WorkspaceId>),
}

/// A server with its connection status.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerInfo {
    pub config: ServerConfig,
    pub status: ConnectionStatus,
    /// The number of connections that the actor made to the server. It changes at each new
    /// connection, also when the status was `Connected` before and after.
    pub connections: u64,
}

/// A session in the merged list.
#[derive(Debug, Clone, PartialEq)]
pub struct MergedSession {
    pub server: ServerId,
    pub server_name: String,
    pub session: Session,
}

impl MergedSession {
    pub fn key(&self) -> SessionKey {
        SessionKey::new(self.server, self.session.id)
    }
}

/// Filter of the merged session list.
#[derive(Debug, Clone, Copy, Default)]
pub struct SessionFilter {
    /// Only sessions that are running or wait for a UI answer (the "Active" view).
    pub active_only: bool,
    /// Include archived sessions.
    pub include_archived: bool,
}

pub(crate) struct ServerState {
    pub config: ServerConfig,
    pub status: ConnectionStatus,
    pub connections: u64,
    pub api: Api,
    pub workspaces: Vec<Workspace>,
    pub projects: Vec<Project>,
    pub sessions: Vec<Session>,
    pub session_marks: HashMap<SessionId, SessionMarks>,
    /// The shared panel tabs of the sessions (WI-097).
    pub panel_tabs: HashMap<SessionId, perry_protocol::PanelTabs>,
    /// Counts the accepted session upserts. `touched` has the count of the last upsert of each
    /// session. A list that was asked for at count `n` must not drop a session that was
    /// touched after `n` (an event added it while the list was in transit).
    pub upsert_clock: u64,
    pub touched: HashMap<SessionId, u64>,
    pub views: HashMap<SessionId, SessionView>,
    pub open: BTreeSet<SessionId>,
    pub ui_requests: HashMap<SessionId, Vec<Value>>,
    /// The runs of each schedule that history answers and `schedule_run` events gave.
    pub schedule_runs: HashMap<ScheduleId, Vec<ScheduleRun>>,
    pub cmd: UnboundedSender<ActorCmd>,
    /// The server has private sessions (`private_sessions` of `GET /version`). `false` until
    /// the first probe, and for an old server.
    pub private_sessions: bool,
}

/// The model lists of the workspaces and the invalidation counter.
#[derive(Default)]
struct ModelCache {
    generation: u64,
    lists: HashMap<(ServerId, WorkspaceId), ModelsResponse>,
    /// The newest call ticket of each workspace. An older call does not fill the cache.
    tickets: HashMap<(ServerId, WorkspaceId), u64>,
    next_ticket: u64,
}

pub(crate) struct Inner {
    pub cache: Arc<dyn Cache>,
    pub creds: Arc<dyn CredentialStore>,
    pub opts: Options,
    http: reqwest::Client,
    servers: Mutex<BTreeMap<ServerId, ServerState>>,
    /// Project reloads: the last ticket that was given and the last that was applied.
    project_tickets: Mutex<HashMap<(ServerId, WorkspaceId), (u64, u64)>>,
    /// The model lists of the workspaces, and a counter that grows at each invalidation.
    models: Mutex<ModelCache>,
    /// The pi settings schema and values (see `pi_settings.rs`).
    pub(crate) pi_settings: Mutex<crate::pi_settings::PiSettingsCache>,
    subscribers: Mutex<Vec<UnboundedSender<Change>>>,
    /// The watched terminals (see `terminal.rs`).
    terminals: Mutex<HashMap<crate::ids::TerminalKey, crate::terminal::TerminalState>>,
    /// The executor lists and live status (see `store/executors.rs`).
    pub(crate) executors: Mutex<executors::ExecutorCache>,
    /// The links that the user added for the next prompt of a session (WI-072). Client state.
    pub(crate) pending_links: Mutex<HashMap<SessionKey, Vec<crate::links::PendingLink>>>,
    /// The linked workspaces of a workspace and their sessions (WI-148, `linked.rs`).
    pub(crate) linked: Mutex<HashMap<(ServerId, WorkspaceId), crate::linked::LinkedState>>,
}

fn warn_cache<T>(what: &str, result: Result<T>) {
    if let Err(e) = result {
        tracing::warn!("cache write failed ({what}): {e}");
    }
}

impl Inner {
    pub fn notify(&self, change: Change) {
        let mut subs = self.subscribers.lock().unwrap();
        subs.retain(|tx| tx.unbounded_send(change.clone()).is_ok());
    }

    fn with<R>(&self, server: ServerId, f: impl FnOnce(&mut ServerState) -> R) -> Option<R> {
        self.servers.lock().unwrap().get_mut(&server).map(f)
    }

    pub fn api(&self, server: ServerId) -> Option<Api> {
        self.with(server, |s| s.api.clone())
    }

    pub fn require_api(&self, server: ServerId) -> Result<Api> {
        self.api(server).ok_or(Error::UnknownServer(server))
    }

    pub fn set_status(&self, server: ServerId, status: ConnectionStatus) {
        let changed = self.with(server, |s| {
            let mut changed = s.status != status;
            if status == ConnectionStatus::Connected {
                s.connections += 1;
                changed = true;
            }
            s.status = status;
            changed
        });
        if changed == Some(true) {
            self.notify(Change::Connection(server));
        }
    }

    /// Keep the private session flag of the last version probe.
    pub fn set_private_sessions(&self, server: ServerId, on: bool) {
        let changed = self.with(server, |s| {
            let changed = s.private_sessions != on;
            s.private_sessions = on;
            changed
        });
        if changed == Some(true) {
            self.notify(Change::Connection(server));
        }
    }

    pub fn is_open(&self, server: ServerId, id: SessionId) -> bool {
        self.with(server, |s| s.open.contains(&id)).unwrap_or(false)
    }

    pub fn open_sessions(&self, server: ServerId) -> Vec<SessionId> {
        self.with(server, |s| s.open.iter().copied().collect())
            .unwrap_or_default()
    }

    pub fn session_status(&self, server: ServerId, id: SessionId) -> Option<SessionStatus> {
        self.with(server, |s| {
            s.sessions.iter().find(|x| x.id == id).map(|x| x.status)
        })
        .flatten()
    }

    /// The fork point of a side chat: the id of the last entry that came from its parent.
    pub fn session_fork_entry_id(&self, server: ServerId, id: SessionId) -> Option<String> {
        self.with(server, |s| {
            s.sessions
                .iter()
                .find(|x| x.id == id)
                .and_then(|x| x.fork_entry_id.clone())
        })
        .flatten()
    }

    pub fn set_workspaces(&self, server: ServerId, items: Vec<Workspace>) {
        warn_cache("workspaces", self.cache.replace_workspaces(server, &items));
        self.with(server, |s| {
            s.projects
                .retain(|p| items.iter().any(|w| w.id == p.workspace_id));
            s.sessions
                .retain(|x| items.iter().any(|w| w.id == x.workspace_id));
            let kept: std::collections::HashSet<SessionId> =
                s.sessions.iter().map(|x| x.id).collect();
            s.session_marks.retain(|id, _| kept.contains(id));
            s.workspaces = items;
        });
        self.notify(Change::Workspaces(server));
    }

    /// Returns `true` if the workspace is new.
    pub fn upsert_workspace(&self, server: ServerId, item: Workspace) -> bool {
        warn_cache("workspace", self.cache.upsert_workspace(server, &item));
        let is_new = self
            .with(server, |s| {
                match s.workspaces.iter_mut().find(|w| w.id == item.id) {
                    Some(w) => {
                        *w = item;
                        false
                    }
                    None => {
                        s.workspaces.push(item);
                        true
                    }
                }
            })
            .unwrap_or(false);
        self.notify(Change::Workspaces(server));
        is_new
    }

    /// Tell the clients that the links of a workspace may have changed.
    /// The linked groups that the client loaded for the workspace load again (WI-148).
    pub fn notify_workspace_links(self: &Arc<Self>, server: ServerId, workspace: WorkspaceId) {
        self.notify(Change::WorkspaceLinks(server, workspace));
        self.spawn_refresh_linked(server, workspace);
    }

    /// Take a ticket before a project request starts. A reload result is applied only if no
    /// newer ticket was applied before it. So a slow old answer cannot replace a newer list.
    pub fn project_ticket(&self, server: ServerId, workspace: WorkspaceId) -> u64 {
        let mut map = self.project_tickets.lock().unwrap();
        let entry = map.entry((server, workspace)).or_insert((0, 0));
        entry.0 += 1;
        entry.0
    }

    /// Apply a project list that was requested with `ticket`. Returns `false` if it is stale.
    pub fn apply_projects(
        &self,
        server: ServerId,
        workspace: WorkspaceId,
        ticket: u64,
        items: Vec<Project>,
    ) -> bool {
        {
            let mut map = self.project_tickets.lock().unwrap();
            let entry = map.entry((server, workspace)).or_insert((0, 0));
            if ticket <= entry.1 {
                return false;
            }
            entry.1 = ticket;
        }
        self.set_projects(server, workspace, items);
        true
    }

    /// Change the cached projects of one workspace with a function.
    pub fn patch_projects(
        &self,
        server: ServerId,
        workspace: WorkspaceId,
        f: impl FnOnce(&mut Vec<Project>),
    ) {
        let mut items: Vec<Project> = self
            .with(server, |s| {
                s.projects
                    .iter()
                    .filter(|p| p.workspace_id == workspace)
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        f(&mut items);
        self.set_projects(server, workspace, items);
    }

    pub fn set_projects(&self, server: ServerId, workspace: WorkspaceId, items: Vec<Project>) {
        warn_cache(
            "projects",
            self.cache.replace_projects(server, workspace, &items),
        );
        self.with(server, |s| {
            s.projects.retain(|p| p.workspace_id != workspace);
            s.projects.extend(items);
        });
        self.notify(Change::Projects(server));
    }

    /// The clock to pass to [`Inner::set_sessions`]: read it before the list is requested.
    pub fn sessions_clock(&self, server: ServerId) -> u64 {
        self.with(server, |s| s.upsert_clock).unwrap_or(0)
    }

    /// Replace the sessions of a workspace with a list. `since` is [`Inner::sessions_clock`]
    /// from before the request: a session that an upsert touched after it stays, even if the
    /// list does not have it.
    pub fn set_sessions(
        &self,
        server: ServerId,
        workspace: WorkspaceId,
        items: Vec<Session>,
        since: u64,
    ) {
        self.with(server, |s| {
            // A row that the store holds with a higher `rev` is newer than the list (an event
            // came while the list was in transit). Keep it. A list that is newer replaces it.
            let items: Vec<Session> = items
                .into_iter()
                .map(|item| match s.sessions.iter().find(|x| x.id == item.id) {
                    Some(old) if old.rev > item.rev => old.clone(),
                    _ => item,
                })
                .collect();
            // The list does not have delegate sessions. Keep those that a `session_updated`
            // event or a delegates call gave us, unless the new list has them. Keep the
            // sessions that an upsert added after the list was requested too.
            let touched = s.touched.clone();
            let mut items = items;
            let kept: Vec<Session> = s
                .sessions
                .iter()
                .filter(|x| {
                    x.workspace_id == workspace
                        && !items.iter().any(|i| i.id == x.id)
                        && (x.parent_session_id.is_some()
                            || touched.get(&x.id).is_some_and(|t| *t > since))
                })
                .cloned()
                .collect();
            s.sessions.retain(|x| x.workspace_id != workspace);
            // The cache has the list and the kept sessions of the workspace, but not the
            // delegates (they were not there before either).
            let mut cached = items.clone();
            cached.extend(
                kept.iter()
                    .filter(|x| x.parent_session_id.is_none())
                    .cloned(),
            );
            items.extend(kept);
            warn_cache(
                "sessions",
                self.cache.replace_sessions(server, workspace, &cached),
            );
            s.sessions.extend(items);
            // A session that is gone takes its marks with it.
            let known: std::collections::HashSet<SessionId> =
                s.sessions.iter().map(|x| x.id).collect();
            s.session_marks.retain(|id, _| known.contains(id));
        });
        self.notify(Change::Sessions(server));
    }

    /// Remove a session and its children from the state and the cache.
    pub fn remove_session(&self, key: SessionKey) {
        self.with(key.server, |s| {
            let workspace = s
                .sessions
                .iter()
                .find(|x| x.id == key.id)
                .map(|x| x.workspace_id);
            // The session and all its descendants go, with their marks and views.
            let mut gone: std::collections::HashSet<SessionId> = [key.id].into();
            loop {
                let more: Vec<SessionId> = s
                    .sessions
                    .iter()
                    .filter(|x| {
                        !gone.contains(&x.id)
                            && x.parent_session_id.is_some_and(|p| gone.contains(&p))
                    })
                    .map(|x| x.id)
                    .collect();
                if more.is_empty() {
                    break;
                }
                gone.extend(more);
            }
            s.sessions.retain(|x| !gone.contains(&x.id));
            for id in &gone {
                s.session_marks.remove(id);
                s.views.remove(id);
            }
            if let Some(ws) = workspace {
                let top: Vec<Session> = s
                    .sessions
                    .iter()
                    .filter(|x| x.workspace_id == ws && x.parent_session_id.is_none())
                    .cloned()
                    .collect();
                warn_cache(
                    "sessions",
                    self.cache.replace_sessions(key.server, ws, &top),
                );
            }
        });
        self.notify(Change::Sessions(key.server));
    }

    /// Apply the marks of one workspace after a load.
    ///
    /// Marks never go away on the server, so a row that the store has and the list does not
    /// have came after the list was made: keep it. A row that the store holds with a higher
    /// `version` is newer than the list row: keep it. Equal `version`: the list wins.
    pub fn set_session_marks(
        &self,
        server: ServerId,
        workspace: WorkspaceId,
        items: Vec<SessionMarks>,
    ) {
        self.with(server, |s| {
            let in_workspace: std::collections::HashSet<SessionId> = s
                .sessions
                .iter()
                .filter(|x| x.workspace_id == workspace)
                .map(|x| x.id)
                .collect();
            for item in items {
                match s.session_marks.get(&item.session_id) {
                    Some(old) if old.version > item.version => {}
                    _ => {
                        s.session_marks.insert(item.session_id, item);
                    }
                }
            }
            let merged: Vec<SessionMarks> = s
                .session_marks
                .values()
                .filter(|m| in_workspace.contains(&m.session_id))
                .cloned()
                .collect();
            warn_cache(
                "session marks",
                self.cache.replace_session_marks(server, workspace, &merged),
            );
        });
        self.notify(Change::SessionMarks(server));
    }

    /// Apply the marks of one session (a command answer or a `session_marks` event). The
    /// marks of a session that this store does not know are dropped, and so are marks with a
    /// lower `version` than the stored ones (an equal `version` is the same state).
    /// Apply a `schedule_run` event.
    pub fn upsert_schedule_run(&self, server: ServerId, run: ScheduleRun) {
        let schedule = run.schedule_id;
        let known = self.with(server, |s| {
            crate::settings::upsert_run(s.schedule_runs.entry(schedule).or_default(), run);
        });
        if known.is_some() {
            self.notify(Change::ScheduleRuns(server, schedule));
        }
    }

    pub fn upsert_session_marks(&self, server: ServerId, item: SessionMarks) {
        let accepted = self
            .with(server, |s| {
                let Some(workspace) = s
                    .sessions
                    .iter()
                    .find(|x| x.id == item.session_id)
                    .map(|x| x.workspace_id)
                else {
                    return false;
                };
                if s.session_marks
                    .get(&item.session_id)
                    .is_some_and(|old| old.version > item.version)
                {
                    return false;
                }
                // The cache write stays inside the lock, so an older value cannot follow a
                // newer one into the cache.
                warn_cache(
                    "session marks",
                    self.cache.upsert_session_marks(server, workspace, &item),
                );
                s.session_marks.insert(item.session_id, item);
                true
            })
            .unwrap_or(false);
        if accepted {
            self.notify(Change::SessionMarks(server));
        }
    }

    /// Apply a session from an answer, an event, a list or the cache.
    ///
    /// The server raises `rev` at each change of the row, so a value with a lower `rev` than
    /// the stored one is older and is dropped. An equal `rev` is the same row state (or an
    /// older server that sends no `rev`), so the last one wins.
    pub fn upsert_session(&self, server: ServerId, item: Session) {
        let id = item.id;
        let drop_ui = item.status != SessionStatus::WaitingUi;
        let accepted = self
            .with(server, |s| {
                let accepted = match s.sessions.iter_mut().find(|x| x.id == item.id) {
                    Some(x) if x.rev > item.rev => false,
                    Some(x) => {
                        *x = item.clone();
                        true
                    }
                    None => {
                        s.sessions.push(item.clone());
                        true
                    }
                };
                // The cache write stays inside the lock, so an older row cannot follow a
                // newer one into the cache.
                if accepted {
                    warn_cache("session", self.cache.upsert_session(server, &item));
                    s.upsert_clock += 1;
                    let clock = s.upsert_clock;
                    s.touched.insert(item.id, clock);
                }
                accepted
            })
            .unwrap_or(false);
        if !accepted {
            return;
        }
        self.notify(Change::Sessions(server));
        if drop_ui {
            self.clear_ui_requests(SessionKey::new(server, id));
        }
    }

    /// Apply a change to the view of a session. Makes the view if it is not there.
    pub fn update_view<R>(
        &self,
        key: SessionKey,
        f: impl FnOnce(&mut SessionView) -> R,
    ) -> Option<R> {
        let result = self.with(key.server, |s| f(s.views.entry(key.id).or_default()));
        if result.is_some() {
            self.notify(Change::SessionView(key));
        }
        result
    }

    pub fn save_view(&self, key: SessionKey) {
        let entries = self
            .with(key.server, |s| {
                s.views.get(&key.id).map(|v| v.to_cache_entries())
            })
            .flatten();
        if let Some(entries) = entries {
            warn_cache(
                "entries",
                self.cache.save_entries(key.server, key.id, &entries),
            );
        }
    }

    pub fn add_ui_request(&self, key: SessionKey, request: Value) {
        let id = request.get("id").cloned();
        self.with(key.server, |s| {
            let list = s.ui_requests.entry(key.id).or_default();
            // A replay can send a request again. Keep one for each ID.
            if id.is_none() || !list.iter().any(|r| r.get("id") == id.as_ref()) {
                list.push(request);
            }
        });
        self.notify(Change::UiRequests(key));
    }

    pub fn remove_ui_request(&self, key: SessionKey, request_id: &str) {
        self.with(key.server, |s| {
            if let Some(list) = s.ui_requests.get_mut(&key.id) {
                list.retain(|r| r.get("id").and_then(Value::as_str) != Some(request_id));
            }
        });
        self.notify(Change::UiRequests(key));
    }

    pub fn clear_ui_requests(&self, key: SessionKey) {
        let had = self
            .with(key.server, |s| {
                s.ui_requests.remove(&key.id).is_some_and(|l| !l.is_empty())
            })
            .unwrap_or(false);
        if had {
            self.notify(Change::UiRequests(key));
        }
    }

    fn register(
        self: &Arc<Self>,
        config: ServerConfig,
        cached: crate::cache::CachedServer,
    ) -> Result<()> {
        let token = self.creds.get(config.id)?;
        let (cmd, rx) = unbounded();
        let state = ServerState {
            api: Api::new(self.http.clone(), &config.base_url, token),
            status: ConnectionStatus::Connecting,
            connections: 0,
            workspaces: cached.workspaces,
            projects: cached.projects,
            session_marks: cached
                .session_marks
                .into_iter()
                .map(|m| (m.session_id, m))
                .collect(),
            sessions: cached.sessions,
            upsert_clock: 0,
            touched: HashMap::new(),
            views: HashMap::new(),
            open: BTreeSet::new(),
            ui_requests: HashMap::new(),
            schedule_runs: HashMap::new(),
            panel_tabs: HashMap::new(),
            cmd,
            private_sessions: false,
            config: config.clone(),
        };
        self.servers.lock().unwrap().insert(config.id, state);
        actor::start(self.clone(), config.id, rx);
        Ok(())
    }
}

/// The state of all servers, and the commands of the UI. Clone it freely. Clones share state.
///
/// On native, create the store inside a tokio runtime.
#[derive(Clone)]
pub struct ClientStore {
    pub(crate) inner: Arc<Inner>,
}

impl ClientStore {
    /// Make the store. It loads the registry and the cached data. Then it starts one
    /// connection actor for each server.
    pub fn new(
        cache: Arc<dyn Cache>,
        creds: Arc<dyn CredentialStore>,
        options: Options,
    ) -> Result<Self> {
        let http = options.http.clone().unwrap_or_default();
        let inner = Arc::new(Inner {
            cache,
            creds,
            opts: options,
            http,
            servers: Mutex::new(BTreeMap::new()),
            project_tickets: Mutex::new(HashMap::new()),
            models: Mutex::new(ModelCache::default()),
            pi_settings: Mutex::new(Default::default()),
            subscribers: Mutex::new(Vec::new()),
            terminals: Mutex::new(HashMap::new()),
            executors: Mutex::new(Default::default()),
            pending_links: Mutex::new(HashMap::new()),
            linked: Mutex::new(HashMap::new()),
        });
        for config in inner.cache.list_servers()? {
            let cached = inner.cache.load(config.id)?;
            inner.register(config, cached)?;
        }
        Ok(Self { inner })
    }

    /// Get change notifications. Each call gives a new channel. Drop the receiver to stop.
    pub fn subscribe(&self) -> UnboundedReceiver<Change> {
        let (tx, rx) = unbounded();
        self.inner.subscribers.lock().unwrap().push(tx);
        rx
    }

    // ---- servers ----

    /// Add a server. Pass a token if you have one. Without a token the connection waits in
    /// [`ConnectionStatus::AuthRequired`] on native builds.
    pub async fn add_server(
        &self,
        name: &str,
        base_url: &str,
        token: Option<&str>,
    ) -> Result<ServerId> {
        let config = self.inner.cache.add_server(name, base_url)?;
        if let Some(token) = token {
            self.inner.creds.set(config.id, token)?;
        }
        let id = config.id;
        self.inner.register(config, Default::default())?;
        self.inner.notify(Change::Servers);
        Ok(id)
    }

    /// Remove a server: stop the actor, and delete the cached data and the token.
    pub async fn remove_server(&self, server: ServerId) -> Result<()> {
        let state = self
            .inner
            .servers
            .lock()
            .unwrap()
            .remove(&server)
            .ok_or(Error::UnknownServer(server))?;
        let _ = state.cmd.unbounded_send(ActorCmd::Stop);
        self.inner.drop_executors(server);
        self.inner.cache.remove_server(server)?;
        self.inner.creds.delete(server)?;
        self.inner.notify(Change::Servers);
        Ok(())
    }

    /// Change the display name of a server.
    pub async fn rename_server(&self, server: ServerId, name: &str) -> Result<()> {
        self.inner
            .with(server, |s| s.config.name = name.to_owned())
            .ok_or(Error::UnknownServer(server))?;
        self.inner.cache.rename_server(server, name)?;
        self.inner.notify(Change::Servers);
        Ok(())
    }

    /// Save a new token and reconnect.
    pub fn set_token(&self, server: ServerId, token: &str) -> Result<()> {
        self.inner.creds.set(server, token)?;
        let http = self.inner.http.clone();
        self.inner
            .with(server, |s| {
                s.api = Api::new(http, &s.config.base_url, Some(token.to_owned()));
                let _ = s.cmd.unbounded_send(ActorCmd::Reconnect);
            })
            .ok_or(Error::UnknownServer(server))
    }

    /// Forget the token of a server and drop the connection. The status becomes
    /// [`ConnectionStatus::AuthRequired`] on native builds.
    pub fn sign_out(&self, server: ServerId) -> Result<()> {
        // Delete the token on the server too. A failure does not matter: the token ends at its
        // expiry.
        if let Some(api) = self.inner.api(server)
            && api.token().is_some()
        {
            crate::rt::spawn(async move {
                if let Err(e) = api.logout().await {
                    tracing::debug!("cannot delete the token on the server: {e}");
                }
            });
        }
        self.inner.creds.delete(server)?;
        let http = self.inner.http.clone();
        self.inner
            .with(server, |s| {
                s.api = Api::new(http, &s.config.base_url, None);
                let _ = s.cmd.unbounded_send(ActorCmd::Reconnect);
            })
            .ok_or(Error::UnknownServer(server))
    }

    /// Drop the connection and connect again at once.
    pub fn reconnect(&self, server: ServerId) {
        self.inner.with(server, |s| {
            let _ = s.cmd.unbounded_send(ActorCmd::Reconnect);
        });
    }

    // ---- state ----

    pub fn servers(&self) -> Vec<ServerInfo> {
        let servers = self.inner.servers.lock().unwrap();
        servers
            .values()
            .map(|s| ServerInfo {
                config: s.config.clone(),
                status: s.status.clone(),
                connections: s.connections,
            })
            .collect()
    }

    pub fn connection_status(&self, server: ServerId) -> Option<ConnectionStatus> {
        self.inner.with(server, |s| s.status.clone())
    }

    pub fn workspaces(&self, server: ServerId) -> Vec<Workspace> {
        self.inner
            .with(server, |s| s.workspaces.clone())
            .unwrap_or_default()
    }

    pub fn projects(&self, server: ServerId) -> Vec<Project> {
        self.inner
            .with(server, |s| s.projects.clone())
            .unwrap_or_default()
    }

    /// The top-level sessions of one server. Delegate sessions are not in it (see `delegates`).
    pub fn server_sessions(&self, server: ServerId) -> Vec<Session> {
        self.inner
            .with(server, |s| {
                s.sessions
                    .iter()
                    .filter(|x| x.parent_session_id.is_none())
                    .cloned()
                    .collect()
            })
            .unwrap_or_default()
    }

    /// The sessions of all servers in one list. Newest activity first. Sessions with the same
    /// time sort by server and then by ID, so the order is stable.
    pub fn sessions(&self, filter: SessionFilter) -> Vec<MergedSession> {
        let servers = self.inner.servers.lock().unwrap();
        let mut out: Vec<MergedSession> = servers
            .values()
            .flat_map(|s| {
                s.sessions.iter().map(|x| MergedSession {
                    server: s.config.id,
                    server_name: s.config.name.clone(),
                    session: x.clone(),
                })
            })
            // Delegate sessions are not top-level sessions. See `delegates`.
            .filter(|m| m.session.parent_session_id.is_none())
            .filter(|m| filter.include_archived || m.session.archived_at.is_none())
            .filter(|m| {
                !filter.active_only
                    || matches!(
                        m.session.status,
                        SessionStatus::Running | SessionStatus::WaitingUi
                    )
            })
            .collect();
        // Times are UTC RFC 3339 text, so text order is time order.
        let activity = |m: &MergedSession| {
            m.session
                .last_activity_at
                .clone()
                .unwrap_or_else(|| m.session.created_at.clone())
        };
        out.sort_by(|a, b| {
            activity(b)
                .cmp(&activity(a))
                .then(a.server.cmp(&b.server))
                .then(a.session.id.cmp(&b.session.id))
        });
        out
    }

    /// The marks (settle and seen) of the signed-in user for the sessions of one server.
    /// A session with no entry has no marks.
    pub fn session_marks(&self, server: ServerId) -> HashMap<SessionId, SessionMarks> {
        self.inner
            .with(server, |s| s.session_marks.clone())
            .unwrap_or_default()
    }

    /// The marks of one session.
    pub fn marks_of(&self, key: SessionKey) -> Option<SessionMarks> {
        self.inner
            .with(key.server, |s| s.session_marks.get(&key.id).cloned())
            .flatten()
    }

    /// The delegate sessions of a session that the client knows, oldest first. The live
    /// `session_updated` events keep them up to date. Call [`Store::load_delegates`] to get
    /// the ones that the client has not seen. Side chats are not in it (see `side_chats`).
    pub fn delegates(&self, parent: SessionKey) -> Vec<Session> {
        let mut out = self.child_sessions(parent, Some(SessionTrigger::Delegate));
        out.sort_by(|a, b| a.created_at.cmp(&b.created_at).then(a.id.cmp(&b.id)));
        out
    }

    /// The side chats of a session that the client knows, newest first.
    pub fn side_chats(&self, parent: SessionKey) -> Vec<Session> {
        let mut out = self.child_sessions(parent, Some(SessionTrigger::SideChat));
        out.sort_by(|a, b| b.created_at.cmp(&a.created_at).then(b.id.cmp(&a.id)));
        out
    }

    /// The children (delegates and side chats, archived ones too) of a session that the client
    /// knows, newest first. Call [`Store::load_children`] to get the ones that the client has
    /// not seen. Children never show in the top-level lists.
    pub fn children(&self, parent: SessionKey) -> Vec<Session> {
        let mut out = self.child_sessions(parent, None);
        out.sort_by(|a, b| b.created_at.cmp(&a.created_at).then(b.id.cmp(&a.id)));
        out
    }

    fn child_sessions(&self, parent: SessionKey, trigger: Option<SessionTrigger>) -> Vec<Session> {
        self.inner
            .with(parent.server, |s| {
                s.sessions
                    .iter()
                    .filter(|x| x.parent_session_id == Some(parent.id))
                    .filter(|x| trigger.is_none_or(|t| x.trigger == t))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default()
    }

    /// All delegate sessions that the client knows on one server (any parent), in no set
    /// order. Side chats are not in it (see `server_children`).
    /// [`Store::server_sessions`] has the top-level sessions.
    pub fn server_delegates(&self, server: ServerId) -> Vec<Session> {
        self.server_child_sessions(server, Some(SessionTrigger::Delegate))
    }

    /// All child sessions (delegates and side chats) that the client knows on one server (any
    /// parent), in no set order.
    pub fn server_children(&self, server: ServerId) -> Vec<Session> {
        self.server_child_sessions(server, None)
    }

    fn server_child_sessions(
        &self,
        server: ServerId,
        trigger: Option<SessionTrigger>,
    ) -> Vec<Session> {
        self.inner
            .with(server, |s| {
                s.sessions
                    .iter()
                    .filter(|x| x.parent_session_id.is_some())
                    .filter(|x| trigger.is_none_or(|t| x.trigger == t))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default()
    }

    pub fn session_view(&self, key: SessionKey) -> Option<SessionView> {
        self.inner
            .with(key.server, |s| s.views.get(&key.id).cloned())
            .flatten()
    }

    /// The extension UI requests of a session that wait for an answer. Raw pi JSON.
    pub fn ui_requests(&self, key: SessionKey) -> Vec<Value> {
        self.inner
            .with(key.server, |s| {
                s.ui_requests.get(&key.id).cloned().unwrap_or_default()
            })
            .unwrap_or_default()
    }

    // ---- commands ----

    /// Open a session. The view shows the cached entries at once. The actor then syncs it:
    /// it loads the entries, follows live events and keeps the view in sync after reconnects.
    pub async fn open_session(&self, key: SessionKey) -> Result<()> {
        let mut cached = self.inner.cache.load_entries(key.server, key.id)?;
        // The cache keeps no entry ids, so it cannot be cut at the fork point. An old cache of
        // a side chat can hold the history of its parent. Start empty: the entries load next.
        if self
            .inner
            .session_fork_entry_id(key.server, key.id)
            .is_some()
        {
            cached.clear();
        }
        let running = matches!(
            self.inner.session_status(key.server, key.id),
            Some(SessionStatus::Running | SessionStatus::WaitingUi)
        );
        let known = self
            .inner
            .with(key.server, |s| {
                s.open.insert(key.id);
                s.views.contains_key(&key.id)
            })
            .ok_or(Error::UnknownServer(key.server))?;
        if !known {
            let mut view = SessionView::from_cache_entries(&cached);
            view.running = running;
            view.sync = SyncStatus::Cached;
            self.inner.update_view(key, |v| *v = view);
        }
        self.inner.with(key.server, |s| {
            let _ = s.cmd.unbounded_send(ActorCmd::Open(key.id));
        });
        Ok(())
    }

    /// Close a session. The actor stops the live updates. The view stays in memory.
    pub fn close_session(&self, key: SessionKey) {
        self.inner.with(key.server, |s| {
            s.open.remove(&key.id);
            let _ = s.cmd.unbounded_send(ActorCmd::Close(key.id));
        });
    }

    /// Send a prompt. The store does not retry it. A network error can mean that the server got
    /// the prompt, so the UI must ask the user before a second try.
    pub async fn send_prompt(
        &self,
        key: SessionKey,
        text: &str,
        behavior: PromptBehavior,
        images: Vec<ImageInput>,
    ) -> Result<()> {
        self.send_prompt_with_extras(key, text, behavior, images, Vec::new(), Vec::new())
            .await
    }

    /// [`Store::send_prompt`] with links to other threads of the same workspace (WI-072). The
    /// server accepts links only for a normal prompt.
    pub async fn send_prompt_with_links(
        &self,
        key: SessionKey,
        text: &str,
        behavior: PromptBehavior,
        images: Vec<ImageInput>,
        links: Vec<SessionId>,
    ) -> Result<()> {
        self.send_prompt_with_extras(key, text, behavior, images, links, Vec::new())
            .await
    }

    /// [`Store::send_prompt`] with uploaded files (`attachments` are the ids that
    /// [`Store::upload_attachment`] gave). The server adds the list of the files to the text
    /// that pi gets.
    pub async fn send_prompt_with_files(
        &self,
        key: SessionKey,
        text: &str,
        behavior: PromptBehavior,
        images: Vec<ImageInput>,
        attachments: Vec<String>,
    ) -> Result<()> {
        self.send_prompt_with_extras(key, text, behavior, images, Vec::new(), attachments)
            .await
    }

    /// A prompt with links (WI-072) and uploaded files (WI-071).
    pub async fn send_prompt_with_extras(
        &self,
        key: SessionKey,
        text: &str,
        behavior: PromptBehavior,
        images: Vec<ImageInput>,
        links: Vec<SessionId>,
        attachments: Vec<String>,
    ) -> Result<()> {
        let api = self.inner.require_api(key.server)?;
        let request = PromptRequest {
            text: text.to_owned(),
            behavior,
            images,
            links,
            attachments,
        };
        api.prompt(key.id, &request).await
    }

    /// Upload a file of any type (25 MB at most, a server setting) to a workspace.
    pub async fn upload_attachment(
        &self,
        server: ServerId,
        workspace: WorkspaceId,
        name: &str,
        mime: &str,
        bytes: Vec<u8>,
    ) -> Result<perry_protocol::rest::AttachmentInfo> {
        let api = self.inner.require_api(server)?;
        api.upload_attachment(workspace, name, mime, bytes).await
    }

    /// Answer an extension UI request of a session.
    pub async fn answer_ui_request(
        &self,
        key: SessionKey,
        request_id: &str,
        response: UiResponse,
    ) -> Result<()> {
        let api = self.inner.require_api(key.server)?;
        let request = UiResponseRequest {
            request_id: request_id.to_owned(),
            response,
        };
        api.ui_response(key.id, &request).await?;
        self.inner.remove_ui_request(key, request_id);
        Ok(())
    }

    /// Create a session. The new session is in the list when this returns.
    ///
    /// `prompt_error` of the response is set when the session exists but its first step failed.
    pub async fn create_session(
        &self,
        server: ServerId,
        project: ProjectId,
        request: CreateSessionRequest,
    ) -> Result<CreateSessionResponse> {
        let api = self.inner.require_api(server)?;
        let response = api.create_session(project, &request).await?;
        self.inner.upsert_session(server, response.session.clone());
        Ok(response)
    }

    /// Create a chat: a session without a project. Same rules as [`Store::create_session`].
    pub async fn create_chat(
        &self,
        server: ServerId,
        workspace: WorkspaceId,
        request: CreateChatRequest,
    ) -> Result<CreateSessionResponse> {
        let api = self.inner.require_api(server)?;
        let response = api.create_chat(workspace, &request).await?;
        self.inner.upsert_session(server, response.session.clone());
        Ok(response)
    }

    /// Make the empty first commit of a project that has no commit.
    ///
    /// The result is `false` if the project already had a commit.
    pub async fn initial_commit(&self, server: ServerId, project: ProjectId) -> Result<bool> {
        let api = self.inner.require_api(server)?;
        Ok(api.initial_commit(project).await?.created)
    }

    /// The branches of a project that match `q`, for the base branch input.
    pub async fn project_branches(
        &self,
        server: ServerId,
        project: ProjectId,
        q: &str,
    ) -> Result<Vec<perry_protocol::rest::BranchItem>> {
        let api = self.inner.require_api(server)?;
        Ok(api.branches(project, q, None).await?.items)
    }

    /// Ask the server for the delegate sessions of a session. The sessions go into the store,
    /// so [`Store::delegates`] shows them. They stay out of the top-level list.
    pub async fn load_delegates(&self, parent: SessionKey) -> Result<Vec<Session>> {
        let api = self.inner.require_api(parent.server)?;
        // A child that an event added after this point stays, also when the answer lacks it.
        let since = self.inner.sessions_clock(parent.server);
        let items = api.delegates(parent.id).await?;
        // The answer is the full list. A delegate that it does not have is gone.
        let removed = self
            .inner
            .with(parent.server, |s| {
                let before = s.sessions.len();
                let touched = s.touched.clone();
                s.sessions.retain(|x| {
                    x.parent_session_id != Some(parent.id)
                        || x.trigger != SessionTrigger::Delegate
                        || items.iter().any(|i| i.id == x.id)
                        || touched.get(&x.id).is_some_and(|t| *t > since)
                });
                s.sessions.len() != before
            })
            .unwrap_or(false);
        if removed {
            self.inner.notify(Change::Sessions(parent.server));
        }
        for item in &items {
            self.inner.upsert_session(parent.server, item.clone());
        }
        Ok(items)
    }

    /// Ask the server for the children (delegates and side chats) of a session. `archived`
    /// chooses the archived or the open children. The sessions go into the store, so
    /// [`Store::children`] shows them. They stay out of the top-level list.
    pub async fn load_children(&self, parent: SessionKey, archived: bool) -> Result<Vec<Session>> {
        let api = self.inner.require_api(parent.server)?;
        // A child that an event added after this point stays, also when the answer lacks it.
        let since = self.inner.sessions_clock(parent.server);
        let items = api.children(parent.id, Some(archived)).await?;
        // The answer is the full list of its kind. A child of that kind that it does not have
        // is gone (deleted, or it moved to the other list).
        let removed = self
            .inner
            .with(parent.server, |s| {
                let before = s.sessions.len();
                let touched = s.touched.clone();
                s.sessions.retain(|x| {
                    x.parent_session_id != Some(parent.id)
                        || x.archived_at.is_some() != archived
                        || items.iter().any(|i| i.id == x.id)
                        || touched.get(&x.id).is_some_and(|t| *t > since)
                });
                s.sessions.len() != before
            })
            .unwrap_or(false);
        if removed {
            self.inner.notify(Change::Sessions(parent.server));
        }
        for item in &items {
            self.inner.upsert_session(parent.server, item.clone());
        }
        Ok(items)
    }

    /// Make a side chat of a session. The new session is in the store when this returns. The
    /// parent gets its new `child_count` from the `session_updated` event of the server. Same
    /// `prompt_error` rule as [`Store::create_session`].
    pub async fn create_side_chat(
        &self,
        parent: SessionKey,
        request: CreateSideChatRequest,
    ) -> Result<CreateSessionResponse> {
        let api = self.inner.require_api(parent.server)?;
        let response = api.create_side_chat(parent.id, &request).await?;
        self.inner
            .upsert_session(parent.server, response.session.clone());
        Ok(response)
    }

    /// Abort the current agent run of a session.
    pub async fn abort_session(&self, key: SessionKey) -> Result<()> {
        self.inner.require_api(key.server)?.abort(key.id).await
    }

    /// Continue the turn that a restart stopped (the "Continue" button).
    pub async fn continue_session(&self, key: SessionKey) -> Result<()> {
        self.inner
            .require_api(key.server)?
            .continue_turn(key.id)
            .await
    }

    /// Set the model (and the thinking level) of a session. The list gets the new session state.
    pub async fn set_model(
        &self,
        key: SessionKey,
        provider: &str,
        model_id: &str,
        thinking: Option<String>,
    ) -> Result<Session> {
        let api = self.inner.require_api(key.server)?;
        let request = SetModelRequest {
            provider: provider.to_owned(),
            model_id: model_id.to_owned(),
            thinking,
        };
        let session = api.set_model(key.id, &request).await?;
        self.inner.upsert_session(key.server, session.clone());
        Ok(session)
    }

    /// Change the title of a session. An empty title clears it.
    pub async fn rename_session(&self, key: SessionKey, title: &str) -> Result<Session> {
        self.update_session(
            key,
            UpdateSessionRequest {
                title: Some(title.to_owned()),
                archived: None,
                private: None,
            },
        )
        .await
    }

    /// Archive a session. An archive is final: `archived = false` gets `409 archived_final`.
    pub async fn archive_session(&self, key: SessionKey, archived: bool) -> Result<Session> {
        self.update_session(
            key,
            UpdateSessionRequest {
                title: None,
                archived: Some(archived),
                private: None,
            },
        )
        .await
    }

    /// Make a private session shared (`PATCH /sessions/{s}` with `private: false`). Only the
    /// owner can do it, and it cannot be undone. The store keeps the answer.
    pub async fn make_session_shared(&self, key: SessionKey) -> Result<Session> {
        self.update_session(
            key,
            UpdateSessionRequest {
                title: None,
                archived: None,
                private: Some(false),
            },
        )
        .await
    }

    /// True when the server has private sessions. The "Private" switch of a new session is
    /// shown only then: an old server ignores the field and would make a shared session, and
    /// the switch would give a false promise of privacy.
    pub fn supports_private_sessions(&self, server: ServerId) -> bool {
        self.inner
            .with(server, |s| s.private_sessions)
            .unwrap_or(false)
    }

    /// Delete a session for good. The server needs the session to be archived first, so this
    /// call archives it when it is not. The session leaves the state when the call succeeds.
    pub async fn delete_session(&self, key: SessionKey) -> Result<()> {
        let api = self.inner.require_api(key.server)?;
        let archived = self
            .inner
            .with(key.server, |s| {
                s.sessions
                    .iter()
                    .find(|x| x.id == key.id)
                    .is_some_and(|x| x.archived_at.is_some())
            })
            .unwrap_or(false);
        if !archived {
            self.archive_session(key, true).await?;
        }
        api.delete_session(key.id).await?;
        self.inner.remove_session(key);
        Ok(())
    }

    /// Change the marks of a session: `settled` settles or unsettles it, `seen` marks it as
    /// seen or not. The store keeps the answer. Use [`crate::mailbox::mailbox_state`] for
    /// the rules.
    pub async fn put_session_marks(
        &self,
        key: SessionKey,
        request: PutSessionMarks,
    ) -> Result<SessionMarks> {
        let api = self.inner.require_api(key.server)?;
        let marks = api.put_session_marks(key.id, &request).await?;
        self.inner.upsert_session_marks(key.server, marks.clone());
        Ok(marks)
    }

    async fn update_session(
        &self,
        key: SessionKey,
        request: UpdateSessionRequest,
    ) -> Result<Session> {
        Ok(self.update_session_full(key, request).await?.session)
    }

    async fn update_session_full(
        &self,
        key: SessionKey,
        request: UpdateSessionRequest,
    ) -> Result<perry_protocol::rest::UpdateSessionResponse> {
        let api = self.inner.require_api(key.server)?;
        let response = api.update_session(key.id, &request).await?;
        self.inner
            .upsert_session(key.server, response.session.clone());
        Ok(response)
    }

    // ---- settings (WI-022) ----
    //
    // These calls do not cache their results. The settings views read the data when they open
    // and after each change, so they never show an old copy. Projects and workspaces are
    // in the cache. A project change updates the cache and sends `Change::Projects`.

    /// The signed-in user of a server (`GET /me`). `is_admin` tells if the user is an instance
    /// admin.
    pub async fn me(&self, server: ServerId) -> Result<User> {
        self.inner.require_api(server)?.me().await
    }

    /// The build id of a server (`GET /version`, field `build`). `None` for an old server.
    pub async fn server_build(&self, server: ServerId) -> Result<Option<String>> {
        Ok(self.inner.require_api(server)?.version().await?.build)
    }

    /// Replace the runner container of a workspace (`POST /workspaces/{ws}/recreate`, instance
    /// admins only). The live sessions of the runner end. The answer updates the cache.
    pub async fn recreate_runner(
        &self,
        server: ServerId,
        workspace: WorkspaceId,
    ) -> Result<Workspace> {
        let item = self
            .inner
            .require_api(server)?
            .recreate_workspace(workspace)
            .await?;
        self.inner.upsert_workspace(server, item.clone());
        Ok(item)
    }

    /// Make a workspace (`POST /workspaces`). The answer goes into the cache, and the actor
    /// subscribes to the workspace at once, because the server pushes to subscribers only.
    pub async fn create_workspace(
        &self,
        server: ServerId,
        request: CreateWorkspaceRequest,
    ) -> Result<Workspace> {
        let item = self
            .inner
            .require_api(server)?
            .create_workspace(&request)
            .await?;
        self.inner.upsert_workspace(server, item.clone());
        self.inner.with(server, |s| {
            let _ = s.cmd.unbounded_send(ActorCmd::WatchWorkspace(item.clone()));
        });
        Ok(item)
    }

    /// Change a workspace (`PATCH /workspaces/{ws}`). The answer updates the cache.
    pub async fn update_workspace(
        &self,
        server: ServerId,
        workspace: WorkspaceId,
        request: UpdateWorkspaceRequest,
    ) -> Result<Workspace> {
        let item = self
            .inner
            .require_api(server)?
            .update_workspace(workspace, &request)
            .await?;
        self.inner.upsert_workspace(server, item.clone());
        Ok(item)
    }

    /// Archive a workspace. The lists of the UI do not show an archived workspace.
    pub async fn archive_workspace(
        &self,
        server: ServerId,
        workspace: WorkspaceId,
    ) -> Result<Workspace> {
        let request = UpdateWorkspaceRequest {
            archived: Some(true),
            ..Default::default()
        };
        self.update_workspace(server, workspace, request).await
    }

    /// Delete a workspace with all its data (`DELETE /workspaces/{ws}`), then reload the list.
    pub async fn delete_workspace(&self, server: ServerId, workspace: WorkspaceId) -> Result<()> {
        let api = self.inner.require_api(server)?;
        api.delete_workspace(workspace).await?;
        let items = api.workspaces().await?;
        self.inner.set_workspaces(server, items);
        Ok(())
    }

    pub async fn members(&self, server: ServerId, workspace: WorkspaceId) -> Result<Vec<Member>> {
        self.inner.require_api(server)?.members(workspace).await
    }

    /// Add a member by user ID.
    pub async fn add_member(
        &self,
        server: ServerId,
        workspace: WorkspaceId,
        user: UserId,
        role: Role,
    ) -> Result<Member> {
        let api = self.inner.require_api(server)?;
        api.add_member(
            workspace,
            &AddMemberRequest {
                user_id: user,
                role,
            },
        )
        .await
    }

    /// Change the role of a member. The workspace list reloads, because `my_role` can change.
    pub async fn set_member_role(
        &self,
        server: ServerId,
        workspace: WorkspaceId,
        user: UserId,
        role: Role,
    ) -> Result<Member> {
        let api = self.inner.require_api(server)?;
        let member = api
            .update_member(workspace, user, &UpdateMemberRequest { role })
            .await?;
        self.reload_workspaces(&api, server).await;
        Ok(member)
    }

    /// Remove a member, or leave the workspace. The workspace list reloads.
    pub async fn remove_member(
        &self,
        server: ServerId,
        workspace: WorkspaceId,
        user: UserId,
    ) -> Result<()> {
        let api = self.inner.require_api(server)?;
        api.remove_member(workspace, user).await?;
        self.reload_workspaces(&api, server).await;
        Ok(())
    }

    /// The links of a workspace (design v9 section 3). An older server answers 404.
    pub async fn workspace_links(
        &self,
        server: ServerId,
        workspace: WorkspaceId,
    ) -> Result<Vec<WorkspaceLink>> {
        self.inner
            .require_api(server)?
            .workspace_links(workspace)
            .await
    }

    /// Link `workspace` to `other`. The caller must be an owner of both, or an admin.
    pub async fn create_workspace_link(
        &self,
        server: ServerId,
        workspace: WorkspaceId,
        other: WorkspaceId,
    ) -> Result<WorkspaceLink> {
        let api = self.inner.require_api(server)?;
        let link = api
            .create_workspace_link(
                workspace,
                &CreateWorkspaceLinkRequest {
                    workspace_id: other,
                },
            )
            .await?;
        self.inner.notify_workspace_links(server, workspace);
        Ok(link)
    }

    /// Remove a link. `link_id` is the `id` of the link.
    pub async fn remove_workspace_link(
        &self,
        server: ServerId,
        workspace: WorkspaceId,
        link_id: &str,
    ) -> Result<()> {
        let api = self.inner.require_api(server)?;
        api.remove_workspace_link(workspace, link_id).await?;
        self.inner.notify_workspace_links(server, workspace);
        Ok(())
    }

    /// The instance environment variables (instance admins). An older server answers 404.
    pub async fn global_env(&self, server: ServerId) -> Result<GlobalEnv> {
        self.inner.require_api(server)?.global_env().await
    }

    /// Replace the instance variables. A `revision` that is old gives a 409 error.
    pub async fn put_global_env(
        &self,
        server: ServerId,
        request: &PutGlobalEnv,
    ) -> Result<GlobalEnv> {
        self.inner
            .require_api(server)?
            .put_global_env(request)
            .await
    }

    /// The environment variables of a workspace, with the inherited and effective lists.
    pub async fn workspace_env(
        &self,
        server: ServerId,
        workspace: WorkspaceId,
    ) -> Result<WorkspaceEnv> {
        self.inner
            .require_api(server)?
            .workspace_env(workspace)
            .await
    }

    /// Replace the own variables of a workspace. A `revision` that is old gives a 409 error.
    pub async fn put_workspace_env(
        &self,
        server: ServerId,
        workspace: WorkspaceId,
        request: &PutWorkspaceEnv,
    ) -> Result<WorkspaceEnv> {
        self.inner
            .require_api(server)?
            .put_workspace_env(workspace, request)
            .await
    }

    /// Reload the workspace list after a role change. A failure is not an error of the command.
    async fn reload_workspaces(&self, api: &Api, server: ServerId) {
        match api.workspaces().await {
            Ok(items) => self.inner.set_workspaces(server, items),
            Err(e) => tracing::warn!("workspace reload failed: {e}"),
        }
    }

    /// Reload the projects of one workspace into the state and the cache.
    pub async fn reload_projects(&self, server: ServerId, workspace: WorkspaceId) -> Result<()> {
        let api = self.inner.require_api(server)?;
        let ticket = self.inner.project_ticket(server, workspace);
        let items = api.projects(workspace).await?;
        self.inner.apply_projects(server, workspace, ticket, items);
        Ok(())
    }

    /// Create a project (a clone with `git_url`, else `git init`). The project list updates.
    pub async fn create_project(
        &self,
        server: ServerId,
        workspace: WorkspaceId,
        request: CreateProjectRequest,
    ) -> Result<Project> {
        let api = self.inner.require_api(server)?;
        let project = api.create_project(workspace, &request).await?;
        let created = project.clone();
        self.refresh_projects(&api, server, workspace, move |items| {
            if !items.iter().any(|p| p.id == created.id) {
                items.push(created);
            }
        })
        .await;
        Ok(project)
    }

    pub async fn update_project(
        &self,
        server: ServerId,
        project: &Project,
        request: UpdateProjectRequest,
    ) -> Result<Project> {
        let api = self.inner.require_api(server)?;
        let updated = api.update_project(project.id, &request).await?;
        let new = updated.clone();
        self.refresh_projects(&api, server, project.workspace_id, move |items| match items
            .iter_mut()
            .find(|p| p.id == new.id)
        {
            Some(p) => *p = new,
            None => items.push(new),
        })
        .await;
        Ok(updated)
    }

    /// Archive a project. The files stay in the runner.
    pub async fn archive_project(&self, server: ServerId, project: &Project) -> Result<()> {
        let api = self.inner.require_api(server)?;
        api.archive_project(project.id).await?;
        let id = project.id;
        self.refresh_projects(&api, server, project.workspace_id, move |items| {
            items.retain(|p| p.id != id)
        })
        .await;
        Ok(())
    }

    /// After a successful project change: reload the list. If the reload fails, apply the
    /// change to the list that we have, so the list is not stale.
    async fn refresh_projects(
        &self,
        api: &Api,
        server: ServerId,
        workspace: WorkspaceId,
        local: impl FnOnce(&mut Vec<Project>),
    ) {
        let ticket = self.inner.project_ticket(server, workspace);
        match api.projects(workspace).await {
            Ok(items) => {
                self.inner.apply_projects(server, workspace, ticket, items);
            }
            Err(e) => {
                tracing::warn!("project reload failed: {e}");
                self.inner.patch_projects(server, workspace, local);
            }
        }
    }

    pub async fn schedules(
        &self,
        server: ServerId,
        workspace: WorkspaceId,
    ) -> Result<Vec<Schedule>> {
        self.inner.require_api(server)?.schedules(workspace).await
    }

    pub async fn create_schedule(
        &self,
        server: ServerId,
        workspace: WorkspaceId,
        request: CreateScheduleRequest,
    ) -> Result<Schedule> {
        let api = self.inner.require_api(server)?;
        api.create_schedule(workspace, &request).await
    }

    pub async fn update_schedule(
        &self,
        server: ServerId,
        schedule: ScheduleId,
        request: UpdateScheduleRequest,
        revision: Option<u64>,
    ) -> Result<Schedule> {
        let api = self.inner.require_api(server)?;
        api.update_schedule(schedule, &request, revision).await
    }

    pub async fn delete_schedule(&self, server: ServerId, schedule: ScheduleId) -> Result<()> {
        self.inner
            .require_api(server)?
            .delete_schedule(schedule)
            .await
    }

    /// The run history of a schedule. Newest first, at most 100 runs.
    pub async fn schedule_runs(
        &self,
        server: ServerId,
        schedule: ScheduleId,
    ) -> Result<Vec<ScheduleRun>> {
        let history = self
            .inner
            .require_api(server)?
            .schedule_runs(schedule)
            .await?;
        // Merge in the store, so that a run event that came while the call was in transit
        // is not lost, and an old event does not replace a newer answer.
        let merged = self.inner.with(server, |s| {
            let runs = s.schedule_runs.entry(schedule).or_default();
            for run in history {
                crate::settings::upsert_run(runs, run);
            }
            runs.clone()
        });
        match merged {
            Some(runs) => {
                self.inner.notify(Change::ScheduleRuns(server, schedule));
                Ok(runs)
            }
            None => Err(Error::UnknownServer(server)),
        }
    }

    /// The runs of a schedule that the store knows, newest first. It has the history that the
    /// last `schedule_runs` call loaded, and the `schedule_run` events since then.
    pub fn live_schedule_runs(&self, server: ServerId, schedule: ScheduleId) -> Vec<ScheduleRun> {
        self.inner
            .with(server, |s| {
                s.schedule_runs.get(&schedule).cloned().unwrap_or_default()
            })
            .unwrap_or_default()
    }

    /// Forget the runs of a schedule (for example after the schedule was deleted).
    pub fn forget_schedule_runs(&self, server: ServerId, schedule: ScheduleId) {
        self.inner
            .with(server, |s| s.schedule_runs.remove(&schedule));
    }

    /// Find users by name or email, for "Add member" (instance admins and owners).
    pub async fn search_users(&self, server: ServerId, query: &str) -> Result<Vec<User>> {
        self.inner.require_api(server)?.users(query).await
    }

    /// Start a run now. The server answers 409 for `skip` and `queue` while a run is open.
    pub async fn run_schedule(
        &self,
        server: ServerId,
        schedule: ScheduleId,
    ) -> Result<ScheduleRun> {
        let run = self
            .inner
            .require_api(server)?
            .run_schedule(schedule)
            .await?;
        self.inner.upsert_schedule_run(server, run.clone());
        Ok(run)
    }

    /// The files of a config layer, with their content.
    pub async fn config_files(
        &self,
        server: ServerId,
        target: ConfigTarget,
    ) -> Result<Vec<ConfigFile>> {
        self.inner.require_api(server)?.config_files(target).await
    }

    /// List a directory of the session `cwd` (design-v2 section 8.2). `None` is the `cwd`.
    pub async fn session_files(
        &self,
        server: ServerId,
        session: SessionId,
        path: Option<String>,
    ) -> Result<FilesResponse> {
        self.inner.require_api(server)?.files(session, path).await
    }

    /// Read a file of the session `cwd`.
    pub async fn session_file_content(
        &self,
        server: ServerId,
        session: SessionId,
        path: &str,
    ) -> Result<FileContent> {
        self.inner
            .require_api(server)?
            .file_content(session, path)
            .await
    }

    /// The prompts of a session with the name of each sender, oldest first. The UI matches
    /// them to the user messages of the transcript.
    pub async fn session_prompts(
        &self,
        server: ServerId,
        session: SessionId,
    ) -> Result<Vec<perry_protocol::rest::SessionPromptItem>> {
        self.inner
            .require_api(server)?
            .session_prompts(session)
            .await
    }

    /// The git state of the worktree of a session: the branch, the commits ahead and behind
    /// the base branch, and the number of changed files. `None` when the session has no
    /// worktree (or its worktree was removed).
    pub async fn worktree_status(
        &self,
        server: ServerId,
        session: SessionId,
    ) -> Result<Option<perry_protocol::runner::WorktreeStatus>> {
        Ok(self
            .inner
            .require_api(server)?
            .worktree_status(session)
            .await?
            .status)
    }

    /// The changed files of the session `cwd` against `HEAD`.
    pub async fn session_changes(
        &self,
        server: ServerId,
        session: SessionId,
    ) -> Result<ChangesResponse> {
        self.inner.require_api(server)?.changes(session).await
    }

    /// The unified diff of one file of the session `cwd` against `HEAD`.
    pub async fn session_file_diff(
        &self,
        server: ServerId,
        session: SessionId,
        path: &str,
    ) -> Result<FileDiff> {
        self.inner
            .require_api(server)?
            .file_diff(session, path)
            .await
    }

    /// The model list of a workspace from the cache of this store. `None` when no call has
    /// filled it. A change of a config file or of a secret drops it.
    pub fn cached_models(
        &self,
        server: ServerId,
        workspace: WorkspaceId,
    ) -> Option<ModelsResponse> {
        let models = self.inner.models.lock().unwrap();
        models.lists.get(&(server, workspace)).cloned()
    }

    /// The model list of a workspace: the cached list, or a call to the server. The server
    /// asks pi in the runner, so this call can take some seconds. An error is not cached.
    pub async fn workspace_models(
        &self,
        server: ServerId,
        workspace: WorkspaceId,
    ) -> Result<ModelsResponse> {
        if let Some(cached) = self.cached_models(server, workspace) {
            return Ok(cached);
        }
        self.refresh_models(server, workspace).await
    }

    /// Ask the server for the model list of a workspace again and replace the cache. A call
    /// that an invalidation passed while it ran does not fill the cache.
    pub async fn refresh_models(
        &self,
        server: ServerId,
        workspace: WorkspaceId,
    ) -> Result<ModelsResponse> {
        let api = self.inner.require_api(server)?;
        let (generation, ticket) = {
            let mut models = self.inner.models.lock().unwrap();
            models.next_ticket += 1;
            let ticket = models.next_ticket;
            models.tickets.insert((server, workspace), ticket);
            (models.generation, ticket)
        };
        let response = api.models(workspace).await?;
        let mut models = self.inner.models.lock().unwrap();
        if models.generation == generation
            && models.tickets.get(&(server, workspace)) == Some(&ticket)
        {
            models.lists.insert((server, workspace), response.clone());
        }
        Ok(response)
    }

    /// A number that grows when the cached model lists are dropped. A view that keeps a list
    /// compares it to find a list that is out of date.
    pub fn models_generation(&self) -> u64 {
        self.inner.models.lock().unwrap().generation
    }

    /// Drop the cached model lists of a server (the config or the keys changed).
    pub fn invalidate_models(&self, server: ServerId) {
        let mut models = self.inner.models.lock().unwrap();
        models.generation += 1;
        models.lists.retain(|(s, _), _| *s != server);
    }

    /// Save a config file. The result has the sync state. `Pending` means that the runner does
    /// not have the change yet.
    pub async fn put_config_file(
        &self,
        server: ServerId,
        target: ConfigTarget,
        path: &str,
        content: &str,
        when: ConfigWrite,
    ) -> Result<Synced<ConfigFile>> {
        let api = self.inner.require_api(server)?;
        let result = api.put_config_file(target, path, content, when).await;
        self.invalidate_models(server);
        self.invalidate_pi_settings(server);
        result
    }

    pub async fn delete_config_file(
        &self,
        server: ServerId,
        target: ConfigTarget,
        path: &str,
    ) -> Result<SyncState> {
        let api = self.inner.require_api(server)?;
        let result = api.delete_config_file(target, path).await;
        self.invalidate_models(server);
        self.invalidate_pi_settings(server);
        result
    }

    /// The names of the secrets of a workspace. There is no call that reads a value.
    pub async fn secrets(
        &self,
        server: ServerId,
        workspace: WorkspaceId,
    ) -> Result<Vec<SecretInfo>> {
        self.inner.require_api(server)?.secrets(workspace).await
    }

    /// Set a secret. The store does not keep the value.
    pub async fn put_secret(
        &self,
        server: ServerId,
        workspace: WorkspaceId,
        name: &str,
        value: &str,
    ) -> Result<Synced<SecretInfo>> {
        let api = self.inner.require_api(server)?;
        let result = api.put_secret(workspace, name, value).await;
        self.invalidate_models(server);
        result
    }

    pub async fn delete_secret(
        &self,
        server: ServerId,
        workspace: WorkspaceId,
        name: &str,
    ) -> Result<SyncState> {
        let api = self.inner.require_api(server)?;
        let result = api.delete_secret(workspace, name).await;
        self.invalidate_models(server);
        result
    }

    /// The names of the global secrets (instance admins). There is no call that reads a value.
    pub async fn global_secrets(&self, server: ServerId) -> Result<Vec<SecretInfo>> {
        self.inner.require_api(server)?.global_secrets().await
    }

    /// Set a global secret. The store does not keep the value.
    pub async fn put_global_secret(
        &self,
        server: ServerId,
        name: &str,
        value: &str,
    ) -> Result<Synced<SecretInfo>> {
        let api = self.inner.require_api(server)?;
        let result = api.put_global_secret(name, value).await;
        self.invalidate_models(server);
        result
    }

    pub async fn delete_global_secret(&self, server: ServerId, name: &str) -> Result<SyncState> {
        let api = self.inner.require_api(server)?;
        let result = api.delete_global_secret(name).await;
        self.invalidate_models(server);
        result
    }

    /// Ask a model endpoint for its model ids through the runner of a workspace (WI-139).
    pub async fn provider_models(
        &self,
        server: ServerId,
        workspace: WorkspaceId,
        base_url: &str,
        api_key: Option<&str>,
    ) -> Result<Vec<String>> {
        self.inner
            .require_api(server)?
            .provider_models(workspace, base_url, api_key)
            .await
    }

    /// Finish the sign-in of a hosted web client: exchange the one-time code with the PKCE
    /// verifier (design-v7 section 7), store the token and connect.
    pub async fn finish_hosted_sign_in(
        &self,
        server: ServerId,
        code: &str,
        code_verifier: &str,
    ) -> Result<()> {
        let api = self.inner.require_api(server)?;
        let token = api
            .exchange_code(&perry_protocol::rest::TokenRequest {
                code: code.to_owned(),
                name: Some("web".to_owned()),
                code_verifier: Some(code_verifier.to_owned()),
            })
            .await?;
        self.set_token(server, &token.token)
    }

    /// Sign in to a server with the desktop flow and store the token (design section 6.2).
    #[cfg(feature = "native")]
    pub async fn sign_in(
        &self,
        server: ServerId,
        opener: &dyn crate::auth::BrowserOpener,
        timeout: Duration,
    ) -> Result<()> {
        let api = self.inner.require_api(server)?;
        let token = crate::auth::desktop_sign_in(&api, opener, timeout).await?;
        self.set_token(server, &token.token)
    }
}

impl ClientStore {
    /// Stop all connection actors. The store keeps its state. Call it before the app ends.
    pub fn shutdown(&self) {
        let servers = self.inner.servers.lock().unwrap();
        for s in servers.values() {
            let _ = s.cmd.unbounded_send(ActorCmd::Stop);
        }
    }
}

mod dotfiles;
mod executors;
mod extensions;
mod fork;
mod history;
mod panel_tabs;
pub use panel_tabs::PanelTabsPut;
mod parity;
mod ssh_keys;
mod terminals;
mod updates;

#[cfg(test)]
mod project_ticket_tests {
    use super::*;
    use crate::cache::MemoryCache;
    use crate::credentials::MemoryCredentials;

    #[tokio::test]
    async fn an_old_project_answer_cannot_replace_a_newer_one() {
        let cache = Arc::new(MemoryCache::new());
        let config = cache.add_server("T", "http://127.0.0.1:1").unwrap();
        let store = ClientStore::new(
            cache,
            Arc::new(MemoryCredentials::new()),
            Options::default(),
        )
        .unwrap();
        let ws: WorkspaceId = "018f6b2e-7c3a-7b1e-8a4d-000000000001".parse().unwrap();
        let inner = &store.inner;
        let old = inner.project_ticket(config.id, ws);
        let new = inner.project_ticket(config.id, ws);
        // The newer answer arrives first. The older answer is then dropped.
        assert!(inner.apply_projects(config.id, ws, new, vec![]));
        assert!(!inner.apply_projects(config.id, ws, old, vec![]));
        store.shutdown();
    }
}
