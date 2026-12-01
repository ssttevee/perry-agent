//! Remote commands on the home runner (design-v6 section 5).
//!
//! [`Execs`] serves the loopback API of the pi tools `list_runners` and `run_on`, and the
//! server request `executor_sync` (a snapshot for a terminal on an executor).
//!
//! Flow of one command (`run_on`):
//!
//! 1. `resolve_executor` picks the executor for the target.
//! 2. The runner makes a snapshot of the session `cwd` ([`crate::snapshot`]) and the bundle
//!    for this executor. The base is the last snapshot that the executor acknowledged for the
//!    session.
//! 3. `exec_start` goes to the server with `target: "id:<executor id>"`, and the bundle
//!    chunks follow it. The server answers `exec_accepted` or an error.
//! 4. The server messages `exec_output`, `exec_exit`, `exec_result_chunk` and `exec_failed`
//!    reach [`Execs::on_message`]. They fill the state of the exec by `exec_id`.
//! 5. When the exec is complete, the runner records the acknowledged snapshot (a small file
//!    under `<ws root>/.perry/exec/<session>.json`, so that a restart of the runner does not
//!    send everything again) and merges a `sync_back` result into the worktree.
//!
//! The HTTP side has three calls: `POST /exec` returns an `exec_id` at once, `GET
//! /exec/{id}/result` waits for the end (a long poll), and `POST /exec/{id}/abort` sends
//! `exec_cancel`. Many calls to different executors run at the same time. The snapshot of one
//! session and the merge into its worktree run one at a time.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use base64::Engine as _;
use perry_protocol::SessionId;
use perry_protocol::executor::{
    CHUNK_SIZE, DEFAULT_TIMEOUT_SECS, ExecutorInfo, MAX_FIRST_BUNDLE_BYTES, MAX_TIMEOUT_SECS,
};
use perry_protocol::runner::{RunnerRequest, RunnerResponse, RunnerToServer, ServerToRunner};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::{Mutex as AsyncMutex, watch};

use crate::delegates::{RequestError, RunnerRequests};
use crate::snapshot::{MergeReport, Repo, Snapshot, SnapshotError, SyncRules};

/// The longest output text in the result of a command (characters).
pub const MAX_OUTPUT_CHARS: usize = 50_000;

/// Bytes of output that the runner keeps. A character has at most 4 bytes.
const OUTPUT_KEEP_BYTES: usize = MAX_OUTPUT_CHARS * 4;

/// The longest time to queue a bundle for the server connection.
const UPLOAD_LIMIT: Duration = Duration::from_secs(1200);

/// Extra time after the timeout of a command, before the runner stops to wait for the end.
const END_GRACE: Duration = Duration::from_secs(300);

/// An error answer of the loopback API.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecError {
    pub status: u16,
    pub code: &'static str,
    pub message: String,
}

impl ExecError {
    fn new(status: u16, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status,
            code,
            message: message.into(),
        }
    }
}

/// The body of `POST /exec`.
#[derive(Debug, Clone, Deserialize)]
pub struct RunBody {
    pub target: String,
    pub command: String,
    #[serde(default)]
    pub timeout_s: Option<u32>,
    #[serde(default)]
    pub sync_back: bool,
    #[serde(default)]
    pub include: Vec<String>,
    #[serde(default)]
    pub exclude: Vec<String>,
}

/// Settings of the exec service.
#[derive(Debug, Clone)]
pub struct ExecSettings {
    /// How long one `GET /exec/{id}/result` waits. Default 25 s.
    pub poll_wait: Duration,
    /// How long the runner keeps the result of a finished call. Default 1 hour.
    pub keep_final: Duration,
}

impl Default for ExecSettings {
    fn default() -> Self {
        Self {
            poll_wait: Duration::from_secs(25),
            keep_final: Duration::from_secs(3600),
        }
    }
}

// ---- state of a session (the cwd and the acknowledged snapshots) ----

#[derive(Debug, Default, Serialize, Deserialize)]
struct SessionFile {
    #[serde(default)]
    version: u32,
    #[serde(default)]
    cwd: Option<PathBuf>,
    /// Executor id to the last snapshot commit that it acknowledged.
    #[serde(default)]
    acked: BTreeMap<String, String>,
}

#[derive(Debug, Default)]
struct SessionState {
    loaded: bool,
    file: SessionFile,
}

// ---- state of one exec ----

/// The tail of an output stream.
#[derive(Debug, Default)]
struct Tail {
    bytes: Vec<u8>,
    /// The offset of the next byte that we expect.
    next: u64,
    /// Output bytes that came in total, or were lost in a gap.
    dropped: bool,
}

