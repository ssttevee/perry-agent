//! The real [`RunnerClient`]: one `perry_runner::client` connection for each workspace.
//!
//! Rules:
//!
//! - A request that can start work (`start_session`, `rpc`, `git`, `write_layers`) calls
//!   `WorkspaceHost::ensure_running` first. It then connects to the endpoint, or reuses the
//!   connection when the endpoint did not change. A changed endpoint replaces the connection.
//! - `stop_session`, `ui_response` and `resync` use an existing connection only. They never
//!   start a runner. Without a connection they fail with `Unavailable`.
//! - The client reconnects on its own with a capped backoff. A request that a disconnect
//!   or a timeout interrupts fails with `RunnerError::Timeout` (outcome unknown). The pool
//!   never repeats a request.
//! - One pump task for each connection reads the `ClientEvent`s. Live events, state changes
//!   and UI requests go to [`RunnerClient::events`] (and from there to the hub and the
//!   `sessions` index). Replayed events of an automatic resync (after a reconnect) are
//!   live events too. They arrive in `seq` order.
//! - `SessionUnknown` (the runner restarted) marks the session `stopped` in the index. The
//!   next prompt then starts it again from the pi session file.
//! - `resync` uses `RunnerClient::replay`: the events come in the answer, not on the event
//!   channel.
//! - Config push gate: each connection (a "generation" of the client) gets the connect hook
//!   before a request that can start work goes on. See [`RunnerConnectHook`].
//! - `sync_config` uses an existing connection only. A config write never starts a runner. A
//!   workspace with no connection answers `Unavailable`, and the next connect pushes.
//! - Delete: the `deleted` hook ([`RunnerPool::remove_runner`]) takes the lifecycle lock of
//!   the workspace for writing. A request that starts a runner holds it for reading. So a
//!   request cannot start the runner again between the removal and the row delete.
//! - Idle stop: the host calls [`RunnerPool::runner_stopped`]. The pool then drops the
//!   connection and marks the live sessions `stopped`, unless a new start made the
//!   connection work again.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use perry_protocol::client_ws::ResyncStatus;
use perry_protocol::rest::UiResponse;
use perry_protocol::runner::{
    FsOp, FsResult, GitOp, GitResult, LayerFile, RunnerRequest, RunnerResponse, RunnerSecrets,
    ServerToRunner,
};
use perry_protocol::{SessionId, SessionStatus, TerminalId, WorkspaceId};
use perry_runner::client::{
    ClientConfig, ClientError, ClientEvent, ConnectionState, RunnerClient as Client,
};
use serde_json::Value;
use tokio::sync::{Mutex as AsyncMutex, RwLock, broadcast, mpsc, watch};

use super::host::{HostError, WorkspaceHost};
use crate::api::runner::{
    ReplayedEvent, ResyncOutcome, RunnerClient, RunnerError, RunnerEvent, RunnerRequestHandler,
    SessionStarted, StartSession, TerminalOpen, TerminalReplay, Watermark,
};
use crate::db::{self, Db, SessionFilter, UpdateSession};
use crate::docker::RunnerEndpoint;

/// The least time between two `last_activity_at` writes for one session.
const ACTIVITY_WRITE_EVERY: Duration = Duration::from_secs(15);

/// Capacity of the live event broadcast channel.
/// A session that sends no event for this long does not hold its runner any more. This
/// protects against a lost "idle" event (a guard that would keep the runner up for ever).
/// A tool call can be quiet for a long time, so the limit is long.
pub const SESSION_HOLD_MAX_QUIET: Duration = Duration::from_secs(6 * 3600);

const EVENT_CHANNEL: usize = 4096;

/// The image check does not replace a runner that a request used, or that connected, in this
/// time. A shorter check interval makes it shorter.
const IMAGE_CHECK_SETTLE: Duration = Duration::from_secs(30);

/// Called each time a runner connection is up. This is the place for work that must happen on
/// each connect, for example the push of the config layers (`layers::push_workspace`).
///
/// - The pool runs the hook in a task for each new connection: the first connect and each
///   reconnect (the runner restarted or the network broke).
/// - A request that can start work (`start_session`, `rpc`, `git`, `write_layers`) waits until
///   the hook of its connection has ended. It waits at most [`READY_TIMEOUT`]. A hook that
///   fails or hangs does not block the sessions for ever.
/// - `runner` is bound to this connection. It can call `write_layers` and `sync_config`
///   only. All other calls fail with `Unavailable`, because they would wait for this hook.
///
/// A failure is logged only.
#[async_trait]
pub trait RunnerConnectHook: Send + Sync + 'static {
    async fn connected(&self, workspace: WorkspaceId, runner: Arc<dyn RunnerClient>);
}

/// How long a request waits for the connect hook.
pub const READY_TIMEOUT: Duration = Duration::from_secs(30);

/// Pushes the config layers and the secrets of the workspace (the default hook of the app).
pub struct PushLayersHook {
    db: Db,
}

impl PushLayersHook {
    pub fn new(db: Db) -> Self {
        Self { db }
    }
}

#[async_trait]
impl RunnerConnectHook for PushLayersHook {
    async fn connected(&self, workspace: WorkspaceId, runner: Arc<dyn RunnerClient>) {
        if let Err(err) = crate::layers::push_workspace(&self.db, runner.as_ref(), workspace).await
        {
            // The text has no secret value. The next connect pushes again.
            tracing::warn!(%workspace, %err, "cannot push the config to the runner");
        }
    }
}

/// Runs several hooks one after the other.
pub struct ChainHook(pub Vec<Arc<dyn RunnerConnectHook>>);

#[async_trait]
impl RunnerConnectHook for ChainHook {
    async fn connected(&self, workspace: WorkspaceId, runner: Arc<dyn RunnerClient>) {
        for hook in &self.0 {
            hook.connected(workspace, runner.clone()).await;
        }
    }
}

/// The newest connection generation whose connect hook has ended.
struct Gate(watch::Sender<u64>);

impl Gate {
    fn new() -> Arc<Self> {
        Arc::new(Self(watch::channel(0).0))
    }

    /// Open the gate for `generation` and all older ones.
    fn open(&self, generation: u64) {
        self.0.send_if_modified(|ready| {
            if generation > *ready {
                *ready = generation;
                true
            } else {
                false
            }
        });
    }

    /// Wait until the hook of `generation` (or of a newer connection) has ended.
    async fn wait(&self, generation: u64, limit: Duration) {
        let mut rx = self.0.subscribe();
        if tokio::time::timeout(limit, rx.wait_for(|ready| *ready >= generation))
            .await
            .is_err()
        {
            tracing::warn!(generation, "the connect hook did not end in time; go on");
        }
    }
}

/// The runner client that a connect hook gets. It is bound to one connection and skips the
/// gate, so a hook cannot wait for itself.
struct HookRunner {
    client: Client,
    events: broadcast::Sender<RunnerEvent>,
}

fn hook_unavailable<T>() -> Result<T, RunnerError> {
    Err(RunnerError::Unavailable(
        "a connect hook can call write_layers and sync_config only".to_owned(),
    ))
}

#[async_trait]
impl RunnerClient for HookRunner {
    async fn start_session(
        &self,
        _: WorkspaceId,
        _: StartSession,
    ) -> Result<SessionStarted, RunnerError> {
        hook_unavailable()
    }
    async fn stop_session(&self, _: WorkspaceId, _: SessionId) -> Result<(), RunnerError> {
        hook_unavailable()
    }
    async fn rpc(&self, _: WorkspaceId, _: SessionId, _: Value) -> Result<Value, RunnerError> {
        hook_unavailable()
    }
    async fn ui_response(
        &self,
        _: WorkspaceId,
        _: SessionId,
        _: &str,
        _: UiResponse,
    ) -> Result<(), RunnerError> {
        hook_unavailable()
    }
    async fn resync(
        &self,
        _: WorkspaceId,
        _: SessionId,
        _: u64,
        _: Option<String>,
    ) -> Result<ResyncOutcome, RunnerError> {
        hook_unavailable()
    }
    async fn remove_session(&self, _: WorkspaceId, _: SessionId) -> Result<(), RunnerError> {
        hook_unavailable()
    }
    async fn git(&self, _: WorkspaceId, _: GitOp) -> Result<GitResult, RunnerError> {
        hook_unavailable()
    }
    async fn write_layers(&self, _: WorkspaceId, files: Vec<LayerFile>) -> Result<(), RunnerError> {
        self.client.write_layers(files).await.map_err(map_err)
    }
    async fn sync_config(
        &self,
        _: WorkspaceId,
        layers: Vec<LayerFile>,
        secrets: RunnerSecrets,
        env: Option<std::collections::BTreeMap<String, String>>,
    ) -> Result<(), RunnerError> {
        self.client
            .sync_config(layers, secrets, env)
            .await
            .map_err(map_err)
    }
    async fn set_ssh_keys(
        &self,
        _: WorkspaceId,
        keys: Vec<perry_protocol::runner::RunnerSshKey>,
    ) -> Result<(), RunnerError> {
        self.client
            .set_ssh_keys(keys, crate::ssh_keys::unlock_ttl_secs())
            .await
            .map_err(map_err)
    }

    async fn sync_dotfiles(
        &self,
        _: WorkspaceId,
        files: Vec<perry_protocol::dotfiles::DotfileEntry>,
    ) -> Result<(), RunnerError> {
        self.client.sync_dotfiles(files).await.map_err(map_err)
    }
    fn events(&self) -> broadcast::Receiver<RunnerEvent> {
        self.events.subscribe()
    }
}

/// A change of the client settings. Tests use it to shorten the timeouts.
pub type ClientTweak = Arc<dyn Fn(&mut ClientConfig) + Send + Sync>;

struct Entry {
    client: Client,
    endpoint: RunnerEndpoint,
    gate: Arc<Gate>,
    guards: Arc<SessionGuards>,
}

/// The activity guards of the running sessions of one workspace connection.
///
/// While a session runs (`running` or `waiting_ui`), the host does not stop the runner for
/// idle time. This covers a long tool call that sends no event. A guard goes away when the
/// session state is not "running" any more, when the runner forgets the session, when the
/// session sends no event for [`SESSION_HOLD_MAX_QUIET`], and when the connection ends (the
/// pump drops all guards).
type HeldGuard = Box<dyn std::any::Any + Send + Sync>;

struct SessionGuards {
    host: Arc<dyn WorkspaceHost>,
    workspace: String,
    held: Mutex<HashMap<SessionId, (HeldGuard, Instant)>>,
    /// The terminals that a client watches. They hold the runner like a running session, with
    /// the same limit for a quiet time.
    terminals: Mutex<HashMap<TerminalId, (HeldGuard, Instant)>>,
    /// When the connection came up. `None` while it is down. The guards are not complete
    /// until the client has resynced the sessions after this time.
    connected_at: Mutex<Option<Instant>>,
    /// Set while the server stops the workspace container itself (`recreate`, `new_image`).
    /// A session whose pi process then exits gets this reason, and not `process_exit`.
    stop_cause: Mutex<Option<&'static str>>,
}

