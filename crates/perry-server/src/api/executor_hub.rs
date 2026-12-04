//! The live state of executors: connections, requests and the relay of execs (WI-088).
//!
//! The hub does no database access. One `std::sync::Mutex` guards all state. The lock is never
//! held across an `await`. Every send under the lock is non-blocking (an unbounded channel
//! to an executor, or `RunnerClient::exec_send` to the home runner), so the order of the
//! messages is the order of the calls.
//!
//! Rules:
//!
//! - An exec has two ids: the `exec_id` of the home runner (text, unique for a workspace
//!   connection) and the `RequestId` of the executor connection. The hub keeps the map.
//! - The runner sends `exec_bundle_chunk` messages right after the `exec_start` request, and the
//!   handler of the request runs in its own task. The pool calls [`ExecutorHub::begin`] in the
//!   order of the frames, so a chunk always finds its *pending* record. [`ExecutorHub::accept`]
//!   turns the record into an exec and sends the buffered chunks to the executor in order.
//! - The messages of an exec to the runner wait in an outbox until the pool has queued the
//!   response `exec_accepted` ([`ExecutorHub::responded`]). So the runner never sees output
//!   before the accept.
//! - An exec is complete after `exec_exit` and all result chunks. A lost executor connection
//!   ends each incomplete exec with `exec_failed` (`executor_lost`). A lost runner connection
//!   cancels the execs at the executors.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use perry_protocol::executor::{CHUNK_SIZE, ExecutorToServer, ForcedFile, ServerToExecutor};
use perry_protocol::runner::ServerToRunner;
use perry_protocol::{ExecutorId, RequestId, SessionId, WorkspaceId};
use tokio::sync::{Notify, mpsc, oneshot};

use super::runner::RunnerClient;

/// The most bundle chunks of one exec: 1 GiB of data in chunks of 512 KiB, with some room.
pub const MAX_BUNDLE_CHUNKS: u32 = 2560;

/// The time that the runner has to send all bundle chunks after the accept.
const BUNDLE_TIMEOUT: Duration = Duration::from_secs(300);

/// The longest text of a runner `exec_id`.
pub const MAX_EXEC_ID_BYTES: usize = 128;

/// The most base64 characters of one chunk (a chunk of [`CHUNK_SIZE`] bytes, with padding).
const MAX_CHUNK_B64: usize = CHUNK_SIZE.div_ceil(3) * 4;

/// The generation of one connection of an executor. A newer connection has a larger number.
pub type Generation = u64;

/// A failure of a request to an executor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RequestError {
    /// The executor is not connected.
    Offline,
    /// The executor did not answer in time.
    Timeout,
    /// The connection closed before the answer.
    Lost,
}

/// Why [`ExecutorHub::accept`] refused an exec.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AcceptError {
    Offline,
    /// The exec id is in use, or the chunks that arrived do not fit the request.
    Invalid(String),
}

/// What the executor needs to start an exec.
#[derive(Debug, Clone)]
pub struct ExecParams {
    pub workspace: WorkspaceId,
    pub session: SessionId,
    /// The id of the home runner.
    pub exec_id: String,
    pub bundle_chunks: u32,
    pub snapshot: String,
    pub forced_files: Vec<ForcedFile>,
    pub command: Option<String>,
    pub timeout_s: u32,
    pub sync_back: bool,
    /// The effective environment settings of the workspace (design-v9 section 11).
    pub env: std::collections::BTreeMap<String, String>,
}

struct LiveConn {
    generation: Generation,
    tx: mpsc::UnboundedSender<ServerToExecutor>,
    close: Arc<Notify>,
}

/// The buffer of an `exec_start` request that waits for its handler.
#[derive(Default)]
struct Pending {
    chunks: Vec<String>,
    cancelled: bool,
    /// The chunks were not in order or too large.
    broken: Option<String>,
}

enum Phase {
    Running,
    /// `exec_exit` came. `expect` result chunks follow. `next` is the next index.
    Exited {
        expect: u32,
        next: u32,
    },
}

