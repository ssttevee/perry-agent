//! `SessionSupervisor`: one agent process per session, idle stop, restart
//! and the event buffer.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::{Value, json};
use tokio::sync::broadcast;
use tokio::task::JoinHandle;

use crate::backend::{AgentBackend, AgentSession, SessionConfig};
use crate::buffer::{EventBuffer, SeqEvent};
use crate::error::{Error, Result};
use perry_protocol::QueuedPrompts;

/// The response of a command that [`SessionSupervisor::send_deferred`] started.
pub type ResponseFuture =
    std::pin::Pin<Box<dyn std::future::Future<Output = Result<Value>> + Send + 'static>>;

/// Sees each event of each session, in order, before the event goes into the buffer. It runs
/// under the lock of the session, so it must not block and must not call the supervisor.
/// The delegate service uses it for the first-run state machine.
pub type Observer = Arc<dyn Fn(&str, &Value) + Send + Sync>;

/// Type of the synthetic event that the supervisor adds when a process stops.
/// It has a `reason` field: `idle`, `requested` or `exited`.
pub const SESSION_STOPPED_EVENT: &str = "perry_session_stopped";

/// Type of the synthetic event that the supervisor adds after `reload`: a new process runs on
/// the same session file.
pub const SESSION_RELOADED_EVENT: &str = "perry_session_reloaded";

/// Why a process stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StopReason {
    Idle,
    Requested,
    Exited,
}

impl StopReason {
    fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Requested => "requested",
            Self::Exited => "exited",
        }
    }
}

/// Supervisor settings.
#[derive(Debug, Clone)]
pub struct SupervisorConfig {
    /// Stop a process that was idle for this long. Default 30 minutes.
    pub idle_timeout: Duration,
    /// How often the supervisor looks for idle processes. Default 15 seconds.
    pub idle_check_interval: Duration,
    /// Events kept per session. Default 10 000.
    pub buffer_capacity: usize,
    /// Wait time for each step of the shutdown (stdin close, SIGTERM). Default 5 seconds.
    pub stop_grace: Duration,
    /// Stop a process that sent no event for this long, also when it is busy or has a
    /// command in flight. This catches a stuck process that never sends `agent_settled`.
    /// A process that waits for a dialog answer is not stopped. `None` turns the limit off.
    /// Default 2 hours.
    pub hard_idle_timeout: Option<Duration>,
}

impl Default for SupervisorConfig {
    fn default() -> Self {
        Self {
            idle_timeout: Duration::from_secs(30 * 60),
            idle_check_interval: Duration::from_secs(15),
            buffer_capacity: 10_000,
            stop_grace: Duration::from_secs(5),
            hard_idle_timeout: Some(Duration::from_secs(2 * 60 * 60)),
        }
    }
}

/// A snapshot of one session.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SessionStatus {
    /// The epoch of the event stream. See [`Shared::epoch`].
    pub epoch: String,
    /// A process is running.
    pub running: bool,
    /// The agent runs a prompt (between `agent_start` and `agent_settled`).
    pub busy: bool,
    /// A dialog request waits for an answer.
    pub waiting_ui: bool,
    /// The newest event `seq`, 0 for none.
    pub last_seq: u64,
    /// The pi session file, when known. A restart resumes it.
    pub session_file: Option<PathBuf>,
    /// The pi session id (`sessionId` of `get_state`), when known.
    pub pi_session_id: Option<String>,
    /// The last process stop was not asked for (the process exited on its own).
    /// It is false while a process runs.
    pub crashed: bool,
}

const DIALOG_METHODS: [&str; 4] = ["select", "confirm", "input", "editor"];
const NEEDS_RUNNING: [&str; 4] = ["abort", "abort_retry", "abort_bash", "clear_queue"];
const CHANGES_SESSION: [&str; 4] = ["new_session", "switch_session", "fork", "clone"];

struct PendingUi {
    request: Value,
    deadline: Option<Instant>,
}

impl PendingUi {
    fn live(&self, now: Instant) -> bool {
        self.deadline.is_none_or(|d| d > now)
    }
}