impl SessionGuards {
    fn new(host: Arc<dyn WorkspaceHost>, workspace: String) -> Arc<Self> {
        Arc::new(Self {
            host,
            workspace,
            held: Mutex::new(HashMap::new()),
            terminals: Mutex::new(HashMap::new()),
            connected_at: Mutex::new(None),
            stop_cause: Mutex::new(None),
        })
    }

    fn set_stop_cause(&self, cause: Option<&'static str>) {
        *self.stop_cause.lock().unwrap_or_else(|e| e.into_inner()) = cause;
    }

    fn stop_cause(&self) -> Option<&'static str> {
        *self.stop_cause.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn set_connected(&self, up: bool) {
        *self.connected_at.lock().unwrap_or_else(|e| e.into_inner()) = up.then(Instant::now);
    }

    /// How long the connection is up, or `None` when it is down.
    fn connected_for(&self) -> Option<Duration> {
        self.connected_at
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .map(|t| t.elapsed())
    }

    /// Hold (`true`) or release (`false`) the guard of a session. A second hold only
    /// renews the time of the last event.
    fn set(&self, session: SessionId, running: bool) {
        let mut held = self.held.lock().unwrap_or_else(|e| e.into_inner());
        if !running {
            held.remove(&session);
        } else if let Some(entry) = held.get_mut(&session) {
            entry.1 = Instant::now();
        } else if let Some(guard) = self.host.activity_guard(&self.workspace) {
            held.insert(session, (guard, Instant::now()));
        }
    }

    /// Hold (`true`) or release (`false`) the guard of a watched terminal.
    fn set_terminal(&self, terminal: TerminalId, watched: bool) {
        let mut held = self.terminals.lock().unwrap_or_else(|e| e.into_inner());
        if !watched {
            held.remove(&terminal);
        } else if let Some(entry) = held.get_mut(&terminal) {
            entry.1 = Instant::now();
        } else if let Some(guard) = self.host.activity_guard(&self.workspace) {
            held.insert(terminal, (guard, Instant::now()));
        }
    }

    /// Like `set_terminal(terminal, true)`. Returns `true` when this call took the guard, and
    /// `false` when the terminal held one already.
    fn hold_terminal(&self, terminal: TerminalId) -> bool {
        let fresh = !self
            .terminals
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(&terminal);
        self.set_terminal(terminal, true);
        fresh
    }

    /// Note output of a terminal that holds a guard.
    fn touch_terminal(&self, terminal: TerminalId) {
        if let Some(entry) = self
            .terminals
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_mut(&terminal)
        {
            entry.1 = Instant::now();
        }
    }

    /// Note an event of a session that holds a guard.
    fn touch(&self, session: SessionId) {
        if let Some(entry) = self
            .held
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_mut(&session)
        {
            entry.1 = Instant::now();
        }
    }

    /// Drop the guards of sessions and terminals with no event for `max_quiet`.
    fn sweep(&self, max_quiet: Duration) {
        self.terminals
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|terminal, (_, last)| {
                let keep = last.elapsed() < max_quiet;
                if !keep {
                    tracing::warn!(workspace = %self.workspace, %terminal,
                        "no output from a watched terminal for a long time; the runner is not held any more");
                }
                keep
            });
        self.held
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|session, (_, last)| {
                let keep = last.elapsed() < max_quiet;
                if !keep {
                    tracing::warn!(workspace = %self.workspace, %session,
                        "no event from a running session for a long time; the runner is not held any more");
                }
                keep
            });
    }

    /// The oldest guard that holds the runner, for the log.
    fn holder(&self) -> Option<BusyReason> {
        if let Some((session, (_, at))) = self
            .held
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .min_by_key(|(_, (_, at))| *at)
        {
            return Some(BusyReason::SessionGuard {
                session: *session,
                held: at.elapsed(),
            });
        }
        self.terminals
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .min_by_key(|(_, (_, at))| *at)
            .map(|(terminal, (_, at))| BusyReason::TerminalGuard {
                terminal: *terminal,
                quiet: at.elapsed(),
            })
    }

    fn clear(&self) {
        self.held.lock().unwrap_or_else(|e| e.into_inner()).clear();
        self.terminals
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.held.lock().unwrap_or_else(|e| e.into_inner()).len()
            + self
                .terminals
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .len()
    }
}

/// True for the session states in which the session works.
fn holds_runner(status: SessionStatus) -> bool {
    matches!(status, SessionStatus::Running | SessionStatus::WaitingUi)
}

type Slot = Arc<AsyncMutex<Option<Entry>>>;

/// What [`RunnerPool::check_image_drift_outcome`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DriftOutcome {
    /// The container uses the right image.
    Current,
    /// The container uses an old image, and a session or terminal uses it. It stays.
    Busy,
    /// The container was created again from the new image.
    Recreated,
    /// The new container did not get ready. The text is the error.
    Failed(String),
    /// The host cannot tell (no container, or the image is not present).
    Unknown,
}

/// Why the image check treats a runner as busy (see `RunnerPool::runner_busy`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BusyReason {
    /// A request got the client of the workspace a short time ago.
    RecentUse { ago: Duration },
    /// The server start has not ended its restore of the sessions and its automatic continues.
    Restoring,
    /// A session of the workspace waits for its automatic continue (WI-112). A new container
    /// would lose the turn.
    PendingContinue,
    /// The connection is down.
    ConnectionDown,
    /// The connection came up a short time ago.
    NewConnection { up: Duration },
    /// A running session holds the runner with a guard.
    SessionGuard { session: SessionId, held: Duration },
    /// A watched terminal holds the runner with a guard.
    TerminalGuard {
        terminal: TerminalId,
        quiet: Duration,
    },
    /// The index has a session that works, and no guard holds it.
    SessionStatus {
        session: String,
        status: db::SessionStatus,
    },
    /// The index cannot be read.
    IndexError(String),
}

impl BusyReason {
    /// A short name of the kind. The log shows a change of the kind at `info` level.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::RecentUse { .. } => "recent_use",
            Self::Restoring => "restoring",
            Self::PendingContinue => "pending_continue",
            Self::ConnectionDown => "connection_down",
            Self::NewConnection { .. } => "new_connection",
            Self::SessionGuard { .. } => "session_guard",
            Self::TerminalGuard { .. } => "terminal_guard",
            Self::SessionStatus { .. } => "session_status",
            Self::IndexError(_) => "index_error",
        }
    }
}

impl std::fmt::Display for BusyReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::RecentUse { ago } => write!(f, "a request used the runner {ago:?} ago"),
            Self::Restoring => f.write_str("the server start has not restored the sessions yet"),
            Self::PendingContinue => {
                f.write_str("a session of the workspace waits for its automatic continue")
            }
            Self::ConnectionDown => f.write_str("the connection to the runner is down"),
            Self::NewConnection { up } => {
                write!(f, "the connection to the runner is new ({up:?} old)")
            }
            Self::SessionGuard { session, held } => {
                write!(f, "the session {session} holds the runner ({held:?})")
            }
            Self::TerminalGuard { terminal, quiet } => write!(
                f,
                "the watched terminal {terminal} holds the runner (no output for {quiet:?})"
            ),
            Self::SessionStatus { session, status } => {
                write!(f, "the index says that the session {session} is {status:?}")
            }
            Self::IndexError(err) => write!(f, "the session index cannot be read ({err})"),
        }
    }
}

pub struct RunnerPool {
    /// The pool itself, for the background tasks that the event pump starts.
    me: std::sync::Weak<RunnerPool>,
    /// The workspaces whose dead container the pool tries to start again now.
    recovering: Mutex<std::collections::HashSet<WorkspaceId>>,
    host: Arc<dyn WorkspaceHost>,
    db: Db,
    slots: Mutex<HashMap<WorkspaceId, Slot>>,
    /// The current client of each workspace, for the calls that cannot wait on the slot lock
    /// (`exec_send`).
    senders: Mutex<HashMap<WorkspaceId, Client>>,
    events: broadcast::Sender<RunnerEvent>,
    tweak: Option<ClientTweak>,
    connect_timeout: Duration,
    on_connect: Option<Arc<dyn RunnerConnectHook>>,
    ready_timeout: Duration,
    /// See [`SESSION_HOLD_MAX_QUIET`].
    hold_max_quiet: Duration,
    /// The last image check of each workspace: `true` for an outdated runner image.
    /// A workspace with no entry has no known result.
    image_drift: Mutex<HashMap<WorkspaceId, bool>>,
    /// When a request last got a client of each workspace (see `runner_busy`).
    last_use: Mutex<HashMap<WorkspaceId, Instant>>,
    /// The kind of the last busy reason of each workspace, to log a change at `info` level.
    busy_log: Mutex<HashMap<WorkspaceId, &'static str>>,
    /// True from the server start until the restore and the automatic continues are done
    /// (see `set_restoring`). The image check does not replace a runner in this time.
    restoring: std::sync::atomic::AtomicBool,
    /// The time after a request or a connect in which the image check does not replace the
    /// runner, in milliseconds. A prompt can be on its way, and the guards can be incomplete.
    settle_ms: std::sync::atomic::AtomicU64,
    /// The boot ID of the last runner process of each workspace (see `hello_ack`).
    boots: Arc<Mutex<HashMap<WorkspaceId, String>>>,
    /// For each workspace: `true` after the runner was removed for a delete.
    lifecycle: Mutex<HashMap<WorkspaceId, Arc<RwLock<bool>>>>,
    /// Answers the requests of the runners (set by the app after the state exists).
    request_handler: Arc<std::sync::OnceLock<Arc<dyn RunnerRequestHandler>>>,
}

fn map_err(err: ClientError) -> RunnerError {
    match err {
        ClientError::NotConnected | ClientError::Closed => {
            RunnerError::Unavailable(err.to_string())
        }
        ClientError::Disconnected => RunnerError::Disconnected,
        ClientError::Timeout => RunnerError::Timeout,
        ClientError::Remote { code, message } => RunnerError::Rejected { code, message },
        ClientError::UnexpectedResponse => RunnerError::Rejected {
            code: "unexpected_response".to_owned(),
            message: err.to_string(),
        },
    }
}

impl RunnerPool {
    pub fn new(
        host: Arc<dyn WorkspaceHost>,
        db: Db,
        tweak: Option<ClientTweak>,
        on_connect: Option<Arc<dyn RunnerConnectHook>>,
    ) -> Arc<Self> {
        Self::with_hold_max_quiet(host, db, tweak, on_connect, SESSION_HOLD_MAX_QUIET)
    }