impl Tail {
    fn push(&mut self, seq: u64, data: &[u8]) {
        let data = if seq < self.next {
            // A repeated part: keep only the new bytes.
            let skip = usize::try_from(self.next - seq).unwrap_or(usize::MAX);
            if skip >= data.len() {
                return;
            }
            &data[skip..]
        } else {
            if seq > self.next {
                self.dropped = true;
                self.bytes.extend_from_slice(b"\n[some output was lost]\n");
            }
            data
        };
        self.next = seq.max(self.next) + data.len() as u64;
        self.bytes.extend_from_slice(data);
        if self.bytes.len() > OUTPUT_KEEP_BYTES * 2 {
            let cut = self.bytes.len() - OUTPUT_KEEP_BYTES;
            self.bytes.drain(..cut);
        }
    }

    /// The text for the tool result and a flag: the text is shorter than the output.
    fn text(&self) -> (String, bool) {
        let mut tail: &[u8] = &self.bytes;
        let mut cut = self.next > self.bytes.len() as u64;
        if tail.len() > OUTPUT_KEEP_BYTES {
            tail = &tail[tail.len() - OUTPUT_KEEP_BYTES..];
            cut = true;
        }
        let mut text = String::from_utf8_lossy(tail).into_owned();
        if cut {
            // The first character can be a part of a cut character.
            text = text.trim_start_matches('\u{fffd}').to_owned();
        }
        let chars = text.chars().count();
        if chars > MAX_OUTPUT_CHARS {
            text = text.chars().skip(chars - MAX_OUTPUT_CHARS).collect();
            cut = true;
        }
        (text, cut)
    }
}

#[derive(Debug, Clone)]
struct ExitInfo {
    code: Option<i32>,
    duration_ms: u64,
    snapshot_applied: bool,
    result_commit: Option<String>,
    result_chunks: u32,
    error: Option<String>,
}

/// What the server said about the current attempt of an exec.
#[derive(Debug, Default)]
struct Progress {
    wire_id: String,
    generation: Option<u64>,
    output: Tail,
    exit: Option<ExitInfo>,
    chunks: BTreeMap<u32, Vec<u8>>,
    failed: Option<(String, String)>,
}

impl Progress {
    fn complete(&self) -> bool {
        self.failed.is_some()
            || self
                .exit
                .as_ref()
                .is_some_and(|e| self.chunks.len() as u64 >= u64::from(e.result_chunks))
    }
}

/// The result of a call, as the extension gets it.
#[derive(Debug, Clone, PartialEq)]
pub struct Outcome {
    pub json: Value,
    /// The executor acknowledged the snapshot.
    pub snapshot_applied: bool,
    /// The text of the failure, when the call did not end well.
    pub failure: Option<String>,
}

impl Outcome {
    fn failed(code: &str, message: impl Into<String>) -> Self {
        let message = message.into();
        Self {
            json: json!({"status": "failed", "code": code, "message": message}),
            snapshot_applied: false,
            failure: Some(message),
        }
    }
}

/// A change of the progress of an exec, made by one server message.
type Apply = Box<dyn FnOnce(&mut Progress)>;

struct Entry {
    id: String,
    session: SessionId,
    progress: Mutex<Progress>,
    /// `true` when the server stream of the current attempt is complete.
    done: watch::Sender<bool>,
    /// The final result of the call.
    outcome: watch::Sender<Option<Value>>,
    cancelled: AtomicBool,
    /// Fires when the call is aborted. It ends a stalled upload.
    abort: watch::Sender<bool>,
    /// `exec_start` was sent (or is being sent): an abort has to send `exec_cancel`.
    started: AtomicBool,
    finished_at: Mutex<Option<Instant>>,
}

struct Inner {
    requests: Arc<RunnerRequests>,
    settings: ExecSettings,
    state_dir: OnceLock<PathBuf>,
    sessions: Mutex<HashMap<SessionId, SessionState>>,
    session_locks: Mutex<HashMap<SessionId, Arc<AsyncMutex<()>>>>,
    /// The calls by id.
    calls: Mutex<HashMap<String, Arc<Entry>>>,
    /// The calls by the `exec_id` of the wire.
    wires: Mutex<HashMap<String, Arc<Entry>>>,
    counter: AtomicU64,
}

/// The remote command service of the home runner.
#[derive(Clone)]
pub struct Execs {
    inner: Arc<Inner>,
}

fn request_error(e: RequestError) -> String {
    match e {
        RequestError::Disconnected => "the connection to the server is down".into(),
        RequestError::Timeout => "the server did not answer in time".into(),
    }
}

fn snapshot_error(e: &SnapshotError) -> String {
    e.to_string()
}