struct Shared {
    /// The id of the session.
    id: String,
    observer: Option<Observer>,
    /// Names the event stream. The supervisor makes it when it creates the session entry. It
    /// stays the same for idle stops and process restarts, because the buffer and `seq` stay.
    /// A new entry (a new runner process, or a session removed and created again) gets a new
    /// epoch, and its `seq` starts at 1.
    epoch: String,
    buffer: EventBuffer,
    tx: broadcast::Sender<SeqEvent>,
    busy: bool,
    pending_ui: BTreeMap<String, PendingUi>,
    inflight: usize,
    last_activity: Instant,
    /// Time of the last event from the process.
    last_event: Instant,
    session_file: Option<PathBuf>,
    pi_session_id: Option<String>,
    /// The last process stop had the reason `exited`.
    crashed: bool,
    /// Grows when a process starts and when it ends. A stats answer of an old process does not
    /// publish after that.
    process_gen: u64,
    /// The complete pi queue of the last `queue_update` event. `None` means empty. It is
    /// set under the same lock as the buffer, so a snapshot and a `seq` always match.
    queue: Option<QueuedPrompts>,
    /// The queue that an earlier process left in `<session file>.queue.json`. The first plain
    /// prompt that pi accepts after the start (the "continue" prompt of a restart) sends these
    /// prompts to pi, so they run after it.
    restored: Option<QueuedPrompts>,
    /// A file that pi reads only at start (`auth.json`, `models.json`) changed after the
    /// process started. The next command restarts the process when it is idle (see
    /// `SessionSupervisor::config_changed`).
    config_stale: bool,
    /// Counts the config changes. A start clears `config_stale` only when no change came
    /// while pi started, because pi can read the old files before the change arrives.
    config_gen: u64,
}

/// The file that keeps the prompt queue of a session: the session file name and `.queue.json`.
pub fn queue_file_path(session_file: &Path) -> PathBuf {
    let mut name = session_file.as_os_str().to_owned();
    name.push(".queue.json");
    PathBuf::from(name)
}

/// The queue of pi and the saved prompts that pi does not have yet.
fn with_unsent(queue: &QueuedPrompts, unsent: Option<&QueuedPrompts>) -> QueuedPrompts {
    let mut all = queue.clone();
    if let Some(unsent) = unsent {
        all.steering.extend(unsent.steering.iter().cloned());
        all.follow_up.extend(unsent.follow_up.iter().cloned());
    }
    all
}

/// Write the queue of a session to its queue file. An empty queue removes the file. The write
/// goes to a temporary file first, so a crash never leaves a partial file.
fn write_queue_file(session_file: &Path, queue: &QueuedPrompts) {
    let path = queue_file_path(session_file);
    let result = if queue.is_empty() {
        match std::fs::remove_file(&path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    } else {
        let mut tmp = path.clone().into_os_string();
        tmp.push(".tmp");
        let tmp = PathBuf::from(tmp);
        serde_json::to_vec(queue)
            .map_err(std::io::Error::other)
            .and_then(|bytes| std::fs::write(&tmp, bytes))
            .and_then(|()| std::fs::rename(&tmp, &path))
    };
    if let Err(error) = result {
        tracing::warn!(%error, path = %path.display(), "cannot write the queue file");
    }
}

/// Read the queue file of a session. A missing, empty or damaged file gives `None`.
fn read_queue_file(session_file: &Path) -> Option<QueuedPrompts> {
    let path = queue_file_path(session_file);
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
        Err(error) => {
            tracing::warn!(%error, path = %path.display(), "cannot read the queue file");
            return None;
        }
    };
    match serde_json::from_slice::<QueuedPrompts>(&bytes) {
        Ok(queue) if !queue.is_empty() => Some(queue),
        Ok(_) => None,
        Err(error) => {
            tracing::warn!(%error, path = %path.display(), "the queue file is damaged");
            None
        }
    }
}

impl Shared {
    fn publish(&mut self, event: Value) {
        let now = Instant::now();
        self.last_activity = now;
        self.last_event = now;
        match event.get("type").and_then(Value::as_str) {
            Some("agent_start") => self.busy = true,
            Some("agent_settled") => self.busy = false,
            Some("queue_update") => {
                let queue = QueuedPrompts::from_event(&event);
                // Keep the queue in a file, so that a restart does not lose it. Saved prompts that
                // pi does not have yet stay in the file too: a crash in the middle of the
                // replay must not lose them.
                if let Some(file) = &self.session_file {
                    write_queue_file(file, &with_unsent(&queue, self.restored.as_ref()));
                }
                self.queue = (!queue.is_empty()).then_some(queue);
            }
            Some("extension_ui_request") => {
                let method = event.get("method").and_then(Value::as_str);
                let id = event.get("id").and_then(Value::as_str);
                if let (Some(method), Some(id)) = (method, id)
                    && DIALOG_METHODS.contains(&method)
                {
                    let deadline = event
                        .get("timeout")
                        .and_then(Value::as_u64)
                        .map(|ms| now + Duration::from_millis(ms));
                    self.pending_ui.insert(
                        id.to_owned(),
                        PendingUi {
                            request: event.clone(),
                            deadline,
                        },
                    );
                }
            }
            _ => {}
        }
        if let Some(observer) = &self.observer {
            observer(&self.id, &event);
        }
        let item = self.buffer.push(event);
        // No receiver is fine.
        let _ = self.tx.send(item);
    }