    /// Like `new`. `hold_max_quiet` is the time without an event after which a session or a
    /// terminal does not hold its runner any more (`docker.session_guard_max_quiet_secs`).
    pub fn with_hold_max_quiet(
        host: Arc<dyn WorkspaceHost>,
        db: Db,
        tweak: Option<ClientTweak>,
        on_connect: Option<Arc<dyn RunnerConnectHook>>,
        hold_max_quiet: Duration,
    ) -> Arc<Self> {
        Arc::new_cyclic(|me| Self {
            me: me.clone(),
            recovering: Mutex::new(Default::default()),
            host,
            db,
            slots: Mutex::new(HashMap::new()),
            senders: Mutex::new(HashMap::new()),
            events: broadcast::channel(EVENT_CHANNEL).0,
            tweak,
            connect_timeout: Duration::from_secs(10),
            on_connect,
            ready_timeout: READY_TIMEOUT,
            hold_max_quiet,
            image_drift: Mutex::new(HashMap::new()),
            last_use: Mutex::new(HashMap::new()),
            busy_log: Mutex::new(HashMap::new()),
            restoring: std::sync::atomic::AtomicBool::new(false),
            settle_ms: std::sync::atomic::AtomicU64::new(IMAGE_CHECK_SETTLE.as_millis() as u64),
            boots: Arc::default(),
            lifecycle: Mutex::new(HashMap::new()),
            request_handler: Arc::new(std::sync::OnceLock::new()),
        })
    }

    /// Set the handler of the runner requests. Call it once. A request that comes before it
    /// gets an `unavailable` error.
    pub fn set_request_handler(&self, handler: Arc<dyn RunnerRequestHandler>) {
        let _ = self.request_handler.set(handler);
    }

    fn lifecycle(&self, ws: WorkspaceId) -> Arc<RwLock<bool>> {
        self.lifecycle
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(ws)
            .or_default()
            .clone()
    }

    fn slot(&self, ws: WorkspaceId) -> Slot {
        self.slots
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(ws)
            .or_default()
            .clone()
    }