impl Execs {
    pub fn new(requests: Arc<RunnerRequests>, settings: ExecSettings) -> Self {
        Self {
            inner: Arc::new(Inner {
                requests,
                settings,
                state_dir: OnceLock::new(),
                sessions: Mutex::default(),
                session_locks: Mutex::default(),
                calls: Mutex::default(),
                wires: Mutex::default(),
                counter: AtomicU64::new(1),
            }),
        }
    }

    /// Keep the state of the sessions in `dir`. Without it, the state stays in memory.
    pub fn set_state_dir(&self, dir: PathBuf) {
        let _ = self.inner.state_dir.set(dir);
    }

    /// The runner knows the directory of a session. Called at the start of a session.
    pub fn set_cwd(&self, session: SessionId, cwd: &Path) {
        self.inner.with_session(session, |file| {
            file.cwd = Some(cwd.to_owned());
        });
    }

    /// The session ends: drop its state.
    pub fn remove_session(&self, session: SessionId) {
        self.inner
            .sessions
            .lock()
            .expect("sessions lock")
            .remove(&session);
        if let Some(path) = self.inner.state_file(session) {
            let _ = std::fs::remove_file(path);
        }
        self.inner
            .session_locks
            .lock()
            .expect("locks")
            .remove(&session);
    }

    /// The executors that the session can use.
    pub async fn list_runners(&self, session: SessionId) -> Result<Value, ExecError> {
        let response = self
            .inner
            .requests
            .request(RunnerRequest::ListExecutors {
                session_id: session,
            })
            .await
            .map_err(|e| ExecError::new(502, "server_unreachable", request_error(e)))?;
        match response {
            RunnerResponse::Executors { executors } => Ok(json!({
                "runners": executors.iter().map(runner_json).collect::<Vec<_>>(),
            })),
            RunnerResponse::Error { code, message } => Err(ExecError::new(
                502,
                "server_refused",
                format!("{code}: {message}"),
            )),
            _ => Err(ExecError::new(
                502,
                "server_refused",
                "the server sent an answer that was not expected",
            )),
        }
    }

    /// Start a `run_on` call. Returns the id of the call.
    pub fn start(&self, session: SessionId, body: RunBody) -> Result<String, ExecError> {
        if body.target.trim().is_empty() {
            return Err(ExecError::new(400, "invalid_input", "target is empty"));
        }
        if body.command.trim().is_empty() {
            return Err(ExecError::new(400, "invalid_input", "command is empty"));
        }
        let timeout_s = match body.timeout_s {
            None | Some(0) => DEFAULT_TIMEOUT_SECS,
            Some(t) if t <= MAX_TIMEOUT_SECS => t,
            Some(_) => {
                return Err(ExecError::new(
                    400,
                    "invalid_input",
                    format!("timeout_s is larger than {MAX_TIMEOUT_SECS}"),
                ));
            }
        };
        for list in [&body.include, &body.exclude] {
            if list.len() > 200 || list.iter().any(|p| p.len() > 500) {
                return Err(ExecError::new(
                    400,
                    "invalid_input",
                    "too many patterns, or a pattern is too long",
                ));
            }
        }
        let request = ExecRequest {
            target: Target::Any(body.target.trim().to_owned()),
            command: Some(body.command),
            timeout_s,
            sync_back: body.sync_back,
            include: body.include,
            exclude: body.exclude,
        };
        let entry = self.inner.register(session);
        let id = entry.id.clone();
        let inner = self.inner.clone();
        tokio::spawn(async move {
            let outcome = inner.run(&entry, request).await;
            inner.finish(&entry, outcome.json);
        });
        Ok(id)
    }

    /// Wait for the result of a call. `{"status": "running"}` after the poll time.
    pub async fn result(&self, session: SessionId, id: &str) -> Result<Value, ExecError> {
        let entry = self.inner.owned(session, id)?;
        let mut rx = entry.outcome.subscribe();
        let wait = rx.wait_for(|o| o.is_some());
        match tokio::time::timeout(self.inner.settings.poll_wait, wait).await {
            Ok(Ok(outcome)) => Ok(outcome.clone().unwrap_or(Value::Null)),
            _ => Ok(json!({"status": "running"})),
        }
    }

    /// Abort a call: send `exec_cancel`. The call ends with the `exec_exit` of the executor.
    pub async fn abort(&self, session: SessionId, id: &str) -> Result<Value, ExecError> {
        let entry = self.inner.owned(session, id)?;
        entry.cancelled.store(true, Ordering::SeqCst);
        entry.abort.send_replace(true);
        self.inner.cancel_wire(&entry).await;
        Ok(json!({"status": "aborting"}))
    }