    fn waiting_ui(&self) -> bool {
        let now = Instant::now();
        self.pending_ui.values().any(|p| p.live(now))
    }

    /// True when the process sent no event for `limit`, and no dialog waits.
    fn is_stuck(&self, limit: Duration) -> bool {
        !self.waiting_ui() && self.last_event.elapsed() >= limit
    }

    fn is_idle(&self, timeout: Duration) -> bool {
        !self.busy
            && self.inflight == 0
            && !self.waiting_ui()
            && self.last_activity.elapsed() >= timeout
    }
}

struct Live<B: AgentBackend> {
    session: Arc<B::Session>,
    exited: Arc<AtomicBool>,
    stop_reason: Arc<Mutex<Option<StopReason>>>,
    pump: JoinHandle<()>,
}

struct Entry<B: AgentBackend> {
    id: String,
    /// Set when the session is removed. No restart after that.
    removed: AtomicBool,
    config: Mutex<SessionConfig>,
    /// Serializes start, stop and restart of the process.
    live: tokio::sync::Mutex<Option<Live<B>>>,
    shared: Arc<Mutex<Shared>>,
}

struct Inner<B: AgentBackend> {
    backend: B,
    config: SupervisorConfig,
    observer: std::sync::OnceLock<Observer>,
    sessions: Mutex<HashMap<String, Arc<Entry<B>>>>,
}

/// Owns one agent process for each session.
pub struct SessionSupervisor<B: AgentBackend> {
    inner: Arc<Inner<B>>,
}

impl<B: AgentBackend> Clone for SessionSupervisor<B> {
    fn clone(&self) -> Self {
        Self {
            inner: self.inner.clone(),
        }
    }
}

struct InflightGuard(Arc<Mutex<Shared>>);

impl Drop for InflightGuard {
    fn drop(&mut self) {
        let mut shared = self.0.lock().expect("shared lock");
        shared.inflight -= 1;
        shared.last_activity = Instant::now();
    }
}

impl<B: AgentBackend> SessionSupervisor<B> {
    /// Create a supervisor and start its idle monitor. Call it inside a Tokio runtime.
    pub fn new(backend: B, config: SupervisorConfig) -> Self {
        let interval = config.idle_check_interval;
        let inner = Arc::new(Inner {
            backend,
            config,
            observer: std::sync::OnceLock::new(),
            sessions: Mutex::new(HashMap::new()),
        });
        tokio::spawn(idle_monitor(Arc::downgrade(&inner), interval));
        Self { inner }
    }

    /// Set the observer of all session events. Call it once, before the first session is
    /// created. A second call is ignored.
    pub fn set_observer(&self, observer: Observer) {
        let _ = self.inner.observer.set(observer);
    }

    fn entry(&self, id: &str) -> Result<Arc<Entry<B>>> {
        self.inner
            .sessions
            .lock()
            .expect("sessions lock")
            .get(id)
            .cloned()
            .ok_or_else(|| Error::UnknownSession(id.to_owned()))
    }

    /// The ids of all known sessions.
    pub fn session_ids(&self) -> Vec<String> {
        let mut ids: Vec<_> = self
            .inner
            .sessions
            .lock()
            .expect("sessions lock")
            .keys()
            .cloned()
            .collect();
        ids.sort();
        ids
    }

    /// Register a session and start its process.
    ///
    /// When the start fails, the session is not registered.
    pub async fn create_session(&self, id: impl Into<String>, config: SessionConfig) -> Result<()> {
        let id = id.into();
        let (tx, _) = broadcast::channel(self.inner.config.buffer_capacity.clamp(16, 65_536));
        let shared = Arc::new(Mutex::new(Shared {
            id: id.clone(),
            observer: self.inner.observer.get().cloned(),
            epoch: new_epoch(),
            buffer: EventBuffer::new(self.inner.config.buffer_capacity),
            tx,
            busy: false,
            pending_ui: BTreeMap::new(),
            inflight: 0,
            last_activity: Instant::now(),
            last_event: Instant::now(),
            session_file: config.session_file.clone(),
            pi_session_id: None,
            crashed: false,
            process_gen: 0,
            queue: None,
            restored: None,
            config_stale: false,
            config_gen: 0,
        }));
        let entry = Arc::new(Entry {
            id: id.clone(),
            removed: AtomicBool::new(false),
            config: Mutex::new(config),
            live: tokio::sync::Mutex::new(None),
            shared,
        });
        {
            let mut sessions = self.inner.sessions.lock().expect("sessions lock");
            if sessions.contains_key(&id) {
                return Err(Error::SessionExists(id));
            }
            sessions.insert(id.clone(), entry.clone());
        }
        let mut slot = entry.live.lock().await;
        if let Err(e) = self.start_live(&entry, &mut slot).await {
            self.inner
                .sessions
                .lock()
                .expect("sessions lock")
                .remove(&id);
            return Err(e);
        }
        Ok(())
    }