struct Exec {
    executor: ExecutorId,
    generation: Generation,
    workspace: WorkspaceId,
    runner_exec: String,
    phase: Phase,
    /// The pool queued the response to the runner.
    released: bool,
    outbox: Vec<ServerToRunner>,
    /// The exec ended. The record stays only until the outbox is out.
    done: bool,
    bundle_expected: u32,
    bundle_next: u32,
}

struct Request {
    executor: ExecutorId,
    generation: Generation,
    reply: oneshot::Sender<ExecutorToServer>,
}

#[derive(Default)]
struct Inner {
    next_generation: Generation,
    next_request: u64,
    conns: HashMap<ExecutorId, LiveConn>,
    pending: HashMap<(WorkspaceId, String), Pending>,
    execs: HashMap<RequestId, Exec>,
    index: HashMap<(WorkspaceId, String), RequestId>,
    requests: HashMap<RequestId, Request>,
}

impl Inner {
    fn request_id(&mut self) -> RequestId {
        self.next_request += 1;
        RequestId(self.next_request)
    }
}

/// The result of [`ExecutorHub::connect`].
pub struct Connected {
    pub generation: Generation,
    /// Notified when the hub wants the socket closed (a replace, a revoke).
    pub close: Arc<Notify>,
    /// `true` when this connection replaced another one of the same executor.
    pub replaced: bool,
}

/// The hub. Make it with [`ExecutorHub::new`].
pub struct ExecutorHub {
    inner: Mutex<Inner>,
    runner: Arc<dyn RunnerClient>,
}

impl ExecutorHub {
    pub fn new(runner: Arc<dyn RunnerClient>) -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::default(),
            runner,
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    // ---- connections ----

    /// Register a connection that passed the handshake. A connection of the same executor that
    /// exists is replaced: its requests and execs fail now, and it gets the close signal.
    pub fn connect(
        &self,
        executor: ExecutorId,
        tx: mpsc::UnboundedSender<ServerToExecutor>,
    ) -> Connected {
        let mut inner = self.lock();
        inner.next_generation += 1;
        let generation = inner.next_generation;
        let close = Arc::new(Notify::new());
        let old = inner.conns.insert(
            executor,
            LiveConn {
                generation,
                tx,
                close: close.clone(),
            },
        );
        let replaced = old.is_some();
        if let Some(old) = old {
            old.close.notify_one();
            self.fail_connection(&mut inner, executor, old.generation);
        }
        Connected {
            generation,
            close,
            replaced,
        }
    }

    /// The connection ended. Returns `true` when it was the current one of the executor (the
    /// executor is offline now). A replaced connection returns `false`.
    pub fn disconnect(&self, executor: ExecutorId, generation: Generation) -> bool {
        let mut inner = self.lock();
        let current = inner
            .conns
            .get(&executor)
            .is_some_and(|c| c.generation == generation);
        if current {
            inner.conns.remove(&executor);
        }
        self.fail_connection(&mut inner, executor, generation);
        current
    }

    /// Ask the connection of an executor to close (a revoke).
    pub fn close(&self, executor: ExecutorId) {
        if let Some(conn) = self.lock().conns.get(&executor) {
            conn.close.notify_one();
        }
    }

    pub fn is_online(&self, executor: ExecutorId) -> bool {
        self.lock().conns.contains_key(&executor)
    }

    /// The executors that are connected now.
    pub fn online(&self) -> Vec<ExecutorId> {
        self.lock().conns.keys().copied().collect()
    }

    /// The generation of the current connection.
    pub fn generation(&self, executor: ExecutorId) -> Option<Generation> {
        self.lock().conns.get(&executor).map(|c| c.generation)
    }

    /// Send a message to the current connection. `false` when the executor is offline.
    pub fn send(&self, executor: ExecutorId, msg: ServerToExecutor) -> bool {
        self.lock()
            .conns
            .get(&executor)
            .is_some_and(|c| c.tx.send(msg).is_ok())
    }