    /// Sync a snapshot of the session to an executor, for a terminal. The result is `Ok`
    /// when the executor has applied it.
    pub async fn sync_executor(
        &self,
        session: SessionId,
        executor_id: &str,
    ) -> Result<(), ExecError> {
        let entry = self.inner.register(session);
        let request = ExecRequest {
            target: Target::Id(executor_id.to_owned()),
            command: None,
            timeout_s: 0,
            sync_back: false,
            include: Vec::new(),
            exclude: Vec::new(),
        };
        let outcome = self.inner.run(&entry, request).await;
        self.inner.finish(&entry, outcome.json.clone());
        // Nobody asks for the result of a sync: drop it.
        self.inner
            .calls
            .lock()
            .expect("calls lock")
            .remove(&entry.id);
        if outcome.snapshot_applied {
            Ok(())
        } else {
            Err(ExecError::new(
                502,
                "sync_failed",
                outcome
                    .failure
                    .unwrap_or_else(|| "the executor did not apply the snapshot".into()),
            ))
        }
    }

    /// A message of the server about an exec.
    pub fn on_message(&self, msg: ServerToRunner) {
        self.inner.on_message(msg);
    }

    /// The connection `generation` ended. The server cancels its execs, so the open calls of
    /// that connection fail.
    pub fn connection_lost(&self, generation: u64) {
        let entries: Vec<Arc<Entry>> = self
            .inner
            .wires
            .lock()
            .expect("wires lock")
            .values()
            .cloned()
            .collect();
        for entry in entries {
            let mut p = entry.progress.lock().expect("progress lock");
            if p.generation == Some(generation) && !p.complete() {
                p.failed = Some((
                    "disconnected".into(),
                    "the connection to the server was lost".into(),
                ));
                drop(p);
                entry.done.send_replace(true);
            }
        }
    }
}

fn runner_json(e: &ExecutorInfo) -> Value {
    let status = if e.status == perry_protocol::executor::ExecutorStatus::Online {
        "online"
    } else {
        "offline"
    };
    json!({
        "name": e.name,
        "id": e.id.to_string(),
        "status": status,
        "labels": e.labels,
    })
}

enum Target {
    /// A name or a selector. The runner resolves it.
    Any(String),
    /// An executor id (for a terminal sync).
    Id(String),
}

struct ExecRequest {
    target: Target,
    command: Option<String>,
    timeout_s: u32,
    sync_back: bool,
    include: Vec<String>,
    exclude: Vec<String>,
}

impl Inner {
    fn state_file(&self, session: SessionId) -> Option<PathBuf> {
        Some(self.state_dir.get()?.join(format!("{session}.json")))
    }

    /// Read or change the state of a session. A change is written to the state file.
    fn with_session<R>(&self, session: SessionId, f: impl FnOnce(&mut SessionFile) -> R) -> R {
        let mut sessions = self.sessions.lock().expect("sessions lock");
        let state = sessions.entry(session).or_default();
        if !state.loaded {
            state.loaded = true;
            if let Some(path) = self.state_file(session)
                && let Ok(text) = std::fs::read_to_string(path)
                && let Ok(file) = serde_json::from_str::<SessionFile>(&text)
            {
                state.file = file;
            }
        }
        let before = serde_json::to_string(&state.file).unwrap_or_default();
        let result = f(&mut state.file);
        state.file.version = 1;
        if serde_json::to_string(&state.file).unwrap_or_default() != before {
            self.persist(session, &state.file);
        }
        result
    }