    async fn start_live(&self, entry: &Arc<Entry<B>>, slot: &mut Option<Live<B>>) -> Result<()> {
        // Read before the hook and the start: pi reads the files during the start.
        let config_gen = entry.shared.lock().expect("shared lock").config_gen;
        let mut config = entry.config.lock().expect("config lock").clone();
        // The hook makes the arguments that depend on the layers (the extension flags). A
        // failure starts pi with no such arguments and shows a warning in the session.
        let mut hook_warning = None;
        if let Some(hook) = config.args_hook.clone() {
            match (hook.0)(config.cwd.clone()).await {
                Ok(args) => config.extra_args = args,
                Err(text) => {
                    config.extra_args.clear();
                    hook_warning = Some(text);
                }
            }
        }
        let (session, mut events) = self.inner.backend.start(&config).await?;
        let session = Arc::new(session);
        let exited = Arc::new(AtomicBool::new(false));
        let stop_reason = Arc::new(Mutex::new(None));
        {
            let mut shared = entry.shared.lock().expect("shared lock");
            shared.busy = false;
            shared.last_activity = Instant::now();
            shared.last_event = Instant::now();
            shared.crashed = false;
            // A change that came while pi started keeps the new process stale.
            if shared.config_gen == config_gen {
                shared.config_stale = false;
            }
            shared.process_gen += 1;
            // A new process has an empty queue. The queue file of an earlier process stays
            // until pi accepts the first prompt (see `Shared::restored`).
            shared.queue = None;
            shared.restored = config.session_file.as_deref().and_then(read_queue_file);
            if let Some(text) = hook_warning {
                // A `notify` request is not a dialog: clients show it as a toast.
                let id = format!("perry-args-warning-{}", shared.process_gen);
                shared.publish(json!({
                    "type": "extension_ui_request",
                    "id": id,
                    "method": "notify",
                    "message": text,
                    "notifyType": "warning",
                }));
            }
        }
        let pump = {
            let shared = entry.shared.clone();
            let exited = exited.clone();
            let stop_reason = stop_reason.clone();
            let session = session.clone();
            tokio::spawn(async move {
                while let Some(event) = events.recv().await {
                    let settled =
                        event.get("type").and_then(Value::as_str) == Some("agent_settled");
                    let generation = {
                        let mut shared = shared.lock().expect("shared lock");
                        shared.publish(event);
                        shared.process_gen
                    };
                    if settled {
                        spawn_stats(session.clone(), shared.clone(), generation);
                    }
                }
                let reason = stop_reason
                    .lock()
                    .expect("reason lock")
                    .take()
                    .unwrap_or(StopReason::Exited);
                let mut shared = shared.lock().expect("shared lock");
                shared.busy = false;
                shared.process_gen += 1;
                shared.pending_ui.clear();
                // The process and its queue are gone. The queue file stays for the next start.
                shared.queue = None;
                shared.crashed = reason == StopReason::Exited;
                shared.publish(json!({
                    "type": SESSION_STOPPED_EVENT,
                    "reason": reason.as_str(),
                }));
                drop(shared);
                exited.store(true, Ordering::Release);
            })
        };
        *slot = Some(Live {
            session: session.clone(),
            exited,
            stop_reason,
            pump,
        });
        // Learn the session file, so that a restart resumes the same session.
        match session.send(crate::commands::get_state()).await {
            Ok(resp) => record_session_file(&entry.shared, &entry.config, &resp),
            Err(e) => {
                tracing::warn!(session = %entry.id, error = %e, "get_state after start failed")
            }
        }
        Ok(())
    }

    /// Make sure a live process exists. Start one when `start` is true.
    async fn ensure_running(
        &self,
        entry: &Arc<Entry<B>>,
        slot: &mut Option<Live<B>>,
        start: bool,
    ) -> Result<()> {
        if let Some(live) = slot.as_ref() {
            if !live.exited.load(Ordering::Acquire) {
                return Ok(());
            }
            // The process died. Reap it.
            let live = slot.take().expect("checked above");
            let _ = live.session.stop(self.inner.config.stop_grace).await;
            let _ = live.pump.await;
        }
        if entry.removed.load(Ordering::Acquire) {
            return Err(Error::UnknownSession(entry.id.clone()));
        }
        if !start {
            return Err(Error::NotRunning(entry.id.clone()));
        }
        tracing::info!(session = %entry.id, "starting agent process");
        self.start_live(entry, slot).await
    }