    /// Fail the requests and the execs of a connection that is gone. The caller holds the lock.
    fn fail_connection(&self, inner: &mut Inner, executor: ExecutorId, generation: Generation) {
        // The senders drop, so the waiting callers get `Lost`.
        inner
            .requests
            .retain(|_, r| !(r.executor == executor && r.generation == generation));
        let lost: Vec<RequestId> = inner
            .execs
            .iter()
            .filter(|(_, e)| e.executor == executor && e.generation == generation && !e.done)
            .map(|(id, _)| *id)
            .collect();
        for id in lost {
            self.end_exec(
                inner,
                id,
                Some(ServerToRunner::ExecFailed {
                    exec_id: inner.execs[&id].runner_exec.clone(),
                    code: "executor_lost".to_owned(),
                    message: "the executor lost its connection to the server".to_owned(),
                }),
            );
        }
    }

    // ---- requests to an executor ----

    /// Send a request and wait for the answer. `build` gets the request id.
    pub async fn request(
        &self,
        executor: ExecutorId,
        build: impl FnOnce(RequestId) -> ServerToExecutor,
        timeout: Duration,
    ) -> Result<ExecutorToServer, RequestError> {
        let (id, rx) = {
            let mut inner = self.lock();
            let Some(conn) = inner.conns.get(&executor) else {
                return Err(RequestError::Offline);
            };
            let generation = conn.generation;
            let tx = conn.tx.clone();
            let id = inner.request_id();
            let (reply, rx) = oneshot::channel();
            if tx.send(build(id)).is_err() {
                return Err(RequestError::Offline);
            }
            inner.requests.insert(
                id,
                Request {
                    executor,
                    generation,
                    reply,
                },
            );
            (id, rx)
        };
        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(answer)) => Ok(answer),
            Ok(Err(_)) => Err(RequestError::Lost),
            Err(_) => {
                self.lock().requests.remove(&id);
                Err(RequestError::Timeout)
            }
        }
    }

    /// The answer to a request. Returns `false` when nobody waits for it.
    pub fn reply(&self, executor: ExecutorId, id: RequestId, msg: ExecutorToServer) -> bool {
        let mut inner = self.lock();
        if inner
            .requests
            .get(&id)
            .is_none_or(|r| r.executor != executor)
        {
            return false;
        }
        match inner.requests.remove(&id) {
            Some(request) => request.reply.send(msg).is_ok(),
            None => false,
        }
    }

    /// A new request id, for a message that gets no answer through [`ExecutorHub::request`].
    pub fn next_request_id(&self) -> RequestId {
        self.lock().request_id()
    }

    // ---- the relay: from the home runner ----

    /// A request `exec_start` arrived. Call it in the order of the runner frames.
    pub fn begin(&self, workspace: WorkspaceId, exec_id: &str) {
        self.lock()
            .pending
            .entry((workspace, exec_id.to_owned()))
            .or_default();
    }

    /// The handler of `exec_start` ended. Drop the pending record when it is still here.
    pub fn finish_pending(&self, workspace: WorkspaceId, exec_id: &str) {
        self.lock().pending.remove(&(workspace, exec_id.to_owned()));
    }

    /// A bundle chunk of the runner.
    pub fn runner_chunk(&self, workspace: WorkspaceId, exec_id: String, index: u32, data: String) {
        let mut inner = self.lock();
        let key = (workspace, exec_id);
        if let Some(&id) = inner.index.get(&key) {
            let Some(exec) = inner.execs.get_mut(&id) else {
                return;
            };
            if exec.done || index < exec.bundle_next {
                return; // A repeat or a late chunk. Ignore it.
            }
            if index != exec.bundle_next
                || data.len() > MAX_CHUNK_B64
                || exec.bundle_next >= exec.bundle_expected
            {
                // A gap, an oversized chunk or too many chunks: the bundle cannot be right.
                let executor = exec.executor;
                if let Some(conn) = inner.conns.get(&executor) {
                    let _ = conn.tx.send(ServerToExecutor::ExecCancel { id });
                }
                self.end_exec(
                    &mut inner,
                    id,
                    Some(ServerToRunner::ExecFailed {
                        exec_id: key.1,
                        code: "bundle_incomplete".to_owned(),
                        message: "the bundle chunks are not in order, too many or too large"
                            .to_owned(),
                    }),
                );
                return;
            }
            exec.bundle_next += 1;
            let executor = exec.executor;
            if let Some(conn) = inner.conns.get(&executor) {
                let _ = conn
                    .tx
                    .send(ServerToExecutor::BundleChunk { id, index, data });
            }
            return;
        }
        if let Some(pending) = inner.pending.get_mut(&key) {
            if pending.broken.is_some() {
                return;
            }
            if index as usize != pending.chunks.len()
                || data.len() > MAX_CHUNK_B64
                || pending.chunks.len() >= MAX_BUNDLE_CHUNKS as usize
            {
                pending.broken = Some("the bundle chunks are not in order or too large".to_owned());
                pending.chunks.clear();
                return;
            }
            pending.chunks.push(data);
        }
        // An unknown exec: the request was refused. Ignore the chunk.
    }

    /// The runner cancels an exec.
    pub fn runner_cancel(&self, workspace: WorkspaceId, exec_id: String) {
        let mut inner = self.lock();
        let key = (workspace, exec_id);
        if let Some(&id) = inner.index.get(&key) {
            let Some(exec) = inner.execs.get(&id) else {
                return;
            };
            if exec.done || matches!(exec.phase, Phase::Exited { .. }) {
                return; // A cancel after the exit has no effect.
            }
            if let Some(conn) = inner.conns.get(&exec.executor) {
                let _ = conn.tx.send(ServerToExecutor::ExecCancel { id });
            }
            return;
        }
        if let Some(pending) = inner.pending.get_mut(&key) {
            pending.cancelled = true;
        }
    }

    /// The connection of the home runner of a workspace ended. Cancel its execs at the
    /// executors and forget them.
    pub fn runner_disconnected(&self, workspace: WorkspaceId) {
        let mut inner = self.lock();
        inner.pending.retain(|(ws, _), _| *ws != workspace);
        let ids: Vec<RequestId> = inner
            .execs
            .iter()
            .filter(|(_, e)| e.workspace == workspace)
            .map(|(id, _)| *id)
            .collect();
        for id in ids {
            let exec = &inner.execs[&id];
            if !exec.done
                && matches!(exec.phase, Phase::Running)
                && let Some(conn) = inner.conns.get(&exec.executor)
            {
                let _ = conn.tx.send(ServerToExecutor::ExecCancel { id });
            }
            // No message to a runner that is gone.
            let exec = inner.execs.remove(&id).expect("listed above");
            inner.index.remove(&(exec.workspace, exec.runner_exec));
        }
    }

    /// Turn the pending record of an exec into a running exec and send it to the executor.
    pub fn accept(
        self: &Arc<Self>,
        executor: ExecutorId,
        params: ExecParams,
    ) -> Result<(), AcceptError> {
        let mut inner = self.lock();
        let key = (params.workspace, params.exec_id.clone());
        if inner.index.contains_key(&key) {
            return Err(AcceptError::Invalid("the exec id is in use".to_owned()));
        }
        // `begin` made the record when the request arrived. A missing record means that the
        // runner connection ended since then: the exec has no runner to serve.
        let Some(pending) = inner.pending.remove(&key) else {
            return Err(AcceptError::Invalid(
                "the executor connection ended before the exec started".to_owned(),
            ));
        };
        if let Some(why) = pending.broken {
            return Err(AcceptError::Invalid(why));
        }
        if pending.chunks.len() as u64 > u64::from(params.bundle_chunks) {
            return Err(AcceptError::Invalid(
                "more bundle chunks than the request says".to_owned(),
            ));
        }
        let Some(conn) = inner.conns.get(&executor) else {
            return Err(AcceptError::Offline);
        };
        let (generation, tx) = (conn.generation, conn.tx.clone());
        let id = inner.request_id();
        let mut exec = Exec {
            executor,
            generation,
            workspace: params.workspace,
            runner_exec: params.exec_id.clone(),
            phase: Phase::Running,
            released: false,
            outbox: Vec::new(),
            done: false,
            bundle_expected: params.bundle_chunks,
            bundle_next: pending.chunks.len() as u32,
        };
        if pending.cancelled {
            // A cancel before the accept ends the exec without the executor.
            exec.done = true;
            exec.outbox.push(ServerToRunner::ExecFailed {
                exec_id: params.exec_id,
                code: "cancelled".to_owned(),
                message: "the exec was cancelled before it started".to_owned(),
            });
            inner.execs.insert(id, exec);
            inner.index.insert(key, id);
            return Ok(());
        }
        let sent = tx.send(ServerToExecutor::ExecStart {
            id,
            workspace_id: params.workspace,
            session_id: params.session,
            bundle_chunks: params.bundle_chunks,
            snapshot: params.snapshot,
            forced_files: params.forced_files,
            command: params.command,
            timeout_s: params.timeout_s,
            sync_back: params.sync_back,
            env: params.env,
        });
        if sent.is_err() {
            return Err(AcceptError::Offline);
        }
        for (index, data) in pending.chunks.into_iter().enumerate() {
            let _ = tx.send(ServerToExecutor::BundleChunk {
                id,
                index: index as u32,
                data,
            });
        }
        inner.execs.insert(id, exec);
        inner.index.insert(key, id);
        if params.bundle_chunks > exec_bundle_next(&inner, id) {
            let hub = Arc::downgrade(self);
            tokio::spawn(async move {
                tokio::time::sleep(BUNDLE_TIMEOUT).await;
                if let Some(hub) = hub.upgrade() {
                    hub.bundle_deadline(id);
                }
            });
        }
        Ok(())
    }

    /// The runner did not send all chunks in time.
    fn bundle_deadline(&self, id: RequestId) {
        let mut inner = self.lock();
        let Some(exec) = inner.execs.get(&id) else {
            return;
        };
        if exec.done || exec.bundle_next >= exec.bundle_expected {
            return;
        }
        if let Some(conn) = inner.conns.get(&exec.executor) {
            let _ = conn.tx.send(ServerToExecutor::ExecCancel { id });
        }
        let exec_id = exec.runner_exec.clone();
        self.end_exec(
            &mut inner,
            id,
            Some(ServerToRunner::ExecFailed {
                exec_id,
                code: "bundle_incomplete".to_owned(),
                message: "the executor did not send all bundle chunks".to_owned(),
            }),
        );
    }

    /// The pool queued the response to `exec_start`: let the messages of the exec go to the
    /// runner.
    pub fn responded(&self, workspace: WorkspaceId, exec_id: &str) {
        let mut inner = self.lock();
        let Some(&id) = inner.index.get(&(workspace, exec_id.to_owned())) else {
            return;
        };
        let Some(exec) = inner.execs.get_mut(&id) else {
            return;
        };
        exec.released = true;
        for msg in std::mem::take(&mut exec.outbox) {
            self.runner.exec_send(exec.workspace, msg);
        }
        if exec.done {
            let exec = inner.execs.remove(&id).expect("found above");
            inner.index.remove(&(exec.workspace, exec.runner_exec));
        }
    }

    // ---- the relay: from the executor ----

    /// A message of an executor about an exec. `msg` is `exec_output`, `exec_exit`,
    /// `result_chunk` or an `error` with an id of an exec. Other messages are ignored.
    pub fn from_executor(
        &self,
        executor: ExecutorId,
        generation: Generation,
        msg: ExecutorToServer,
    ) {
        let mut inner = self.lock();
        let id = match &msg {
            ExecutorToServer::ExecOutput { id, .. }
            | ExecutorToServer::ExecExit { id, .. }
            | ExecutorToServer::ResultChunk { id, .. } => *id,
            ExecutorToServer::Error { id: Some(id), .. } => *id,
            _ => return,
        };
        let Some(exec) = inner.execs.get_mut(&id) else {
            return;
        };
        if exec.executor != executor || exec.generation != generation || exec.done {
            return;
        }
        let exec_id = exec.runner_exec.clone();
        match msg {
            ExecutorToServer::ExecOutput { seq, data, .. } => {
                if matches!(exec.phase, Phase::Running) {
                    self.to_runner(
                        &mut inner,
                        id,
                        ServerToRunner::ExecOutput { exec_id, seq, data },
                    );
                }
            }
            ExecutorToServer::ExecExit {
                code,
                duration_ms,
                snapshot_applied,
                result_bundle_chunks,
                result_commit,
                error,
                ..
            } => {
                if !matches!(exec.phase, Phase::Running) {
                    return;
                }
                let chunks = result_bundle_chunks.filter(|n| *n > 0);
                exec.phase = Phase::Exited {
                    expect: chunks.unwrap_or(0),
                    next: 0,
                };
                let msg = ServerToRunner::ExecExit {
                    exec_id,
                    code,
                    duration_ms,
                    snapshot_applied,
                    result_commit,
                    result_chunks: result_bundle_chunks,
                    error,
                };
                if chunks.is_some() {
                    self.to_runner(&mut inner, id, msg);
                } else {
                    self.end_exec(&mut inner, id, Some(msg));
                }
            }
            ExecutorToServer::ResultChunk { index, data, .. } => {
                let Phase::Exited { expect, next } = &mut exec.phase else {
                    return;
                };
                if index != *next || data.len() > MAX_CHUNK_B64 {
                    self.end_exec(
                        &mut inner,
                        id,
                        Some(ServerToRunner::ExecFailed {
                            exec_id,
                            code: "executor_lost".to_owned(),
                            message: "the executor sent the result bundle in a wrong order"
                                .to_owned(),
                        }),
                    );
                    return;
                }
                *next += 1;
                let last = *next >= *expect;
                let msg = ServerToRunner::ExecResultChunk {
                    exec_id,
                    index,
                    data,
                };
                if last {
                    self.end_exec(&mut inner, id, Some(msg));
                } else {
                    self.to_runner(&mut inner, id, msg);
                }
            }
            ExecutorToServer::Error { code, message, .. } => {
                self.end_exec(
                    &mut inner,
                    id,
                    Some(ServerToRunner::ExecFailed {
                        exec_id,
                        code: "internal".to_owned(),
                        message: format!("the executor refused the exec with `{code}`: {message}"),
                    }),
                );
            }
            _ => {}
        }
    }

    /// Send or queue a message for the runner of an exec. The caller holds the lock.
    fn to_runner(&self, inner: &mut Inner, id: RequestId, msg: ServerToRunner) {
        let Some(exec) = inner.execs.get_mut(&id) else {
            return;
        };
        if exec.released {
            self.runner.exec_send(exec.workspace, msg);
        } else {
            exec.outbox.push(msg);
        }
    }

    /// Send the last message of an exec and forget it. The caller holds the lock. The record
    /// stays until the outbox is out, when the runner has not got the response yet.
    fn end_exec(&self, inner: &mut Inner, id: RequestId, last: Option<ServerToRunner>) {
        if let Some(msg) = last {
            self.to_runner(inner, id, msg);
        }
        let Some(exec) = inner.execs.get_mut(&id) else {
            return;
        };
        if exec.released || exec.outbox.is_empty() {
            let exec = inner.execs.remove(&id).expect("found above");
            inner.index.remove(&(exec.workspace, exec.runner_exec));
        } else {
            exec.done = true;
        }
    }

    /// The number of execs that the hub holds (for tests).
    pub fn exec_count(&self) -> usize {
        self.lock().execs.len()
    }

    /// The number of pending records (for tests).
    pub fn pending_count(&self) -> usize {
        self.lock().pending.len()
    }
}

fn exec_bundle_next(inner: &Inner, id: RequestId) -> u32 {
    inner.execs.get(&id).map_or(0, |e| e.bundle_next)
}