    fn persist(&self, session: SessionId, file: &SessionFile) {
        let Some(path) = self.state_file(session) else {
            return;
        };
        let write = || -> std::io::Result<()> {
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir)?;
            }
            let temp = path.with_extension("json.tmp");
            std::fs::write(&temp, serde_json::to_vec(file)?)?;
            std::fs::rename(temp, &path)
        };
        if let Err(e) = write() {
            tracing::warn!(error = %e, "cannot write the exec state of a session");
        }
    }

    fn lock_of(&self, session: SessionId) -> Arc<AsyncMutex<()>> {
        self.session_locks
            .lock()
            .expect("locks")
            .entry(session)
            .or_default()
            .clone()
    }

    fn register(&self, session: SessionId) -> Arc<Entry> {
        self.purge();
        let n = self.counter.fetch_add(1, Ordering::Relaxed);
        let id = format!("x{}-{n}", std::process::id());
        let entry = Arc::new(Entry {
            id: id.clone(),
            session,
            progress: Mutex::new(Progress::default()),
            done: watch::channel(false).0,
            outcome: watch::channel(None).0,
            cancelled: AtomicBool::new(false),
            abort: watch::channel(false).0,
            started: AtomicBool::new(false),
            finished_at: Mutex::new(None),
        });
        self.calls
            .lock()
            .expect("calls lock")
            .insert(id, entry.clone());
        entry
    }

    /// Drop the calls that ended long ago.
    fn purge(&self) {
        let keep = self.settings.keep_final;
        let old: Vec<Arc<Entry>> = self
            .calls
            .lock()
            .expect("calls lock")
            .values()
            .filter(|e| {
                e.finished_at
                    .lock()
                    .expect("finished lock")
                    .is_some_and(|t| t.elapsed() > keep)
            })
            .cloned()
            .collect();
        if old.is_empty() {
            return;
        }
        let mut calls = self.calls.lock().expect("calls lock");
        let mut wires = self.wires.lock().expect("wires lock");
        for e in old {
            calls.remove(&e.id);
            wires.retain(|_, w| !Arc::ptr_eq(w, &e));
        }
    }

    fn owned(&self, session: SessionId, id: &str) -> Result<Arc<Entry>, ExecError> {
        self.calls
            .lock()
            .expect("calls lock")
            .get(id)
            .filter(|e| e.session == session)
            .cloned()
            .ok_or_else(|| ExecError::new(404, "not_found", "this call is not known"))
    }

    fn finish(&self, entry: &Arc<Entry>, outcome: Value) {
        *entry.finished_at.lock().expect("finished lock") = Some(Instant::now());
        // The wire ids of a finished call are not needed any more.
        self.wires
            .lock()
            .expect("wires lock")
            .retain(|_, w| !Arc::ptr_eq(w, entry));
        entry.outcome.send_replace(Some(outcome));
    }

    async fn cancel_wire(&self, entry: &Arc<Entry>) {
        if !entry.started.load(Ordering::SeqCst) {
            return;
        }
        let wire = entry
            .progress
            .lock()
            .expect("progress lock")
            .wire_id
            .clone();
        if wire.is_empty() {
            return;
        }
        let _ = self
            .requests
            .send(RunnerToServer::ExecCancel { exec_id: wire })
            .await;
    }

    fn on_message(&self, msg: ServerToRunner) {
        let (wire, apply): (String, Apply) = match msg {
            ServerToRunner::ExecOutput { exec_id, seq, data } => (
                exec_id,
                Box::new(move |p| {
                    if let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(data) {
                        p.output.push(seq, &bytes);
                    }
                }),
            ),
            ServerToRunner::ExecExit {
                exec_id,
                code,
                duration_ms,
                snapshot_applied,
                result_commit,
                result_chunks,
                error,
            } => (
                exec_id,
                Box::new(move |p| {
                    p.exit = Some(ExitInfo {
                        code,
                        duration_ms,
                        snapshot_applied,
                        result_commit,
                        result_chunks: result_chunks.unwrap_or(0),
                        error,
                    });
                }),
            ),
            ServerToRunner::ExecResultChunk {
                exec_id,
                index,
                data,
            } => (
                exec_id,
                Box::new(move |p| {
                    if let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(data) {
                        p.chunks.insert(index, bytes);
                    } else {
                        p.failed = Some((
                            "internal".into(),
                            "a result chunk is not valid base64".into(),
                        ));
                    }
                }),
            ),
            ServerToRunner::ExecFailed {
                exec_id,
                code,
                message,
            } => (
                exec_id,
                Box::new(move |p| {
                    p.failed = Some((code, message));
                }),
            ),
            _ => return,
        };
        let Some(entry) = self.wires.lock().expect("wires lock").get(&wire).cloned() else {
            tracing::debug!(%wire, "message for an unknown exec");
            return;
        };
        let complete = {
            let mut p = entry.progress.lock().expect("progress lock");
            if p.wire_id != wire {
                return;
            }
            apply(&mut p);
            p.complete()
        };
        if complete {
            entry.done.send_replace(true);
        }
    }

    // ---- the flow ----

    /// The state file value for the acknowledged snapshot of an executor.
    fn acked(&self, session: SessionId, executor: &str) -> Option<String> {
        self.with_session(session, |f| f.acked.get(executor).cloned())
    }

    fn set_acked(&self, session: SessionId, executor: &str, commit: Option<&str>) {
        self.with_session(session, |f| match commit {
            Some(c) => {
                f.acked.insert(executor.to_owned(), c.to_owned());
            }
            None => {
                f.acked.remove(executor);
            }
        });
    }

    async fn resolve(
        &self,
        session: SessionId,
        target: &Target,
    ) -> Result<(String, String), Outcome> {
        let target = match target {
            Target::Id(id) => {
                // A terminal sync names the executor. The server checks it at `exec_start`.
                return Ok((id.clone(), id.clone()));
            }
            Target::Any(t) => t.clone(),
        };
        let response = self
            .requests
            .request(RunnerRequest::ResolveExecutor {
                session_id: session,
                target,
            })
            .await
            .map_err(|e| Outcome::failed("server_unreachable", request_error(e)))?;
        match response {
            RunnerResponse::Executor { executor } => {
                Ok((executor.id.to_string(), executor.name.clone()))
            }
            RunnerResponse::Error { code, message } => Err(Outcome::failed(&code, message)),
            _ => Err(Outcome::failed(
                "server_refused",
                "the server sent an answer that was not expected",
            )),
        }
    }

    fn cwd_of(&self, session: SessionId) -> Result<PathBuf, Outcome> {
        self.with_session(session, |f| f.cwd.clone())
            .ok_or_else(|| {
                Outcome::failed(
                    "unknown_session",
                    "the executor does not know the directory of this session",
                )
            })
    }

    async fn run(&self, entry: &Arc<Entry>, request: ExecRequest) -> Outcome {
        match self.run_inner(entry, request).await {
            Ok(outcome) | Err(outcome) => outcome,
        }
    }

    async fn run_inner(
        &self,
        entry: &Arc<Entry>,
        request: ExecRequest,
    ) -> Result<Outcome, Outcome> {
        let session = entry.session;
        let (executor_id, executor_name) = self.resolve(session, &request.target).await?;
        let cwd = self.cwd_of(session)?;
        let repo = Repo::open(&cwd)
            .await
            .map_err(|e| Outcome::failed("snapshot_failed", snapshot_error(&e)))?;
        let rules = SyncRules::load(repo.root(), &request.include, &request.exclude)
            .map_err(|e| Outcome::failed("invalid_input", snapshot_error(&e)))?;
        if entry.cancelled.load(Ordering::SeqCst) {
            return Ok(cancelled());
        }
        let snapshot = {
            let lock = self.lock_of(session);
            let _guard = lock.lock().await;
            repo.snapshot(&session.to_string(), &rules)
                .await
                .map_err(|e| Outcome::failed("snapshot_failed", snapshot_error(&e)))?
        };

        // Attempt 0 uses the acknowledged base. When the executor lost its checkout, the
        // exec fails before the command runs, and attempt 1 sends the whole history.
        for attempt in 0..2 {
            let base = if attempt == 0 {
                match self.acked(session, &executor_id) {
                    Some(b) if repo.has_commit(&b).await => Some(b),
                    _ => None,
                }
            } else {
                None
            };
            if entry.cancelled.load(Ordering::SeqCst) {
                return Ok(cancelled());
            }
            let bundle = repo
                .bundle(&snapshot, base.as_deref())
                .await
                .map_err(|e| Outcome::failed("snapshot_failed", snapshot_error(&e)))?
                .unwrap_or_default();
            if base.is_none() && bundle.len() as u64 > MAX_FIRST_BUNDLE_BYTES {
                return Err(Outcome::failed(
                    "bundle_too_large",
                    "the first bundle of the repository is larger than 1 GiB",
                ));
            }
            let finished = self
                .attempt(
                    entry,
                    &request,
                    &executor_id,
                    &executor_name,
                    &snapshot,
                    base.as_deref(),
                    bundle,
                )
                .await?;
            let retry = attempt == 0
                && base.is_some()
                && finished.retry_without_base
                && !entry.cancelled.load(Ordering::SeqCst);
            if retry {
                tracing::info!(%session, "the executor lost its base snapshot, sending everything");
                self.set_acked(session, &executor_id, None);
                continue;
            }
            return Ok(self
                .complete(
                    entry,
                    &request,
                    &repo,
                    &rules,
                    &snapshot,
                    &executor_id,
                    finished,
                )
                .await);
        }
        Err(Outcome::failed("internal", "no attempt ended"))
    }

    /// Send one `exec_start` with its bundle and wait until the server stream is complete.
    #[allow(clippy::too_many_arguments)]
    async fn attempt(
        &self,
        entry: &Arc<Entry>,
        request: &ExecRequest,
        executor_id: &str,
        executor_name: &str,
        snapshot: &Snapshot,
        base: Option<&str>,
        bundle: Vec<u8>,
    ) -> Result<Finished, Outcome> {
        let session = entry.session;
        let wire = format!(
            "{}-{}",
            entry.id,
            self.counter.fetch_add(1, Ordering::Relaxed)
        );
        // Register before the request goes out, so that early output is not lost.
        entry.done.send_replace(false);
        *entry.progress.lock().expect("progress lock") = Progress {
            wire_id: wire.clone(),
            generation: self.requests.generation(),
            ..Progress::default()
        };
        self.wires
            .lock()
            .expect("wires lock")
            .insert(wire.clone(), entry.clone());

        let chunks: Vec<RunnerToServer> = bundle
            .chunks(CHUNK_SIZE)
            .enumerate()
            .map(|(index, data)| RunnerToServer::ExecBundleChunk {
                exec_id: wire.clone(),
                index: index as u32,
                data: base64::engine::general_purpose::STANDARD.encode(data),
            })
            .collect();
        let start = RunnerRequest::ExecStart {
            session_id: session,
            exec_id: wire.clone(),
            target: format!("id:{executor_id}"),
            snapshot: snapshot.commit.clone(),
            base: base.map(str::to_owned),
            bundle_chunks: chunks.len() as u32,
            forced_files: snapshot.forced.clone(),
            command: request.command.clone(),
            timeout_s: request.timeout_s,
            sync_back: request.sync_back,
        };
        let mut done = entry.done.subscribe();
        let mut aborted = entry.abort.subscribe();
        // Queue `exec_start` and the chunks. An abort during the upload ends it, and the
        // runner then cancels the exec. A cancel never goes before the `exec_start`: the
        // abort handler sends `exec_cancel` only after `started` is set, below.
        let upload = tokio::time::timeout(UPLOAD_LIMIT, self.requests.submit(start, chunks));
        let queued = tokio::select! {
            r = upload => Some(r),
            _ = wait_flag(&mut aborted) => None,
        };
        entry.started.store(true, Ordering::SeqCst);
        let pending = match queued {
            None => {
                self.cancel_wire(entry).await;
                return Err(cancelled());
            }
            Some(Err(_)) => {
                self.cancel_wire(entry).await;
                return Err(Outcome::failed(
                    "timeout",
                    "the upload of the bundle took too long",
                ));
            }
            Some(Ok(Err(e))) => {
                return Err(Outcome::failed("server_unreachable", request_error(e)));
            }
            Some(Ok(Ok(pending))) => pending,
        };
        if entry.cancelled.load(Ordering::SeqCst) {
            self.cancel_wire(entry).await;
        }
        let answer = tokio::select! {
            r = self.requests.wait(pending) => Some(r),
            _ = wait_flag(&mut done) => None,
        };
        match answer {
            Some(Ok(RunnerResponse::ExecAccepted { .. })) => {}
            Some(Ok(RunnerResponse::Error { code, message })) => {
                return Err(Outcome::failed(&code, message));
            }
            Some(Ok(_)) => {
                return Err(Outcome::failed(
                    "server_refused",
                    "the server sent an answer that was not expected",
                ));
            }
            Some(Err(e)) => {
                return Err(Outcome::failed("server_unreachable", request_error(e)));
            }
            // The stream ended before the answer (a failure in the server).
            None => {}
        }
        let limit = Duration::from_secs(u64::from(if request.timeout_s == 0 {
            DEFAULT_TIMEOUT_SECS
        } else {
            request.timeout_s
        })) + END_GRACE;
        let waited = tokio::time::timeout(limit, wait_flag(&mut done)).await;
        if waited.is_err() {
            self.cancel_wire(entry).await;
            self.wires.lock().expect("wires lock").remove(&wire);
            return Err(Outcome::failed(
                "timeout",
                "the executor did not end the command in time",
            ));
        }
        let progress = std::mem::take(&mut *entry.progress.lock().expect("progress lock"));
        self.wires.lock().expect("wires lock").remove(&wire);
        let retry_without_base = progress.exit.as_ref().is_some_and(|e| {
            !e.snapshot_applied && e.error.as_deref().is_some_and(|m| m != "cancelled")
        });
        Ok(Finished {
            progress,
            executor_name: executor_name.to_owned(),
            retry_without_base,
        })
    }

    /// Record the acknowledgement, merge the result and build the answer.
    #[allow(clippy::too_many_arguments)]
    async fn complete(
        &self,
        entry: &Arc<Entry>,
        request: &ExecRequest,
        repo: &Repo,
        rules: &SyncRules,
        snapshot: &Snapshot,
        executor_id: &str,
        finished: Finished,
    ) -> Outcome {
        let session = entry.session;
        let Finished {
            progress,
            executor_name,
            ..
        } = finished;
        let Some(exit) = progress.exit.clone() else {
            let (code, message) = progress
                .failed
                .clone()
                .unwrap_or(("internal".into(), "the exec ended without an exit".into()));
            if code == "cancelled" || entry.cancelled.load(Ordering::SeqCst) {
                return cancelled();
            }
            return Outcome::failed(&code, message);
        };
        if exit.snapshot_applied {
            self.set_acked(session, executor_id, Some(&snapshot.commit));
            // The ref keeps the base from the cleanup of old snapshot refs.
            if let Err(e) = repo
                .keep("acked", &session.to_string(), executor_id, &snapshot.commit)
                .await
            {
                tracing::warn!(error = %e, "cannot keep the acknowledged snapshot");
            }
        }
        let (output, truncated) = progress.output.text();
        let mut sync = None;
        let mut sync_note = None;
        if request.sync_back
            && let Some(commit) = &exit.result_commit
        {
            if progress.failed.is_some() || (progress.chunks.len() as u32) < exit.result_chunks {
                sync_note = Some(
                    "the result of sync_back did not arrive in full, so no file came back"
                        .to_owned(),
                );
            } else {
                let mut bundle = Vec::new();
                for part in progress.chunks.values() {
                    bundle.extend_from_slice(part);
                }
                let lock = self.lock_of(session);
                let _guard = lock.lock().await;
                let merged = async {
                    repo.import_result(&bundle, &snapshot.commit, commit)
                        .await?;
                    let _ = repo
                        .keep("results", &session.to_string(), "last", commit)
                        .await;
                    repo.merge_back(&snapshot.commit, commit, rules).await
                }
                .await;
                match merged {
                    Ok(report) => sync = Some(report),
                    Err(e) => {
                        sync_note = Some(format!("the result could not be merged: {e}"));
                    }
                }
            }
        } else if request.sync_back && exit.error.is_none() {
            sync_note = Some("the command changed no tracked file".to_owned());
        }
        let failure = exit.error.clone();
        let mut json = json!({
            "status": if exit.error.as_deref() == Some("cancelled") { "cancelled" } else { "done" },
            "target": executor_name,
            "exit_code": exit.code,
            "duration_ms": exit.duration_ms,
            "output": output,
            "output_truncated": truncated,
            "error": exit.error,
            "snapshot": snapshot.commit,
        });
        if request.sync_back {
            json["sync_back"] = sync_json(
                sync.as_ref(),
                sync_note.as_deref(),
                exit.result_commit.as_deref(),
                &session,
            );
        }
        Outcome {
            json,
            snapshot_applied: exit.snapshot_applied,
            failure,
        }
    }
}