    /// Send an RPC command and return its response record.
    ///
    /// A stopped process restarts first (with the same session file), except
    /// for `abort`-type commands, which return [`Error::NotRunning`].
    pub async fn send(&self, id: &str, command: Value) -> Result<Value> {
        self.send_deferred(id, command).await?.await
    }

    /// Like [`send`](Self::send), but in two steps. The first step (this call) makes sure that
    /// a process runs and counts the command as in flight, so `reload` and the idle stop see
    /// it. The returned future sends the command and waits for the response. The caller can run
    /// it later, for example in another task, and the command stays counted until it ends.
    pub async fn send_deferred(&self, id: &str, command: Value) -> Result<ResponseFuture> {
        let entry = self.entry(id)?;
        let kind = command
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let (session, guard) = {
            let mut slot = entry.live.lock().await;
            if !NEEDS_RUNNING.contains(&kind.as_str()) {
                self.stop_if_config_stale(&entry, &mut slot).await;
            }
            self.ensure_running(&entry, &mut slot, !NEEDS_RUNNING.contains(&kind.as_str()))
                .await?;
            let session = slot.as_ref().expect("running").session.clone();
            {
                let mut shared = entry.shared.lock().expect("shared lock");
                // The user clears the queue: the saved prompts go away too.
                if matches!(kind.as_str(), "abort" | "clear_queue") {
                    shared.restored = None;
                    if let Some(file) = &shared.session_file {
                        write_queue_file(file, &QueuedPrompts::default());
                    }
                }
                shared.inflight += 1;
                shared.last_activity = Instant::now();
            }
            (session, InflightGuard(entry.shared.clone()))
        };
        let plain_prompt = kind == "prompt" && command.get("streamingBehavior").is_none();
        Ok(Box::pin(async move {
            let _guard = guard;
            let response = session.send(command).await?;
            let ok = response.get("success").and_then(Value::as_bool) == Some(true);
            if ok && plain_prompt {
                replay_restored_queue(&entry, &session).await;
            }
            if ok && kind == "get_state" {
                record_session_file(&entry.shared, &entry.config, &response);
            } else if ok
                && CHANGES_SESSION.contains(&kind.as_str())
                && let Ok(state) = session.send(crate::commands::get_state()).await
            {
                record_session_file(&entry.shared, &entry.config, &state);
            }
            Ok(response)
        }))
    }

    /// Tell the supervisor that `auth.json` or `models.json` of the agent dir changed.
    ///
    /// Pi reads `auth.json` only when it starts (a key that arrives later gives "No API key
    /// found"), and RPC has no reload command. So each session remembers that its process is
    /// stale. The next command that needs a process stops a stale process when it is idle, and
    /// starts a new one on the same session file, before the command runs. A process that runs
    /// a turn, has a command in flight or waits for a dialog is never stopped: it stays stale
    /// until a later command finds it idle. A session with no process starts fresh anyway.
    pub fn config_changed(&self) {
        let entries: Vec<_> = self
            .inner
            .sessions
            .lock()
            .expect("sessions lock")
            .values()
            .cloned()
            .collect();
        for entry in entries {
            let mut shared = entry.shared.lock().expect("shared lock");
            shared.config_stale = true;
            shared.config_gen += 1;
        }
    }

    /// Mark the process of one session as stale, like [`config_changed`](Self::config_changed)
    /// does for all sessions. The next command restarts the process when it is idle. False when
    /// the session is not known.
    pub fn mark_config_stale(&self, id: &str) -> bool {
        let Ok(entry) = self.entry(id) else {
            return false;
        };
        let mut shared = entry.shared.lock().expect("shared lock");
        shared.config_stale = true;
        shared.config_gen += 1;
        true
    }

    /// Stop the process when its config is stale and it is idle. The caller holds the lock of
    /// the process, so no command can start between the check and the stop. `ensure_running`
    /// then starts a new process.
    async fn stop_if_config_stale(&self, entry: &Arc<Entry<B>>, slot: &mut Option<Live<B>>) {
        if slot
            .as_ref()
            .is_none_or(|live| live.exited.load(Ordering::Acquire))
        {
            return;
        }
        {
            let shared = entry.shared.lock().expect("shared lock");
            if !shared.config_stale || shared.busy || shared.inflight > 0 || shared.waiting_ui() {
                return;
            }
        }
        tracing::info!(session = %entry.id, "restarting the idle agent process: the config changed");
        self.stop_locked(slot, StopReason::Idle).await;
    }