    /// The slot of a workspace, or `None` when the pool never made one. Unlike `slot`, it
    /// does not make a slot.
    fn peek_slot(&self, ws: WorkspaceId) -> Option<Slot> {
        self.slots
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&ws)
            .cloned()
    }

    /// Set the "restore is running" mark. The app sets it before the restore starts and
    /// clears it after the restore and the automatic continues. While it is set, the image
    /// check treats each runner as busy: the sessions that a stop of the server interrupted
    /// are not yet recorded as pending continues.
    pub fn set_restoring(&self, restoring: bool) {
        self.restoring
            .store(restoring, std::sync::atomic::Ordering::SeqCst);
    }

    fn client_config(&self, endpoint: &RunnerEndpoint) -> ClientConfig {
        let mut config = ClientConfig::new(endpoint.url.clone(), endpoint.token.clone());
        if let Some(tweak) = &self.tweak {
            tweak(&mut config);
        }
        config
    }

    /// Start the runner if needed and return a connected client.
    async fn client(&self, ws: WorkspaceId) -> Result<Client, RunnerError> {
        // Hold the lifecycle lock for reading, so a delete cannot run between the start of
        // the runner and the end of this call.
        let lifecycle = self.lifecycle(ws);
        let deleted = lifecycle.read().await;
        if *deleted {
            return Err(RunnerError::Unavailable(
                "the workspace is deleted".to_owned(),
            ));
        }
        let id = ws.to_string();
        let endpoint = self
            .host
            .ensure_running(&id)
            .await
            .map_err(|e| RunnerError::Unavailable(e.to_string()))?;
        self.host.record_activity(&id);
        // Still under the lifecycle read lock. The image check takes the write lock, so it sees
        // this time when it looks again.
        self.last_use
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(ws, Instant::now());
        self.attach(ws, endpoint).await
    }

    /// Use the connection of the endpoint. Make it if needed. Wait until it is connected and
    /// its connect hook has ended.
    async fn attach(
        &self,
        ws: WorkspaceId,
        endpoint: RunnerEndpoint,
    ) -> Result<Client, RunnerError> {
        let slot = self.slot(ws);
        let (client, gate) = {
            let mut guard = slot.lock().await;
            match guard.as_ref() {
                Some(entry) if entry.endpoint == endpoint => {
                    (entry.client.clone(), entry.gate.clone())
                }
                _ => {
                    if let Some(old) = guard.take() {
                        old.guards.clear();
                        tokio::spawn(async move { old.client.shutdown().await });
                    }
                    let (client, events) = Client::spawn(self.client_config(&endpoint));
                    let gate = Gate::new();
                    let guards = SessionGuards::new(self.host.clone(), ws.to_string());
                    tokio::spawn(pump(
                        ws,
                        events,
                        client.clone(),
                        gate.clone(),
                        guards.clone(),
                        self.hold_max_quiet,
                        self.events.clone(),
                        self.db.clone(),
                        self.host.clone(),
                        self.on_connect.clone(),
                        self.boots.clone(),
                        self.request_handler.clone(),
                        self.me.clone(),
                    ));
                    self.senders
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .insert(ws, client.clone());
                    *guard = Some(Entry {
                        client: client.clone(),
                        endpoint,
                        gate: gate.clone(),
                        guards,
                    });
                    (client, gate)
                }
            }
        };
        client
            .wait_connected(self.connect_timeout)
            .await
            .map_err(|_| RunnerError::Unavailable("cannot connect to the runner".to_owned()))?;
        // The state is `Connected` here. The generation is the one of this connection or a
        // newer one. The pump opens the gate for it when its connect hook has ended.
        // A reconnect can happen while we wait. Then wait for the push of the newer connection.
        for _ in 0..5 {
            let generation = client.generation();
            gate.wait(generation, self.ready_timeout).await;
            if client.generation() == generation {
                break;
            }
        }
        Ok(client)
    }

    /// The existing connection of a workspace. It never starts a runner.
    async fn existing(&self, ws: WorkspaceId) -> Result<Client, RunnerError> {
        let slot = self.slot(ws);
        let client = slot.lock().await.as_ref().map(|e| e.client.clone());
        let client = client.ok_or_else(|| {
            RunnerError::Unavailable("no connection to the runner of this workspace".to_owned())
        })?;
        match client.state() {
            ConnectionState::Connected { .. } => Ok(client),
            _ => Err(RunnerError::Unavailable(
                "the runner connection is down".to_owned(),
            )),
        }
    }

    /// Like `existing`. Also returns the activity guards of the connection.
    async fn existing_with_guards(
        &self,
        ws: WorkspaceId,
    ) -> Result<(Client, Arc<SessionGuards>), RunnerError> {
        let client = self.existing(ws).await?;
        let guards = self
            .slot(ws)
            .lock()
            .await
            .as_ref()
            .map(|e| e.guards.clone())
            .ok_or_else(|| RunnerError::Unavailable("the runner connection is gone".to_owned()))?;
        Ok((client, guards))
    }

    /// Close the connection of a workspace and mark its live sessions as stopped.
    /// Call it when the runner stops or goes away.
    pub async fn evict(&self, ws: WorkspaceId) {
        let slot = self.slot(ws);
        self.senders
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&ws);
        let mut reason = "restart";
        if let Some(entry) = slot.lock().await.take() {
            if let Some(cause) = entry.guards.stop_cause() {
                reason = cause;
            }
            entry.guards.clear();
            entry.client.shutdown().await;
        }
        // The runner process ends with its container. The terminals end with it.
        self.boots
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&ws);
        self.emit(RunnerEvent::RunnerStopped { workspace_id: ws });
        self.mark_stopped(&[ws.to_string()], reason).await;
    }

    /// Start a task that starts the dead container of a workspace again, with a back-off.
    /// One task runs for each workspace at most.
    fn spawn_recovery(&self, ws: WorkspaceId) {
        let Some(pool) = self.me.upgrade() else {
            return;
        };
        if !self
            .recovering
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(ws)
        {
            return;
        }
        tokio::spawn(async move {
            pool.recover_container(ws).await;
            pool.recovering
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&ws);
        });
    }

    /// Ask the host to start the container, wait, and ask again, until the host says that
    /// nothing is needed, the start works, or the pool does not hold a connection any more
    /// (an admin stop, an archive, a recreate and a delete evict it).
    async fn recover_container(&self, ws: WorkspaceId) {
        let backoff = self.host.recover_backoff();
        let mut attempt = 0usize;
        loop {
            let wait = backoff
                .get(attempt)
                .or(backoff.last())
                .copied()
                .unwrap_or(Duration::from_secs(2));
            tokio::time::sleep(wait).await;
            let lifecycle = self.lifecycle(ws);
            let deleted = lifecycle.read().await;
            // Check under the lifecycle lock: a recreate that ran while we waited has
            // evicted the connection, and it cannot change this until we drop the lock.
            if *deleted || self.slot(ws).lock().await.is_none() {
                return;
            }
            // The lifecycle lock excludes a recreate and a delete. A recreate that ran
            // while we waited evicted the connection, and the check above ended the task.
            let result = self.host.recover(&ws.to_string()).await;
            drop(deleted);
            match result {
                Ok(false) => return,
                Ok(true) => {
                    tracing::warn!(workspace = %ws, attempt, "the workspace container was dead; it is started again");
                    return;
                }
                Err(err) => {
                    tracing::warn!(workspace = %ws, attempt, %err, "cannot start the dead workspace container; it will be tried again");
                    attempt += 1;
                }
            }
        }
    }

    /// Start the runner of a workspace and do not connect. The `created` and `restored`
    /// hooks use it. It holds the lifecycle lock for reading, like a request.
    pub async fn start_runner(&self, ws: WorkspaceId) -> Result<(), RunnerError> {
        let lifecycle = self.lifecycle(ws);
        let deleted = lifecycle.read().await;
        if *deleted {
            return Err(RunnerError::Unavailable(
                "the workspace is deleted".to_owned(),
            ));
        }
        self.host
            .ensure_running(&ws.to_string())
            .await
            .map_err(|e| RunnerError::Unavailable(e.to_string()))?;
        Ok(())
    }

    /// True when a session of the workspace waits for its automatic continue.
    pub async fn has_pending_continue(&self, ws: WorkspaceId) -> bool {
        self.db
            .list_pending_continues(&ws.to_string())
            .await
            .map(|rows| !rows.is_empty())
            .unwrap_or(false)
    }

    /// Start the runner of a workspace and connect to it. A connected runner continues the
    /// turns that a restart stopped (design v8 section 4).
    pub async fn connect_runner(&self, ws: WorkspaceId) -> Result<(), RunnerError> {
        self.client(ws).await.map(|_| ())
    }

    /// Clear the deleted flag. Call it when the row delete failed after `remove_runner`.
    pub async fn allow_starts(&self, ws: WorkspaceId) {
        *self.lifecycle(ws).write().await = false;
    }

    /// Remove the runner of a workspace for a delete (the `deleted` hook).
    ///
    /// It waits for the requests that start the runner, and then blocks new ones. If the
    /// removal fails, the workspace stays and the requests work again.
    pub async fn remove_runner(&self, ws: WorkspaceId) -> Result<(), HostError> {
        let lifecycle = self.lifecycle(ws);
        let mut deleted = lifecycle.write().await;
        *deleted = true;
        if let Err(err) = self.host.remove(&ws.to_string()).await {
            *deleted = false;
            return Err(err);
        }
        self.evict(ws).await;
        Ok(())
    }

    /// Replace the runner container of a workspace (the `recreate` hook).
    ///
    /// It holds the lifecycle lock for writing, so a request cannot start or use the runner
    /// while the container is replaced. After that it closes the old connection and marks the
    /// live sessions `stopped`, because the new runner has none of them.
    pub async fn recreate_runner(&self, ws: WorkspaceId) -> Result<(), HostError> {
        let lifecycle = self.lifecycle(ws);
        let deleted = lifecycle.write().await;
        if *deleted {
            return Err(HostError("the workspace is deleted".to_owned()));
        }
        // Only after a success: if the stop failed, the old runner still works and keeps its
        // sessions. If the start failed, the next request starts the runner again.
        let guards = self.mark_own_stop(ws, "recreate").await;
        let result = self.host.recreate(&ws.to_string()).await;
        if result.is_ok() {
            self.evict(ws).await;
            self.set_drift(ws, None);
        } else if let Some(g) = guards {
            g.set_stop_cause(None);
        }
        drop(deleted);
        result
    }

    /// Mark the stop of the container as the server's own (a recreate). The caller holds the
    /// lifecycle lock. The result is the guards that carry the mark, to clear it later.
    async fn mark_own_stop(
        &self,
        ws: WorkspaceId,
        cause: &'static str,
    ) -> Option<Arc<SessionGuards>> {
        let slot = self.slot(ws);
        let guard = slot.lock().await;
        let guards = guard.as_ref().map(|e| e.guards.clone());
        if let Some(g) = &guards {
            g.set_stop_cause(Some(cause));
        }
        guards
    }

    fn set_drift(&self, ws: WorkspaceId, outdated: Option<bool>) {
        let mut map = self.image_drift.lock().unwrap_or_else(|e| e.into_inner());
        match outdated {
            Some(v) => map.insert(ws, v),
            None => map.remove(&ws),
        };
    }

    /// The result of the last image check of a workspace.
    pub fn image_drift(&self, ws: WorkspaceId) -> Option<bool> {
        self.image_drift
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&ws)
            .copied()
    }

    /// Why the runner of the workspace counts as busy, or `None` when it is idle. A runner
    /// works for a session or a terminal, or the pool cannot tell. "Cannot tell" is busy.
    /// These cases are busy:
    ///
    /// - a request got the client of the workspace a short time ago (a prompt can be on its way);
    /// - the server start has not ended its restore (`set_restoring`);
    /// - the connection is down, or it came up a short time ago (the resync of the sessions
    ///   may not be done, so the guards may be incomplete);
    /// - a guard is held, a session waits for its automatic continue, or the index has a
    ///   `running` or `waiting_ui` session, or the index cannot be read.
    ///
    /// No connection at all is not busy by itself. After a server restart the pool has no
    /// connection to an idle runner, and nothing makes one.
    ///
    /// The result is logged: each reason at `debug` level, and a change of the kind at `info`.
    async fn runner_busy(&self, ws: WorkspaceId) -> Option<BusyReason> {
        let reason = self.busy_reason(ws).await;
        self.log_busy(ws, reason.as_ref());
        reason
    }

    fn log_busy(&self, ws: WorkspaceId, reason: Option<&BusyReason>) {
        let kind = reason.map_or("idle", BusyReason::kind);
        let before = {
            let mut log = self.busy_log.lock().unwrap_or_else(|e| e.into_inner());
            log.insert(ws, kind)
        };
        match reason {
            Some(reason) => {
                tracing::debug!(workspace = %ws, kind, %reason, "the image check: the runner is busy");
                if before != Some(kind) {
                    tracing::info!(workspace = %ws, kind, %reason, "the busy reason of the runner changed");
                }
            }
            None => {
                tracing::debug!(workspace = %ws, "the image check: the runner is idle");
                if before.is_some_and(|b| b != "idle") {
                    tracing::info!(workspace = %ws, "the runner is not busy any more");
                }
            }
        }
    }

    async fn busy_reason(&self, ws: WorkspaceId) -> Option<BusyReason> {
        let settle =
            Duration::from_millis(self.settle_ms.load(std::sync::atomic::Ordering::SeqCst));
        let used = self
            .last_use
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&ws)
            .map(|t| t.elapsed())
            .filter(|ago| *ago < settle);
        if let Some(ago) = used {
            return Some(BusyReason::RecentUse { ago });
        }
        if self.restoring.load(std::sync::atomic::Ordering::SeqCst) {
            return Some(BusyReason::Restoring);
        }
        let entry = match self.peek_slot(ws) {
            Some(slot) => {
                let guard = slot.lock().await;
                guard.as_ref().map(|e| (e.client.clone(), e.guards.clone()))
            }
            None => None,
        };
        // No connection: after a server start the pool connects only to runners that have a
        // session that looks alive. Without a connection no prompt can run through this
        // server, so the index and the pending continues tell if the runner is needed.
        if let Some((client, guards)) = entry {
            if !matches!(client.state(), ConnectionState::Connected { .. }) {
                return Some(BusyReason::ConnectionDown);
            }
            match guards.connected_for() {
                None => return Some(BusyReason::ConnectionDown),
                Some(up) if up < settle => return Some(BusyReason::NewConnection { up }),
                Some(_) => {}
            }
            if let Some(holder) = guards.holder() {
                return Some(holder);
            }
        }
        // An error is busy: the pool cannot tell.
        match self.db.list_pending_continues(&ws.to_string()).await {
            Ok(rows) if !rows.is_empty() => return Some(BusyReason::PendingContinue),
            Ok(_) => {}
            Err(err) => {
                tracing::warn!(workspace = %ws, %err, "cannot read the pending continues for the image check");
                return Some(BusyReason::IndexError(err.to_string()));
            }
        }
        match self
            .db
            .list_sessions(SessionFilter {
                workspace_id: Some(ws.to_string()),
                archived: Some(false),
                ..Default::default()
            })
            .await
        {
            Ok(rows) => rows
                .iter()
                .find(|row| {
                    matches!(
                        row.status,
                        db::SessionStatus::Running | db::SessionStatus::WaitingUi
                    )
                })
                .map(|row| BusyReason::SessionStatus {
                    session: row.id.clone(),
                    status: row.status,
                }),
            Err(err) => {
                tracing::warn!(workspace = %ws, %err, "cannot read the sessions for the image check");
                Some(BusyReason::IndexError(err.to_string()))
            }
        }
    }

    /// The connection of a workspace, if the pool has one. It makes no slot.
    async fn peek_connection(&self, ws: WorkspaceId) -> Option<Client> {
        let slot = self.peek_slot(ws)?;
        slot.lock().await.as_ref().map(|e| e.client.clone())
    }

    /// Check the image of one runner. An idle runner with an old image is created again, like
    /// `recreate_runner` does. A busy one stays, and the result is kept for the workspace API
    /// (`image_drift`). A check that cannot tell does nothing.
    pub async fn check_image_drift(&self, ws: WorkspaceId) {
        self.check_image_drift_outcome(ws).await;
    }

    /// Like [`RunnerPool::check_image_drift`], and it tells what happened. The self-update uses
    /// the result to put an old image back when a new container does not get ready (WI-114).
    pub async fn check_image_drift_outcome(&self, ws: WorkspaceId) -> DriftOutcome {
        let id = ws.to_string();
        let Some(outdated) = self.host.runner_image_outdated(&id).await else {
            self.set_drift(ws, None);
            return DriftOutcome::Unknown;
        };
        if !outdated {
            self.set_drift(ws, Some(false));
            return DriftOutcome::Current;
        }
        if self.runner_busy(ws).await.is_some() {
            if self.image_drift(ws) != Some(true) {
                tracing::warn!(workspace = %ws,
                    "the runner uses an old image; it is busy, so it keeps running");
            }
            self.set_drift(ws, Some(true));
            return DriftOutcome::Busy;
        }
        // Take the lifecycle lock for writing, then check again: a prompt can have started
        // while we waited for the lock.
        let lifecycle = self.lifecycle(ws);
        let deleted = lifecycle.write().await;
        if *deleted
            || self.host.runner_image_outdated(&id).await != Some(true)
            || self.runner_busy(ws).await.is_some()
        {
            drop(deleted);
            self.set_drift(ws, Some(true));
            return DriftOutcome::Busy;
        }
        // A workspace with no connection must have a running container. Else a recreate
        // would start a stopped runner. The list is read under the lock.
        if self.peek_connection(ws).await.is_none()
            && !self.host.running_workspaces().await.contains(&id)
        {
            drop(deleted);
            return DriftOutcome::Unknown;
        }
        tracing::info!(workspace = %ws, "the runner uses an old image; it is created again");
        let guards = self.mark_own_stop(ws, "new_image").await;
        let outcome = match self.host.recreate(&id).await {
            Ok(()) => {
                self.evict(ws).await;
                self.set_drift(ws, None);
                DriftOutcome::Recreated
            }
            Err(err) => {
                if let Some(g) = guards {
                    g.set_stop_cause(None);
                }
                tracing::warn!(workspace = %ws, %err, "cannot create the runner again");
                self.set_drift(ws, Some(true));
                DriftOutcome::Failed(err.to_string())
            }
        };
        drop(deleted);
        outcome
    }

    /// Check the image of every runner with a connection, and of every runner that runs
    /// without one (after a server restart the pool has no connection to an idle runner).
    pub async fn check_image_drift_all(&self) {
        let mut workspaces: Vec<WorkspaceId> = self
            .slots
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .copied()
            .collect();
        for id in self.host.running_workspaces().await {
            if let Ok(ws) = id.parse::<WorkspaceId>()
                && !workspaces.contains(&ws)
            {
                workspaces.push(ws);
            }
        }
        for ws in workspaces {
            self.check_image_drift(ws).await;
        }
    }

    /// Run `check_image_drift_all` every `every`. The first check comes after one period, so
    /// the states of the sessions are known again after a server start.
    pub fn spawn_image_check(self: &Arc<Self>, every: Duration) -> tokio::task::JoinHandle<()> {
        self.settle_ms.store(
            every.min(IMAGE_CHECK_SETTLE).as_millis() as u64,
            std::sync::atomic::Ordering::SeqCst,
        );
        let pool = Arc::downgrade(self);
        tokio::spawn(async move {
            let mut tick = tokio::time::interval_at(tokio::time::Instant::now() + every, every);
            loop {
                tick.tick().await;
                let Some(pool) = pool.upgrade() else { return };
                pool.check_image_drift_all().await;
            }
        })
    }

    /// The host stopped the runner of a workspace (the idle timer). Drop the connection and
    /// mark the live sessions `stopped`. A request can have started the runner again at once.
    /// Then the connection works, and the pool keeps it.
    pub async fn runner_stopped(&self, ws: WorkspaceId) {
        let slot = self.slot(ws);
        let mut guard = slot.lock().await;
        let Some(entry) = guard.as_ref() else {
            return;
        };
        // The client sees the closed socket a moment after the stop. Wait for it.
        let mut state = entry.client.watch_state();
        let down = tokio::time::timeout(Duration::from_secs(2), async {
            state
                .wait_for(|s| !matches!(s, ConnectionState::Connected { .. }))
                .await
                .is_ok()
        })
        .await;
        if !matches!(down, Ok(true)) {
            return;
        }
        let Some(entry) = guard.take() else {
            return;
        };
        self.senders
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&ws);
        // Read the sessions while we hold the slot lock. A request that starts the runner
        // again needs this lock. So no session of the new connection is in the list.
        let rows = self.live_sessions(&ws.to_string()).await;
        drop(guard);
        entry.guards.clear();
        entry.client.shutdown().await;
        for row in &rows {
            self.set_stopped_if_unchanged(row, "restart").await;
        }
    }

    async fn live_sessions(&self, workspace_id: &str) -> Vec<db::Session> {
        match self
            .db
            .list_sessions(SessionFilter {
                workspace_id: Some(workspace_id.to_owned()),
                archived: Some(false),
                ..Default::default()
            })
            .await
        {
            Ok(rows) => rows.into_iter().filter(|r| is_live(r.status)).collect(),
            Err(err) => {
                tracing::error!(%err, workspace = %workspace_id, "cannot list sessions");
                Vec::new()
            }
        }
    }

    /// Set the sessions of the workspaces to `stopped` when they look alive.
    /// A session of a workspace with no running runner has no pi process.
    async fn mark_stopped(&self, workspace_ids: &[String], reason: &str) {
        for id in workspace_ids {
            let rows = match self
                .db
                .list_sessions(SessionFilter {
                    workspace_id: Some(id.clone()),
                    archived: Some(false),
                    ..Default::default()
                })
                .await
            {
                Ok(rows) => rows,
                Err(err) => {
                    tracing::error!(%err, workspace = %id, "cannot list sessions");
                    continue;
                }
            };
            for row in rows.iter().filter(|r| is_live(r.status)) {
                self.set_stopped(row, reason).await;
            }
        }
    }

    /// Like `set_stopped`, but only when the row is still as the caller read it.
    /// A request can have changed the session since then.
    async fn set_stopped_if_unchanged(&self, seen: &db::Session, reason: &str) {
        match self.db.get_session(&seen.id).await {
            Ok(Some(now))
                if now.status == seen.status && now.last_activity_at == seen.last_activity_at =>
            {
                self.set_stopped(&now, reason).await;
            }
            Ok(_) => {}
            Err(err) => tracing::error!(%err, session = %seen.id, "cannot read a session"),
        }
    }

    /// Write `stopped` to the index and tell the app, so that clients see it.
    ///
    /// A session that worked (`running` or `waiting_ui`) lost its turn. The loss goes to the
    /// row in the same step (`reason`, see `Db::record_interruption`). The app then continues
    /// the turn when the setting allows it.
    async fn set_stopped(&self, row: &db::Session, reason: &str) {
        match self.db.record_interruption(&row.id, reason).await {
            Ok(Some(_)) => {}
            Ok(None) => {
                let update = UpdateSession {
                    status: Some(db::SessionStatus::Stopped),
                    ..Default::default()
                };
                if let Err(err) = self.db.update_session(&row.id, update).await {
                    tracing::error!(%err, session = %row.id, "cannot mark a session as stopped");
                    return;
                }
            }
            Err(err) => {
                tracing::error!(%err, session = %row.id, "cannot mark a session as stopped");
                return;
            }
        }
        if let (Ok(ws), Ok(session)) = (
            row.workspace_id.parse::<WorkspaceId>(),
            row.id.parse::<SessionId>(),
        ) {
            self.emit(stopped_state(ws, session));
        }
    }

    /// Bring the connections and the `sessions` index in step after a server start.
    ///
    /// - `running` are the workspaces whose runner runs. The pool connects to each one and
    ///   tracks the sessions that look alive. The client resyncs them. A session that the
    ///   runner does not know becomes `stopped`.
    /// - A live-looking session of any other workspace has no pi process. It becomes `stopped`.
    pub async fn restore(&self, running: &[String]) {
        let all = match self
            .db
            .list_sessions(SessionFilter {
                archived: Some(false),
                ..Default::default()
            })
            .await
        {
            Ok(rows) => rows,
            Err(err) => {
                tracing::error!(%err, "cannot list sessions at start");
                return;
            }
        };
        let mut by_workspace: HashMap<String, Vec<db::Session>> = HashMap::new();
        for row in all.into_iter().filter(|r| is_live(r.status)) {
            by_workspace
                .entry(row.workspace_id.clone())
                .or_default()
                .push(row);
        }
        for (workspace_id, rows) in by_workspace {
            if !running.contains(&workspace_id) {
                for row in &rows {
                    self.set_stopped_if_unchanged(row, "restart").await;
                }
                continue;
            }
            let Ok(ws) = workspace_id.parse::<WorkspaceId>() else {
                continue;
            };
            let client = match self.client(ws).await {
                Ok(client) => client,
                Err(err) => {
                    tracing::warn!(workspace = %workspace_id, %err, "cannot connect at start");
                    for row in &rows {
                        self.set_stopped_if_unchanged(row, "restart").await;
                    }
                    continue;
                }
            };
            for row in &rows {
                let Ok(sid) = row.id.parse::<SessionId>() else {
                    continue;
                };
                // Ask for events in the future. The runner answers with a gap and its newest
                // `seq` at once, or with `unknown_session`. So the client starts after the
                // newest event, and no old event goes out as a live event.
                match client.replay(sid, u64::MAX, None).await {
                    Ok(replayed) => {
                        client.track_session_in(sid, replayed.last_seq, replayed.epoch);
                        // The runner knows the session. If the index says that it works, hold
                        // the runner. The next state event of the session corrects a stale row.
                        if matches!(
                            row.status,
                            db::SessionStatus::Running | db::SessionStatus::WaitingUi
                        ) {
                            self.hold_session(ws, sid).await;
                        }
                    }
                    Err(ClientError::Remote { code, .. }) if code == "unknown_session" => {
                        self.set_stopped_if_unchanged(row, "unknown_session").await;
                    }
                    Err(err) => {
                        tracing::warn!(session = %row.id, %err, "cannot check a session at start");
                    }
                }
            }
        }
    }

    /// Hold the runner of a workspace for a session that works. It needs a connection.
    async fn hold_session(&self, ws: WorkspaceId, session: SessionId) {
        let guards = self
            .slot(ws)
            .lock()
            .await
            .as_ref()
            .map(|entry| entry.guards.clone());
        if let Some(guards) = guards {
            guards.set(session, true);
        }
    }

    /// Close all connections. The runners keep running.
    pub async fn shutdown(&self) {
        let slots: Vec<Slot> = self
            .slots
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .cloned()
            .collect();
        for slot in slots {
            if let Some(entry) = slot.lock().await.take() {
                entry.guards.clear();
                entry.client.shutdown().await;
            }
        }
    }

    fn emit(&self, event: RunnerEvent) {
        let _ = self.events.send(event);
    }
}