struct Finished {
    progress: Progress,
    executor_name: String,
    /// The exec failed before the snapshot was applied: the base can be the cause.
    retry_without_base: bool,
}

/// Wait until the flag is `true`. The guard of the watch channel is not `Send`, so it must not
/// live across an await point of a spawned task.
async fn wait_flag(rx: &mut watch::Receiver<bool>) {
    let _ = rx.wait_for(|d| *d).await;
}

fn cancelled() -> Outcome {
    Outcome {
        json: json!({"status": "cancelled"}),
        snapshot_applied: false,
        failure: Some("cancelled".into()),
    }
}

fn sync_json(
    report: Option<&MergeReport>,
    note: Option<&str>,
    result_commit: Option<&str>,
    session: &SessionId,
) -> Value {
    let mut out = json!({
        "written": report.map(|r| r.written.clone()).unwrap_or_default(),
        "deleted": report.map(|r| r.deleted.clone()).unwrap_or_default(),
        "conflicts": report
            .map(|r| r.conflicts.iter().map(|c| json!({"path": c.path, "reason": c.reason})).collect::<Vec<_>>())
            .unwrap_or_default(),
    });
    if let Some(note) = note {
        out["note"] = json!(note);
    }
    if report.is_some_and(|r| !r.conflicts.is_empty()) && result_commit.is_some() {
        // The agent can read the runner version of a file with this ref.
        out["result_ref"] = json!(format!("refs/perry/results/{session}/last"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tail_keeps_the_end_and_cuts_on_a_character() {
        let mut tail = Tail::default();
        let text = "é".repeat(MAX_OUTPUT_CHARS + 10);
        tail.push(0, text.as_bytes());
        let (out, cut) = tail.text();
        assert!(cut);
        assert_eq!(out.chars().count(), MAX_OUTPUT_CHARS);
        assert!(out.chars().all(|c| c == 'é'));
        let mut short = Tail::default();
        short.push(0, b"hello ");
        short.push(6, b"world");
        assert_eq!(short.text(), ("hello world".to_owned(), false));
    }

    #[test]
    fn the_tail_drops_repeated_bytes_and_marks_a_gap() {
        let mut tail = Tail::default();
        tail.push(0, b"abcd");
        tail.push(2, b"cdef");
        assert_eq!(tail.text().0, "abcdef");
        tail.push(10, b"x");
        assert!(tail.text().0.contains("[some output was lost]"));
    }

    #[test]
    fn the_tail_memory_is_bounded() {
        let mut tail = Tail::default();
        let chunk = vec![b'a'; 100_000];
        for i in 0..50 {
            tail.push(i * 100_000, &chunk);
        }
        assert!(tail.bytes.len() <= OUTPUT_KEEP_BYTES * 2);
        let (text, cut) = tail.text();
        assert!(cut);
        assert_eq!(text.chars().count(), MAX_OUTPUT_CHARS);
    }
}