    /// Restart the idle process of a session on the same session file, so that pi reads the
    /// layers, the packages and the extensions again.
    ///
    /// The check and the restart happen under the lock of the process, so no command can start
    /// between them. A session whose process is not running has nothing to reload: the next
    /// command starts a fresh process. The answer is [`Error::Busy`] while the agent runs, while
    /// a command is in flight (for example a compaction) or while a dialog waits for an answer.
    pub async fn reload(&self, id: &str) -> Result<()> {
        let entry = self.entry(id)?;
        let mut slot = entry.live.lock().await;
        if slot
            .as_ref()
            .is_none_or(|live| live.exited.load(Ordering::Acquire))
        {
            return Ok(());
        }
        {
            let shared = entry.shared.lock().expect("shared lock");
            if shared.busy || shared.inflight > 0 || shared.waiting_ui() {
                return Err(Error::Busy(entry.id.clone()));
            }
        }
        self.stop_locked(&mut slot, StopReason::Requested).await;
        if entry.removed.load(Ordering::Acquire) {
            return Err(Error::UnknownSession(entry.id.clone()));
        }
        tracing::info!(session = %entry.id, "reloading the agent process");
        self.start_live(&entry, &mut slot).await?;
        entry
            .shared
            .lock()
            .expect("shared lock")
            .publish(json!({"type": SESSION_RELOADED_EVENT}));
        Ok(())
    }

    /// Send the answer to a dialog request. The first answer wins. Later
    /// answers get [`Error::UiRequestNotPending`].
    pub async fn ui_response(&self, id: &str, response: Value) -> Result<()> {
        let entry = self.entry(id)?;
        let request_id = response
            .get("id")
            .and_then(Value::as_str)
            .ok_or_else(|| Error::InvalidCommand("the response has no `id`".into()))?
            .to_owned();
        let session = {
            let slot = entry.live.lock().await;
            match slot.as_ref() {
                Some(live) if !live.exited.load(Ordering::Acquire) => live.session.clone(),
                _ => return Err(Error::NotRunning(entry.id.clone())),
            }
        };
        let removed = {
            let mut shared = entry.shared.lock().expect("shared lock");
            let pending = shared
                .pending_ui
                .remove(&request_id)
                .ok_or_else(|| Error::UiRequestNotPending(request_id.clone()))?;
            // A request that timed out was resolved by pi itself.
            if !pending.live(Instant::now()) {
                return Err(Error::UiRequestNotPending(request_id));
            }
            pending
        };
        if let Err(e) = session.send_ui_response(response).await {
            entry
                .shared
                .lock()
                .expect("shared lock")
                .pending_ui
                .entry(request_id)
                .or_insert(removed);
            return Err(e);
        }
        entry.shared.lock().expect("shared lock").last_activity = Instant::now();
        Ok(())
    }

    /// The dialog requests that wait for an answer.
    pub fn pending_ui_requests(&self, id: &str) -> Result<Vec<Value>> {
        let entry = self.entry(id)?;
        let shared = entry.shared.lock().expect("shared lock");
        let now = Instant::now();
        Ok(shared
            .pending_ui
            .values()
            .filter(|p| p.live(now))
            .map(|p| p.request.clone())
            .collect())
    }

    /// Events with `seq > since`. Returns [`Error::Gap`] when the buffer lost some.
    pub fn events_since(&self, id: &str, since: u64) -> Result<Vec<SeqEvent>> {
        let entry = self.entry(id)?;
        let shared = entry.shared.lock().expect("shared lock");
        Ok(shared.buffer.events_since(since)?)
    }

    /// Replay the events with `seq > since` and follow the live events.
    ///
    /// No event is lost or doubled between the replay and the receiver. A
    /// receiver that falls behind gets `Lagged`. It must then call
    /// [`events_since`](Self::events_since) again.
    pub fn subscribe_since(
        &self,
        id: &str,
        since: u64,
    ) -> Result<(Vec<SeqEvent>, broadcast::Receiver<SeqEvent>)> {
        let entry = self.entry(id)?;
        let shared = entry.shared.lock().expect("shared lock");
        let replay = shared.buffer.events_since(since)?;
        Ok((replay, shared.tx.subscribe()))
    }

    /// Follow live events only.
    pub fn subscribe(&self, id: &str) -> Result<broadcast::Receiver<SeqEvent>> {
        let entry = self.entry(id)?;
        let shared = entry.shared.lock().expect("shared lock");
        Ok(shared.tx.subscribe())
    }

    /// The epoch and the newest `seq` of a session, read in one step.
    pub fn watermark(&self, id: &str) -> Result<(String, u64)> {
        let entry = self.entry(id)?;
        let shared = entry.shared.lock().expect("shared lock");
        Ok((shared.epoch.clone(), shared.buffer.last_seq()))
    }