fn is_live(status: db::SessionStatus) -> bool {
    use db::SessionStatus::*;
    matches!(status, Idle | Running | WaitingUi)
}

/// Read the events of one connection until the client ends.
///
/// A `Connected` event starts the connect hook in a new task. The task opens the gate of the
/// connection when the hook ends. The pump goes on at once, because the hook needs the
/// connection to answer, and a full event queue would block it.
#[allow(clippy::too_many_arguments)]
async fn pump(
    ws: WorkspaceId,
    mut events: mpsc::Receiver<ClientEvent>,
    client: Client,
    gate: Arc<Gate>,
    guards: Arc<SessionGuards>,
    hold_max_quiet: Duration,
    out: broadcast::Sender<RunnerEvent>,
    db: Db,
    host: Arc<dyn WorkspaceHost>,
    hook: Option<Arc<dyn RunnerConnectHook>>,
    boots: Arc<Mutex<HashMap<WorkspaceId, String>>>,
    handler: Arc<std::sync::OnceLock<Arc<dyn RunnerRequestHandler>>>,
    pool: std::sync::Weak<RunnerPool>,
) {
    let mut connects = 0u64;
    let mut last_write: HashMap<SessionId, Instant> = HashMap::new();
    let workspace = ws.to_string();
    let mut sweep = tokio::time::interval(
        (hold_max_quiet / 4).clamp(Duration::from_millis(10), Duration::from_secs(60)),
    );
    loop {
        let event = tokio::select! {
            event = events.recv() => match event {
                Some(event) => event,
                None => break,
            },
            _ = sweep.tick() => {
                guards.sweep(hold_max_quiet);
                continue;
            }
        };
        let live = match event {
            ClientEvent::Connected {
                runner_version,
                boot_id,
                build,
            } => {
                tracing::info!(
                    workspace = %ws,
                    runner_version,
                    build = build.as_deref().unwrap_or("unknown"),
                    "runner connected"
                );
                // The client sends one `Connected` event for each connection, and it counts
                // them in `generation()`. So the nth event is the generation n.
                connects += 1;
                guards.set_connected(true);
                let generation = connects;
                match hook.clone() {
                    Some(hook) => {
                        let runner = Arc::new(HookRunner {
                            client: client.clone(),
                            events: out.clone(),
                        });
                        let gate = gate.clone();
                        tokio::spawn(async move {
                            hook.connected(ws, runner).await;
                            gate.open(generation);
                        });
                    }
                    None => gate.open(generation),
                }
                // A new boot ID means a new runner process: its terminals are gone.
                let restarted = match boot_id {
                    Some(new) => boots
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .insert(ws, new.clone())
                        .is_some_and(|old| old != new),
                    None => false,
                };
                Some(RunnerEvent::RunnerConnected {
                    workspace_id: ws,
                    restarted,
                })
            }
            ClientEvent::Disconnected => {
                tracing::warn!(workspace = %ws, "runner connection lost");
                if let Some(handler) = handler.get() {
                    handler.runner_disconnected(ws);
                }
                // A session can end while the connection is down, and its "idle" event is
                // lost. So release all guards. The next state event holds the runner again.
                guards.clear();
                guards.set_connected(false);
                // The container can be dead (an out-of-memory kill, `docker kill`). Docker
                // does not always start it again.
                if let Some(pool) = pool.upgrade() {
                    pool.spawn_recovery(ws);
                }
                None
            }
            ClientEvent::SessionEvent {
                session_id,
                epoch,
                seq,
                event,
                ..
            } => {
                host.record_activity(&workspace);
                guards.touch(session_id);
                let due = last_write
                    .get(&session_id)
                    .is_none_or(|t| t.elapsed() >= ACTIVITY_WRITE_EVERY);
                if due {
                    last_write.insert(session_id, Instant::now());
                    let update = UpdateSession {
                        last_activity_at: Some(db::now()),
                        ..Default::default()
                    };
                    if let Err(err) = db.update_session(&session_id.to_string(), update).await {
                        tracing::debug!(%err, "cannot write the last activity");
                    }
                }
                Some(RunnerEvent::SessionEvent {
                    workspace_id: ws,
                    session_id,
                    epoch,
                    seq,
                    event,
                })
            }
            ClientEvent::SessionState {
                session_id,
                status,
                process_alive,
                last_seq,
                ..
            } => {
                // A running session holds its runner. The idle timer must not stop the runner
                // during a long tool call that sends no event.
                guards.set(session_id, process_alive && holds_runner(status));
                // The server stops the container itself: the loss is a restart with a cause.
                if !process_alive
                    && matches!(status, SessionStatus::Stopped | SessionStatus::Error)
                    && let Some(cause) = guards.stop_cause()
                {
                    match db.record_interruption(&session_id.to_string(), cause).await {
                        Ok(Some(_)) => {
                            tracing::info!(session = %session_id, cause, "the session stopped with the container")
                        }
                        Ok(None) => {}
                        Err(err) => tracing::error!(%err, "cannot record an interruption"),
                    }
                }
                Some(RunnerEvent::SessionState {
                    workspace_id: ws,
                    session_id,
                    status,
                    process_alive,
                    last_seq,
                })
            }
            ClientEvent::UiRequest {
                session_id,
                request,
            } => {
                host.record_activity(&workspace);
                guards.touch(session_id);
                Some(RunnerEvent::UiRequest {
                    workspace_id: ws,
                    session_id,
                    request,
                })
            }
            ClientEvent::Gap {
                session_id,
                last_seq,
                ..
            } => {
                // Events are lost. Tell the subscribers. They resync and reload the entries.
                tracing::warn!(workspace = %ws, session = %session_id, last_seq, "runner buffer gap");
                Some(RunnerEvent::Gap {
                    workspace_id: ws,
                    session_id,
                })
            }
            ClientEvent::TerminalOutput {
                terminal_id,
                offset,
                data,
            } => {
                host.record_activity(&workspace);
                guards.touch_terminal(terminal_id);
                Some(RunnerEvent::TerminalOutput {
                    workspace_id: ws,
                    terminal_id,
                    offset,
                    data,
                })
            }
            ClientEvent::TerminalResized {
                terminal_id,
                offset,
                cols,
                rows,
            } => Some(RunnerEvent::TerminalResized {
                workspace_id: ws,
                terminal_id,
                offset,
                cols,
                rows,
            }),
            ClientEvent::TerminalExited {
                terminal_id,
                code,
                reason,
            } => {
                guards.set_terminal(terminal_id, false);
                Some(RunnerEvent::TerminalExited {
                    workspace_id: ws,
                    terminal_id,
                    code,
                    reason,
                })
            }
            ClientEvent::SessionUnknown { session_id } => {
                // The runner restarted. No pi process runs for this session.
                tracing::warn!(workspace = %ws, session = %session_id, "runner does not know the session");
                guards.set(session_id, false);
                // A turn that worked is lost: write the loss and `stopped` in one step.
                if let Err(err) = db
                    .record_interruption(&session_id.to_string(), "unknown_session")
                    .await
                {
                    tracing::error!(%err, "cannot record an interruption");
                }
                // The clients that follow the session must load the entries again. Send the
                // gap after the row is written, so that the reload sees the new status.
                let _ = out.send(RunnerEvent::Gap {
                    workspace_id: ws,
                    session_id,
                });
                Some(stopped_state(ws, session_id))
            }
            ClientEvent::Error { code, message } => {
                tracing::warn!(workspace = %ws, code, message, "runner error");
                None
            }
            ClientEvent::Request { rid, body } => {
                // The handler can call this runner (`start_session`). Run it in its own task.
                // The pump goes on and the connection reader never waits for the handler.
                let client = client.clone();
                let handler = handler.get().cloned();
                if let Some(handler) = &handler {
                    // In the order of the frames: the bundle chunks come next.
                    handler.request_begin(ws, &body);
                }
                let exec_id = match &body {
                    RunnerRequest::ExecStart { exec_id, .. } => Some(exec_id.clone()),
                    _ => None,
                };
                tokio::spawn(async move {
                    let result = match &handler {
                        Some(handler) => handler.handle(ws, body).await,
                        None => RunnerResponse::Error {
                            code: "unavailable".to_owned(),
                            message: "the server cannot handle runner requests yet".to_owned(),
                        },
                    };
                    client.respond(rid, result);
                    if let (Some(handler), Some(exec_id)) = (&handler, exec_id) {
                        handler.exec_responded(ws, &exec_id);
                    }
                });
                None
            }
            ClientEvent::ExecBundleChunk {
                exec_id,
                index,
                data,
            } => {
                if let Some(handler) = handler.get() {
                    handler.exec_chunk(ws, exec_id, index, data);
                }
                None
            }
            ClientEvent::ExecCancel { exec_id } => {
                if let Some(handler) = handler.get() {
                    handler.exec_cancel(ws, exec_id);
                }
                None
            }
        };
        if let Some(live) = live {
            let _ = out.send(live);
        }
    }
    // The connection ended (evict, stop, shutdown). No session holds the runner any more.
    guards.clear();
}