    /// Like [`watermark`](Self::watermark), plus the pi queue at that `seq` (read under the
    /// same lock). An empty queue is `QueuedPrompts::default()`.
    pub fn watermark_with_queue(&self, id: &str) -> Result<(String, u64, QueuedPrompts)> {
        let entry = self.entry(id)?;
        let shared = entry.shared.lock().expect("shared lock");
        Ok((
            shared.epoch.clone(),
            shared.buffer.last_seq(),
            shared.queue.clone().unwrap_or_default(),
        ))
    }

    /// The epoch of a session.
    pub fn epoch(&self, id: &str) -> Result<String> {
        Ok(self.watermark(id)?.0)
    }

    /// A snapshot of the session state.
    pub async fn status(&self, id: &str) -> Result<SessionStatus> {
        let entry = self.entry(id)?;
        let running = {
            let slot = entry.live.lock().await;
            slot.as_ref()
                .is_some_and(|l| !l.exited.load(Ordering::Acquire))
        };
        let shared = entry.shared.lock().expect("shared lock");
        Ok(SessionStatus {
            epoch: shared.epoch.clone(),
            running,
            busy: shared.busy,
            waiting_ui: shared.waiting_ui(),
            last_seq: shared.buffer.last_seq(),
            session_file: shared.session_file.clone(),
            pi_session_id: shared.pi_session_id.clone(),
            crashed: !running && shared.crashed,
        })
    }

    /// Stop the process but keep the session. The next command restarts it.
    pub async fn stop_session(&self, id: &str) -> Result<()> {
        let entry = self.entry(id)?;
        let mut slot = entry.live.lock().await;
        self.stop_locked(&mut slot, StopReason::Requested).await;
        Ok(())
    }

    /// Stop the process and forget the session.
    pub async fn remove_session(&self, id: &str) -> Result<()> {
        let entry = {
            let mut sessions = self.inner.sessions.lock().expect("sessions lock");
            sessions
                .remove(id)
                .ok_or_else(|| Error::UnknownSession(id.to_owned()))?
        };
        // Order matters: forget the entry and block restarts, then stop the process.
        entry.removed.store(true, Ordering::Release);
        let mut slot = entry.live.lock().await;
        self.stop_locked(&mut slot, StopReason::Requested).await;
        let file = entry
            .shared
            .lock()
            .expect("shared lock")
            .session_file
            .clone();
        if let Some(file) = file {
            write_queue_file(&file, &QueuedPrompts::default());
        }
        Ok(())
    }

    /// Stop all processes. Sessions stay registered.
    pub async fn shutdown(&self) {
        let entries: Vec<_> = self
            .inner
            .sessions
            .lock()
            .expect("sessions lock")
            .values()
            .cloned()
            .collect();
        let stops = entries.into_iter().map(|entry| {
            let this = self.clone();
            async move {
                let mut slot = entry.live.lock().await;
                this.stop_locked(&mut slot, StopReason::Requested).await;
            }
        });
        // Stop in parallel: each stop can wait for the grace time.
        let handles: Vec<_> = stops.map(tokio::spawn).collect();
        for h in handles {
            let _ = h.await;
        }
    }

    async fn stop_locked(&self, slot: &mut Option<Live<B>>, reason: StopReason) {
        let Some(live) = slot.take() else { return };
        if !live.exited.load(Ordering::Acquire) {
            *live.stop_reason.lock().expect("reason lock") = Some(reason);
        }
        if let Err(e) = live.session.stop(self.inner.config.stop_grace).await {
            tracing::warn!(error = %e, "error while stopping the agent process");
        }
        let _ = live.pump.await;
    }

    async fn idle_sweep(&self) {
        let entries: Vec<_> = self
            .inner
            .sessions
            .lock()
            .expect("sessions lock")
            .values()
            .cloned()
            .collect();
        for entry in entries {
            // A busy lock means a start, stop or send is in progress. Skip it.
            let Ok(mut slot) = entry.live.try_lock() else {
                continue;
            };
            let Some(live) = slot.as_ref() else { continue };
            if live.exited.load(Ordering::Acquire) {
                continue;
            }
            let (idle, stuck) = {
                let shared = entry.shared.lock().expect("shared lock");
                (
                    shared.is_idle(self.inner.config.idle_timeout),
                    self.inner
                        .config
                        .hard_idle_timeout
                        .is_some_and(|limit| shared.is_stuck(limit)),
                )
            };
            if stuck && !idle {
                tracing::warn!(session = %entry.id, "stopping a process that sent no event for the hard idle limit");
                self.stop_locked(&mut slot, StopReason::Idle).await;
            } else if idle {
                tracing::info!(session = %entry.id, "stopping idle agent process");
                self.stop_locked(&mut slot, StopReason::Idle).await;
            }
        }
    }
}