fn stopped_state(ws: WorkspaceId, session_id: SessionId) -> RunnerEvent {
    RunnerEvent::SessionState {
        workspace_id: ws,
        session_id,
        status: SessionStatus::Stopped,
        process_alive: false,
        last_seq: 0,
    }
}

#[async_trait]
impl RunnerClient for RunnerPool {
    fn runner_image_outdated(&self, workspace: WorkspaceId) -> Option<bool> {
        self.image_drift(workspace)
    }

    fn data_place(&self, workspace: WorkspaceId) -> Option<perry_protocol::DataPlace> {
        self.host.data_place(&workspace.to_string())
    }

    async fn start_session(
        &self,
        workspace: WorkspaceId,
        request: StartSession,
    ) -> Result<SessionStarted, RunnerError> {
        let client = self.client(workspace).await?;
        let started = client
            .start_session(
                request.session_id,
                perry_runner::client::StartSession {
                    session_id: Some(request.session_id),
                    cwd: request.cwd,
                    pi_session_file: request.pi_session_file,
                    model: request.model,
                    env: request.env,
                    delegate: request.delegate,
                    fork_from: request.fork_from,
                    side_chat_of: request.side_chat_of,
                },
            )
            .await
            .map_err(map_err)?;
        Ok(SessionStarted {
            pi_session_id: started.pi_session_id,
            pi_session_file: started.pi_session_file,
            epoch: started.epoch,
            last_seq: started.last_seq,
            fork_entry_id: started.fork_entry_id,
        })
    }

    async fn stop_session(
        &self,
        workspace: WorkspaceId,
        session: SessionId,
    ) -> Result<(), RunnerError> {
        self.existing(workspace)
            .await?
            .stop_session(session)
            .await
            .map_err(map_err)
    }

    async fn rpc(
        &self,
        workspace: WorkspaceId,
        session: SessionId,
        command: Value,
    ) -> Result<Value, RunnerError> {
        let client = self.client(workspace).await?;
        match client.rpc(session, command).await {
            Ok(response) => Ok(response),
            Err(err) => {
                let err = map_err(err);
                if let RunnerError::Rejected { code, .. } = &err
                    && code == "unknown_session"
                {
                    // The runner forgot the session. Fix the index, so that the next call
                    // starts the session again from its pi session file.
                    self.emit(stopped_state(workspace, session));
                }
                Err(err)
            }
        }
    }

    async fn rpc_marked(
        &self,
        workspace: WorkspaceId,
        session: SessionId,
        command: Value,
    ) -> Result<(Value, Watermark), RunnerError> {
        let client = self.client(workspace).await?;
        match client.rpc_marked(session, command).await {
            Ok((response, mark)) => Ok((
                response,
                Watermark {
                    epoch: mark.epoch,
                    last_seq: mark.last_seq,
                    queue: mark.queue,
                },
            )),
            Err(err) => {
                let err = map_err(err);
                if let RunnerError::Rejected { code, .. } = &err
                    && code == "unknown_session"
                {
                    self.emit(stopped_state(workspace, session));
                }
                Err(err)
            }
        }
    }

    async fn terminal_open(
        &self,
        workspace: WorkspaceId,
        request: TerminalOpen,
    ) -> Result<(), RunnerError> {
        let client = self.client(workspace).await?;
        client
            .terminal_open_with(
                request.terminal_id,
                request.session_id,
                request.cwd,
                request.cols,
                request.rows,
                perry_runner::client::TerminalOpenMeta {
                    title: request.title,
                    created_by: request.created_by,
                    created_at: request.created_at,
                },
            )
            .await
            .map_err(map_err)
    }

    async fn terminal_list(
        &self,
        workspace: WorkspaceId,
    ) -> Result<Vec<perry_protocol::Terminal>, RunnerError> {
        // A list never starts a runner. A stopped runner has no terminals.
        self.existing(workspace)
            .await?
            .terminal_list()
            .await
            .map_err(map_err)
    }

    async fn terminal_input(
        &self,
        workspace: WorkspaceId,
        terminal: TerminalId,
        data: Vec<u8>,
    ) -> Result<(), RunnerError> {
        self.existing(workspace)
            .await?
            .terminal_input(terminal, &data)
            .map_err(map_err)
    }

    async fn terminal_resize(
        &self,
        workspace: WorkspaceId,
        terminal: TerminalId,
        cols: u16,
        rows: u16,
    ) -> Result<(), RunnerError> {
        self.existing(workspace)
            .await?
            .terminal_resize(terminal, cols, rows)
            .map_err(map_err)
    }

    async fn terminal_close(
        &self,
        workspace: WorkspaceId,
        terminal: TerminalId,
    ) -> Result<(), RunnerError> {
        // A close never starts a runner. A stopped runner has no terminals.
        self.existing(workspace)
            .await?
            .terminal_close(terminal)
            .await
            .map_err(map_err)
    }

    async fn terminal_subscribe(
        &self,
        workspace: WorkspaceId,
        terminal: TerminalId,
    ) -> Result<TerminalReplay, RunnerError> {
        let (client, guards) = self.existing_with_guards(workspace).await?;
        // A watched terminal holds the runner, like a running session. Take the guard before
        // the call: the exit event of the terminal can come before this call returns, and
        // the pump then releases the guard. A guard set after that event would stay.
        let fresh = guards.hold_terminal(terminal);
        let replay = match client.terminal_subscribe(terminal).await {
            Ok(replay) => replay,
            Err(err) => {
                // Another watcher can hold the guard already. Keep it for that watcher.
                if fresh {
                    guards.set_terminal(terminal, false);
                }
                return Err(map_err(err));
            }
        };
        Ok(TerminalReplay {
            offset: replay.offset,
            data: replay.data,
            start_size: replay.start_size,
            resizes: replay.resizes,
        })
    }

    async fn terminal_unsubscribe(
        &self,
        workspace: WorkspaceId,
        terminal: TerminalId,
    ) -> Result<(), RunnerError> {
        let (client, guards) = self.existing_with_guards(workspace).await?;
        guards.set_terminal(terminal, false);
        client.terminal_unsubscribe(terminal).await.map_err(map_err)
    }

    async fn remove_session(
        &self,
        workspace: WorkspaceId,
        session: SessionId,
    ) -> Result<(), RunnerError> {
        // A removal never starts a runner. Without a connection the runner has no state
        // that we can reach (a stopped container has no process).
        self.existing(workspace)
            .await?
            .remove_session(session)
            .await
            .map_err(map_err)
    }

    async fn ui_response(
        &self,
        workspace: WorkspaceId,
        session: SessionId,
        request_id: &str,
        response: UiResponse,
    ) -> Result<(), RunnerError> {
        self.existing(workspace)
            .await?
            .ui_response(session, request_id, response)
            .await
            .map_err(map_err)
    }

    async fn resync(
        &self,
        workspace: WorkspaceId,
        session: SessionId,
        since_seq: u64,
        epoch: Option<String>,
    ) -> Result<ResyncOutcome, RunnerError> {
        // A `seq` without an epoch cannot be trusted: the runner may have restarted. Ask for
        // a seq in the future. The runner answers with a gap, its epoch and its newest `seq`.
        let since_seq = if epoch.is_none() && since_seq > 0 {
            u64::MAX
        } else {
            since_seq
        };
        let replayed = self
            .existing(workspace)
            .await?
            .replay(session, since_seq, epoch)
            .await
            .map_err(map_err)?;
        let events = if replayed.status == ResyncStatus::Gap {
            Vec::new()
        } else {
            replayed
                .events
                .into_iter()
                .map(|(seq, event)| ReplayedEvent { seq, event })
                .collect()
        };
        Ok(ResyncOutcome {
            events,
            status: replayed.status,
            last_seq: replayed.last_seq,
            epoch: replayed.epoch,
        })
    }

    async fn git(&self, workspace: WorkspaceId, op: GitOp) -> Result<GitResult, RunnerError> {
        self.client(workspace).await?.git(op).await.map_err(map_err)
    }

    async fn fs(
        &self,
        workspace: WorkspaceId,
        cwd: String,
        op: FsOp,
    ) -> Result<FsResult, RunnerError> {
        self.client(workspace)
            .await?
            .fs(cwd, op)
            .await
            .map_err(map_err)
    }

    async fn chat_dir(
        &self,
        workspace: WorkspaceId,
        op: perry_protocol::runner::ChatDirOp,
    ) -> Result<(), RunnerError> {
        self.client(workspace)
            .await?
            .chat_dir(op)
            .await
            .map_err(map_err)
    }

    async fn attachment(
        &self,
        workspace: WorkspaceId,
        op: perry_protocol::runner::AttachmentOp,
    ) -> Result<(), RunnerError> {
        self.client(workspace)
            .await?
            .attachment(op)
            .await
            .map_err(map_err)
    }

    async fn import_session(
        &self,
        workspace: WorkspaceId,
        op: perry_protocol::runner::ImportOp,
    ) -> Result<Option<crate::api::runner::SessionImported>, RunnerError> {
        Ok(self
            .client(workspace)
            .await?
            .import_session(op)
            .await
            .map_err(map_err)?
            .map(
                |(pi_session_id, pi_session_file)| crate::api::runner::SessionImported {
                    pi_session_id,
                    pi_session_file,
                },
            ))
    }

    async fn commands(
        &self,
        workspace: WorkspaceId,
        cwd: String,
    ) -> Result<Vec<perry_protocol::SlashCommand>, RunnerError> {
        self.client(workspace)
            .await?
            .commands(cwd)
            .await
            .map_err(map_err)
    }

    async fn extensions(
        &self,
        workspace: WorkspaceId,
        cwd: String,
    ) -> Result<perry_protocol::ExtensionsInfo, RunnerError> {
        self.client(workspace)
            .await?
            .extensions(cwd)
            .await
            .map_err(map_err)
    }

    async fn read_export(
        &self,
        workspace: WorkspaceId,
        session: SessionId,
    ) -> Result<String, RunnerError> {
        self.client(workspace)
            .await?
            .read_export(session)
            .await
            .map_err(map_err)
    }

    async fn read_thread_file(
        &self,
        workspace: WorkspaceId,
        file: String,
        status: String,
        before: Option<usize>,
        limit: Option<usize>,
        max_chars_per_item: Option<usize>,
    ) -> Result<serde_json::Value, RunnerError> {
        self.client(workspace)
            .await?
            .read_thread_file(file, status, before, limit, max_chars_per_item)
            .await
            .map_err(map_err)
    }

    async fn search_thread_files(
        &self,
        workspace: WorkspaceId,
        query: String,
        files: Vec<perry_protocol::runner::SearchFile>,
        limit: u32,
    ) -> Result<(Vec<perry_protocol::runner::ThreadFileHit>, bool), RunnerError> {
        self.client(workspace)
            .await?
            .search_thread_files(query, files, limit)
            .await
            .map_err(map_err)
    }

    async fn read_workspace_files(
        &self,
        workspace: WorkspaceId,
        root: String,
        path: String,
        query: Option<String>,
        offset: Option<usize>,
        limit: Option<usize>,
    ) -> Result<serde_json::Value, RunnerError> {
        self.client(workspace)
            .await?
            .read_workspace_files(root, path, query, offset, limit)
            .await
            .map_err(map_err)
    }

    async fn fork_session(
        &self,
        workspace: WorkspaceId,
        request: crate::api::runner::ForkSession,
    ) -> Result<crate::api::runner::SessionForked, RunnerError> {
        let forked = self
            .client(workspace)
            .await?
            .fork_session(
                request.session_id,
                perry_runner::client::ForkSession {
                    cwd: request.cwd,
                    parent_pi_session_file: request.parent_pi_session_file,
                    entry_id: request.entry_id,
                    model: request.model,
                    env: request.env,
                },
            )
            .await
            .map_err(map_err)?;
        Ok(crate::api::runner::SessionForked {
            pi_session_id: forked.pi_session_id,
            pi_session_file: forked.pi_session_file,
            text: forked.text,
        })
    }

    async fn reload_session(
        &self,
        workspace: WorkspaceId,
        session: SessionId,
    ) -> Result<(), RunnerError> {
        self.client(workspace)
            .await?
            .reload_session(session)
            .await
            .map_err(map_err)
    }

    async fn models(
        &self,
        workspace: WorkspaceId,
        cwd: String,
    ) -> Result<Vec<perry_protocol::ModelInfo>, RunnerError> {
        self.client(workspace)
            .await?
            .models(cwd)
            .await
            .map_err(map_err)
    }