async fn idle_monitor<B: AgentBackend>(inner: Weak<Inner<B>>, interval: Duration) {
    let mut ticker = tokio::time::interval(interval.max(Duration::from_millis(10)));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    ticker.tick().await;
    loop {
        ticker.tick().await;
        let Some(inner) = inner.upgrade() else { break };
        SessionSupervisor { inner }.idle_sweep().await;
    }
}

/// Send the prompts that an earlier process had in its queue. They go to pi after the prompt
/// that pi just accepted, one at a time. A prompt that has not gone out stays in
/// `Shared::restored` (and so in the queue file). A prompt that pi refuses stays there for the
/// next try.
async fn replay_restored_queue<B: AgentBackend>(entry: &Entry<B>, session: &B::Session) {
    loop {
        // Take the next prompt. Steering prompts go first, as in the saved queue.
        let (text, behavior) = {
            let mut shared = entry.shared.lock().expect("shared lock");
            let Some(restored) = shared.restored.as_mut() else {
                return;
            };
            let next = if restored.steering.is_empty() {
                (!restored.follow_up.is_empty()).then(|| {
                    (
                        restored.follow_up.remove(0),
                        crate::commands::Behavior::FollowUp,
                    )
                })
            } else {
                Some((
                    restored.steering.remove(0),
                    crate::commands::Behavior::Steer,
                ))
            };
            match next {
                Some(next) => next,
                None => {
                    shared.restored = None;
                    return;
                }
            }
        };
        let accepted = matches!(
            session
                .send(crate::commands::prompt(text.clone(), Some(behavior)))
                .await,
            Ok(r) if r.get("success").and_then(Value::as_bool) == Some(true)
        );
        if !accepted {
            tracing::warn!(session = %entry.id, "pi refused a saved queue prompt; it stays for the next prompt");
            let mut shared = entry.shared.lock().expect("shared lock");
            let restored = shared.restored.get_or_insert_with(QueuedPrompts::default);
            match behavior {
                crate::commands::Behavior::Steer => restored.steering.insert(0, text),
                crate::commands::Behavior::FollowUp => restored.follow_up.insert(0, text),
            }
            return;
        }
    }
}

/// Ask pi for the stats after a settled turn and publish them as a `stats` event. A failure is
/// not an error: the client keeps the old stats.
fn spawn_stats<S: AgentSession>(session: Arc<S>, shared: Arc<Mutex<Shared>>, generation: u64) {
    tokio::spawn(async move {
        let response = match session.send(json!({"type": "get_session_stats"})).await {
            Ok(r) => r,
            Err(e) => {
                tracing::debug!(error = %e, "get_session_stats failed");
                return;
            }
        };
        if response.get("success").and_then(Value::as_bool) != Some(true) {
            return;
        }
        if let Some(event) = response.get("data").and_then(crate::stats::stats_event) {
            let mut shared = shared.lock().expect("shared lock");
            // The process ended or restarted while pi answered. The numbers are old.
            if shared.process_gen == generation {
                shared.publish(event);
            }
        }
    });
}

fn record_session_file(shared: &Mutex<Shared>, config: &Mutex<SessionConfig>, response: &Value) {
    if let Some(id) = response
        .pointer("/data/sessionId")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        shared.lock().expect("shared lock").pi_session_id = Some(id.to_owned());
    }
    let Some(file) = response
        .pointer("/data/sessionFile")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    else {
        return;
    };
    let path = PathBuf::from(file);
    shared.lock().expect("shared lock").session_file = Some(path.clone());
    config.lock().expect("config lock").session_file = Some(path);
}

/// Make an epoch: unlikely to repeat across runner processes and sessions.
fn new_epoch() -> String {
    use std::sync::atomic::AtomicU64;
    use std::time::{SystemTime, UNIX_EPOCH};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let pid = u128::from(std::process::id());
    format!("{:x}-{:x}-{:x}", nanos, pid, n)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn queue(steering: &[&str], follow_up: &[&str]) -> QueuedPrompts {
        QueuedPrompts {
            steering: steering.iter().map(|s| (*s).to_owned()).collect(),
            follow_up: follow_up.iter().map(|s| (*s).to_owned()).collect(),
        }
    }

    #[test]
    fn the_file_keeps_the_prompts_that_pi_does_not_have_yet() {
        let pi = queue(&["a"], &[]);
        let unsent = queue(&["b"], &["c"]);
        assert_eq!(with_unsent(&pi, Some(&unsent)), queue(&["a", "b"], &["c"]));
        assert_eq!(with_unsent(&pi, None), pi);
    }
}