    fn exec_send(&self, workspace: WorkspaceId, msg: ServerToRunner) -> bool {
        let client = self
            .senders
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&workspace)
            .cloned();
        client.is_some_and(|client| client.send(msg))
    }

    async fn executor_sync(
        &self,
        workspace: WorkspaceId,
        session: SessionId,
        executor: perry_protocol::ExecutorId,
        timeout: Duration,
    ) -> Result<(), RunnerError> {
        // Never start a runner for this: the session has a runner when a terminal opens.
        self.existing(workspace)
            .await?
            .executor_sync(session, executor, timeout)
            .await
            .map_err(map_err)
    }

    async fn pi_schemas(
        &self,
        workspace: WorkspaceId,
    ) -> Result<perry_protocol::runner::PiSchemas, RunnerError> {
        self.client(workspace)
            .await?
            .pi_schemas()
            .await
            .map_err(map_err)
    }

    async fn list_provider_models(
        &self,
        workspace: WorkspaceId,
        base_url: String,
        api_key: Option<String>,
    ) -> Result<Vec<String>, RunnerError> {
        self.client(workspace)
            .await?
            .list_provider_models(base_url, api_key)
            .await
            .map_err(map_err)
    }

    async fn write_layers(
        &self,
        workspace: WorkspaceId,
        files: Vec<LayerFile>,
    ) -> Result<(), RunnerError> {
        self.client(workspace)
            .await?
            .write_layers(files)
            .await
            .map_err(map_err)
    }

    async fn sync_config(
        &self,
        workspace: WorkspaceId,
        layers: Vec<LayerFile>,
        secrets: RunnerSecrets,
        env: Option<std::collections::BTreeMap<String, String>>,
    ) -> Result<(), RunnerError> {
        // A config write must not start a runner. The connect hook pushes the state later.
        self.existing(workspace)
            .await?
            .sync_config(layers, secrets, env)
            .await
            .map_err(map_err)
    }

    async fn set_ssh_keys(
        &self,
        workspace: WorkspaceId,
        keys: Vec<perry_protocol::runner::RunnerSshKey>,
    ) -> Result<(), RunnerError> {
        self.existing(workspace)
            .await?
            .set_ssh_keys(keys, crate::ssh_keys::unlock_ttl_secs())
            .await
            .map_err(map_err)
    }

    async fn set_session_ssh_keys(
        &self,
        workspace: WorkspaceId,
        session: SessionId,
        keys: Vec<perry_protocol::runner::RunnerSshKey>,
    ) -> Result<(), RunnerError> {
        // A session of a runner that is not running has no agent: do not start a runner.
        self.existing(workspace)
            .await?
            .set_session_ssh_keys(session, keys)
            .await
            .map_err(map_err)
    }

    async fn sync_dotfiles(
        &self,
        workspace: WorkspaceId,
        files: Vec<perry_protocol::dotfiles::DotfileEntry>,
    ) -> Result<(), RunnerError> {
        // Like `sync_config`: a dotfile write must not start a runner.
        self.existing(workspace)
            .await?
            .sync_dotfiles(files)
            .await
            .map_err(map_err)
    }

    fn events(&self) -> broadcast::Receiver<RunnerEvent> {
        self.events.subscribe()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    /// A host that counts its live guards.
    #[derive(Default)]
    struct CountingHost {
        live: Arc<AtomicUsize>,
    }

    struct Held(Arc<AtomicUsize>);
    impl Drop for Held {
        fn drop(&mut self) {
            self.0.fetch_sub(1, Ordering::SeqCst);
        }
    }

    #[async_trait]
    impl WorkspaceHost for CountingHost {
        async fn ensure_running(&self, _: &str) -> Result<RunnerEndpoint, HostError> {
            Err(HostError("not used".into()))
        }
        async fn stop(&self, _: &str) -> Result<(), HostError> {
            Ok(())
        }
        async fn remove(&self, _: &str) -> Result<(), HostError> {
            Ok(())
        }
        async fn startup(&self) -> Result<Vec<String>, HostError> {
            Ok(Vec::new())
        }
        fn activity_guard(&self, _: &str) -> Option<Box<dyn std::any::Any + Send + Sync>> {
            self.live.fetch_add(1, Ordering::SeqCst);
            Some(Box::new(Held(self.live.clone())))
        }
    }

    fn guards() -> (Arc<SessionGuards>, Arc<AtomicUsize>) {
        let host = CountingHost::default();
        let live = host.live.clone();
        (SessionGuards::new(Arc::new(host), "ws".to_owned()), live)
    }

    fn sid() -> SessionId {
        uuid::Uuid::now_v7().to_string().parse().unwrap()
    }

    #[test]
    fn a_running_session_holds_one_guard_until_it_is_released() {
        let (g, live) = guards();
        let s = sid();
        g.set(s, true);
        g.set(s, true); // a second state event does not take a second guard
        assert_eq!((g.len(), live.load(Ordering::SeqCst)), (1, 1));
        g.set(s, false);
        assert_eq!((g.len(), live.load(Ordering::SeqCst)), (0, 0));
        g.set(s, false); // releasing twice is fine
    }

    #[test]
    fn each_running_session_holds_a_guard_and_clear_drops_all() {
        let (g, live) = guards();
        let (a, b) = (sid(), sid());
        g.set(a, true);
        g.set(b, true);
        assert_eq!(live.load(Ordering::SeqCst), 2);
        g.set(a, false);
        assert_eq!(live.load(Ordering::SeqCst), 1);
        g.clear();
        assert_eq!(live.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn only_working_states_hold_the_runner() {
        assert!(holds_runner(SessionStatus::Running));
        assert!(holds_runner(SessionStatus::WaitingUi));
        for s in [
            SessionStatus::Idle,
            SessionStatus::Error,
            SessionStatus::Stopped,
        ] {
            assert!(!holds_runner(s), "{s:?}");
        }
    }

    #[tokio::test]
    async fn a_quiet_session_loses_its_guard_after_the_limit_and_events_renew_it() {
        let (g, live) = guards();
        let (quiet, busy) = (sid(), sid());
        g.set(quiet, true);
        g.set(busy, true);
        tokio::time::sleep(Duration::from_millis(60)).await;
        g.touch(busy);
        g.sweep(Duration::from_millis(40));
        assert_eq!(live.load(Ordering::SeqCst), 1);
        assert_eq!(g.len(), 1);
        // A session without a guard is not created by `touch`.
        g.touch(quiet);
        assert_eq!(g.len(), 1);
    }

    fn tid() -> TerminalId {
        TerminalId::from_uuid(uuid::Uuid::now_v7()).unwrap()
    }

    #[test]
    fn a_watched_terminal_holds_one_guard_and_no_watcher_holds_none() {
        let (g, live) = guards();
        let t = tid();
        assert_eq!(live.load(Ordering::SeqCst), 0, "no watcher, no guard");
        g.set_terminal(t, true);
        g.set_terminal(t, true); // a second watcher does not take a second guard
        assert_eq!(live.load(Ordering::SeqCst), 1);
        g.set_terminal(t, false);
        assert_eq!(live.load(Ordering::SeqCst), 0);
        // Two terminals and a running session each hold one. `clear` drops all.
        g.set_terminal(tid(), true);
        g.set_terminal(tid(), true);
        g.set(sid(), true);
        assert_eq!(live.load(Ordering::SeqCst), 3);
        g.clear();
        assert_eq!(live.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn a_quiet_terminal_loses_its_guard_after_the_limit_and_output_renews_it() {
        let (g, live) = guards();
        let (quiet, busy) = (tid(), tid());
        g.set_terminal(quiet, true);
        g.set_terminal(busy, true);
        tokio::time::sleep(Duration::from_millis(60)).await;
        g.touch_terminal(busy);
        g.sweep(Duration::from_millis(40));
        assert_eq!(live.load(Ordering::SeqCst), 1);
        g.touch_terminal(quiet); // does not create a guard
        assert_eq!(live.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn the_holder_names_the_guard_that_holds_the_runner() {
        let (g, _live) = guards();
        assert_eq!(g.holder(), None);
        let t = tid();
        g.set_terminal(t, true);
        assert!(matches!(
            g.holder(),
            Some(BusyReason::TerminalGuard { terminal, .. }) if terminal == t
        ));
        let s = sid();
        g.set(s, true);
        // A session guard is named first.
        let reason = g.holder().unwrap();
        assert!(matches!(&reason, BusyReason::SessionGuard { session, .. } if *session == s));
        assert_eq!(reason.kind(), "session_guard");
        assert!(reason.to_string().contains(&s.to_string()));
        g.clear();
        assert_eq!(g.holder(), None);
    }

    #[test]
    fn a_terminal_that_ends_during_the_subscribe_does_not_leave_a_guard() {
        // The order of `terminal_subscribe`: guard, call, exit event of the pump. The exit
        // event releases the guard that the subscribe took before its call.
        let (g, live) = guards();
        let t = tid();
        g.set_terminal(t, true);
        g.set_terminal(t, false); // the pump: TerminalExited
        assert_eq!(live.load(Ordering::SeqCst), 0);
        assert_eq!(g.holder(), None);
    }

    #[test]
    fn hold_terminal_tells_if_the_guard_is_new() {
        let (g, live) = guards();
        let t = tid();
        assert!(g.hold_terminal(t));
        assert!(!g.hold_terminal(t));
        assert_eq!(live.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn a_host_without_guards_is_fine() {
        struct NoGuards;
        #[async_trait]
        impl WorkspaceHost for NoGuards {
            async fn ensure_running(&self, _: &str) -> Result<RunnerEndpoint, HostError> {
                Err(HostError("not used".into()))
            }
            async fn stop(&self, _: &str) -> Result<(), HostError> {
                Ok(())
            }
            async fn remove(&self, _: &str) -> Result<(), HostError> {
                Ok(())
            }
            async fn startup(&self) -> Result<Vec<String>, HostError> {
                Ok(Vec::new())
            }
        }
        let g = SessionGuards::new(Arc::new(NoGuards), "ws".to_owned());
        g.set(sid(), true);
        assert_eq!(g.len(), 0);
    }

    // ---- the image check of a runner with no connection ----

    use crate::db::{
        NewSession, NewWorkspace, OidcLogin, SecretsKey, SessionStatus as DbStatus, SessionTrigger,
        UpdateSession as DbUpdate,
    };

    /// A host with an outdated image. It counts the recreates.
    struct DriftHost {
        running: Mutex<Vec<String>>,
        recreated: AtomicUsize,
    }

    #[async_trait]
    impl WorkspaceHost for DriftHost {
        async fn ensure_running(&self, _: &str) -> Result<RunnerEndpoint, HostError> {
            Err(HostError("not used".into()))
        }
        async fn stop(&self, _: &str) -> Result<(), HostError> {
            Ok(())
        }
        async fn remove(&self, _: &str) -> Result<(), HostError> {
            Ok(())
        }
        async fn recreate(&self, _: &str) -> Result<(), HostError> {
            self.recreated.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
        async fn runner_image_outdated(&self, _: &str) -> Option<bool> {
            Some(true)
        }
        async fn running_workspaces(&self) -> Vec<String> {
            self.running.lock().unwrap().clone()
        }
        async fn startup(&self) -> Result<Vec<String>, HostError> {
            Ok(Vec::new())
        }
    }

    /// A pool with no connection, a workspace with one session, and a host that says that the
    /// container runs (or not).
    async fn drift_env(
        container_runs: bool,
    ) -> (Arc<RunnerPool>, Arc<DriftHost>, WorkspaceId, Db, String) {
        let db = Db::open_memory(SecretsKey::from_slice(&[7u8; 32]).unwrap())
            .await
            .unwrap();
        db.migrate().await.unwrap();
        let user = db
            .upsert_user_from_oidc(OidcLogin {
                issuer: "i".into(),
                sub: "s".into(),
                email: None,
                display_name: None,
                is_admin: true,
            })
            .await
            .unwrap();
        let ws = db
            .create_workspace(NewWorkspace {
                slug: "demo".into(),
                name: "Demo".into(),
                owner_id: user.id.clone(),
                runner_image: None,
            })
            .await
            .unwrap();
        let session = db
            .create_session(NewSession {
                workspace_id: ws.id.clone(),
                project_id: None,
                title: None,
                cwd: "/ws".into(),
                worktree_id: None,
                model: None,
                trigger: SessionTrigger::Manual,
                schedule_run_id: None,
                created_by: user.id,
                client_request_id: None,
                private: false,
            })
            .await
            .unwrap();
        let host = Arc::new(DriftHost {
            running: Mutex::new(if container_runs {
                vec![ws.id.clone()]
            } else {
                Vec::new()
            }),
            recreated: AtomicUsize::new(0),
        });
        let pool = RunnerPool::new(host.clone(), db.clone(), None, None);
        (pool, host, ws.id.parse().unwrap(), db, session.id)
    }

    #[tokio::test]
    async fn an_idle_runner_with_no_connection_is_created_again() {
        // After a server restart the pool has no slot for an idle runner.
        let (pool, host, ws, _db, _) = drift_env(true).await;
        assert!(pool.peek_slot(ws).is_none());
        pool.check_image_drift_all().await;
        assert_eq!(host.recreated.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn a_stopped_container_with_no_connection_is_not_started() {
        let (pool, host, ws, _db, _) = drift_env(false).await;
        assert_eq!(
            pool.check_image_drift_outcome(ws).await,
            DriftOutcome::Unknown
        );
        pool.check_image_drift_all().await;
        assert_eq!(host.recreated.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn a_session_that_works_keeps_a_runner_with_no_connection() {
        let (pool, host, ws, db, session) = drift_env(true).await;
        db.update_session(
            &session,
            DbUpdate {
                status: Some(DbStatus::Running),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(pool.check_image_drift_outcome(ws).await, DriftOutcome::Busy);
        assert!(matches!(
            pool.busy_reason(ws).await,
            Some(BusyReason::SessionStatus { .. })
        ));
        assert_eq!(host.recreated.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn a_turn_that_waits_for_its_continue_keeps_a_runner_with_no_connection() {
        // WI-112: the server stop interrupted a turn. The row is `stopped` with a record.
        let (pool, host, ws, db, session) = drift_env(true).await;
        db.update_session(
            &session,
            DbUpdate {
                status: Some(DbStatus::Running),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        db.record_interruption(&session, "restart").await.unwrap();
        assert_eq!(pool.check_image_drift_outcome(ws).await, DriftOutcome::Busy);
        assert_eq!(
            pool.busy_reason(ws).await,
            Some(BusyReason::PendingContinue)
        );
        assert_eq!(host.recreated.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn no_runner_is_replaced_while_the_restore_runs() {
        let (pool, host, ws, _db, _) = drift_env(true).await;
        pool.set_restoring(true);
        assert_eq!(pool.check_image_drift_outcome(ws).await, DriftOutcome::Busy);
        assert_eq!(host.recreated.load(Ordering::SeqCst), 0);
        pool.set_restoring(false);
        assert_eq!(
            pool.check_image_drift_outcome(ws).await,
            DriftOutcome::Recreated
        );
    }
}
