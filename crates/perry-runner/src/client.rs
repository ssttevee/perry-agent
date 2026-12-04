//! Server-side client of the runner protocol (feature `client`).
//!
//! [`RunnerClient`] keeps one WebSocket connection to a runner daemon.
//!
//! - It connects, sends `hello`, and reconnects with capped exponential backoff and jitter.
//! - It gives each request a unique [`RequestId`] and matches the response by that ID.
//! - It delivers events, state changes and UI requests on one bounded channel ([`ClientEvent`]).
//! - It tracks the last `seq` of each known session. It drops duplicate events. After a
//!   reconnect, and after a jump in `seq`, it resyncs the session on its own.
//!
//! Rules for callers:
//!
//! - A request that a disconnect or a timeout interrupts fails with
//!   [`ClientError::Disconnected`] or [`ClientError::Timeout`]. The runner can have done the
//!   work. The client never repeats a request on its own. Check the state and ask again.
//! - A [`ClientEvent::Gap`] means that the runner buffer lost events. Reload the session
//!   entries (pi `get_entries`) and then follow the live events.
//! - A [`ClientEvent::SessionUnknown`] means that the runner has no such session (for example
//!   after a runner restart). Send `start_session` again. The client resets the `seq` of it.
//! - When the event channel is full, the client drops the event. It does not advance the
//!   `seq` of the session. The next event shows the jump, and the client resyncs.
//!   So a slow reader gets all events, later.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use perry_protocol::client_ws::ResyncStatus;
use perry_protocol::rest::UiResponse;
use perry_protocol::runner::{
    FsOp, FsResult, GitOp, GitResult, LayerFile, RunnerRequest, RunnerResponse, RunnerSecrets,
    RunnerToServer, ServerToRunner,
};
use perry_protocol::{
    ModelInfo, RUNNER_PROTOCOL_VERSION, RequestId, SessionId, SessionStatus, TerminalExitReason,
    TerminalId,
};
use serde_json::Value;
use tokio::sync::{mpsc, oneshot, watch};
use tokio_tungstenite::tungstenite::Message;

/// Settings of a [`RunnerClient`].
#[derive(Clone)]
pub struct ClientConfig {
    /// The runner URL, for example `ws://perry-ws-<id>:7070`.
    pub url: String,
    /// The runner token. Never logged.
    pub token: String,
    /// Time for the connect and the handshake.
    pub connect_timeout: Duration,
    /// Time to wait for the response to a request. Default 60 s.
    pub request_timeout: Duration,
    /// Time to wait for the response to a `git` request. Default 10 minutes.
    pub git_timeout: Duration,
    /// How often the client sends `ping`. Default 15 s.
    pub ping_interval: Duration,
    /// The client closes a connection that sent nothing for this long. Default 45 s.
    pub idle_timeout: Duration,
    /// The first and the largest wait between connect attempts.
    pub backoff_min: Duration,
    pub backoff_max: Duration,
    /// Capacity of the event channel.
    pub event_queue: usize,
}

impl ClientConfig {
    /// Settings with defaults.
    pub fn new(url: impl Into<String>, token: impl Into<String>) -> Self {
        Self {
            url: url.into(),
            token: token.into(),
            connect_timeout: Duration::from_secs(10),
            request_timeout: Duration::from_secs(60),
            git_timeout: Duration::from_secs(600),
            ping_interval: Duration::from_secs(15),
            idle_timeout: Duration::from_secs(45),
            backoff_min: Duration::from_millis(250),
            backoff_max: Duration::from_secs(10),
            event_queue: 4096,
        }
    }
}

impl fmt::Debug for ClientConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ClientConfig")
            .field("url", &self.url)
            .field("token", &"<redacted>")
            .finish_non_exhaustive()
    }
}

/// Errors of a request.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ClientError {
    /// The client has no connection. The request was not sent.
    #[error("not connected to the runner")]
    NotConnected,
    /// The connection ended after the request was sent. The outcome is unknown.
    #[error("the connection ended before the response arrived (outcome unknown)")]
    Disconnected,
    /// No response in time. The outcome is unknown.
    #[error("no response in time (outcome unknown)")]
    Timeout,
    /// The runner answered with an error.
    #[error("runner error {code}: {message}")]
    Remote { code: String, message: String },
    /// The client was shut down.
    #[error("the client is shut down")]
    Closed,
    /// The runner sent a response of the wrong kind.
    #[error("unexpected response from the runner")]
    UnexpectedResponse,
}

/// The state of the connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectionState {
    Connecting,
    Connected { runner_version: String },
    Disconnected,
}

/// Something that the runner told the client. Delivered in order.
#[derive(Debug, Clone, PartialEq)]
pub enum ClientEvent {
    /// The handshake worked. The client resyncs the tracked sessions next.
    Connected {
        runner_version: String,
        /// The ID of the runner process (see `hello_ack`). It changes after a restart.
        boot_id: Option<String>,
        /// The build id of the runner (see `hello_ack`). `None` for an old runner.
        build: Option<String>,
    },
    /// The connection ended. The client reconnects.
    Disconnected,
    /// One pi event. `replay` is true when it comes from a resync.
    SessionEvent {
        session_id: SessionId,
        /// The epoch of the stream. `seq` is only valid inside one epoch. The client
        /// resets its tracked `seq` when the epoch changes.
        epoch: Option<String>,
        seq: u64,
        event: Value,
        replay: bool,
    },
    /// The process state of a session changed.
    SessionState {
        session_id: SessionId,
        status: SessionStatus,
        process_alive: bool,
        last_seq: u64,
        epoch: Option<String>,
    },
    /// Raw pi `extension_ui_request`.
    UiRequest {
        session_id: SessionId,
        request: Value,
    },
    /// The runner buffer lost events. Reload the entries of the session.
    /// The client now follows events after `last_seq`.
    Gap {
        session_id: SessionId,
        last_seq: u64,
        epoch: Option<String>,
    },
    /// The runner does not know the session. Send `start_session` again.
    SessionUnknown { session_id: SessionId },
    /// An error that no request caused (for example a rejected `hello`).
    Error { code: String, message: String },
    /// A request of the runner. Answer it with [`RunnerClient::respond`], from another task:
    /// the reader of the event channel must not wait for the answer.
    Request { rid: String, body: RunnerRequest },
    /// Live output of a terminal. `offset` is the byte offset of the first byte. A client
    /// that watches terminals uses the offsets to find lost output.
    TerminalOutput {
        terminal_id: TerminalId,
        offset: u64,
        data: Vec<u8>,
    },
    /// The PTY size of a terminal changed. It is in order with `TerminalOutput`. The new size
    /// applies before the output byte at `offset`.
    TerminalResized {
        terminal_id: TerminalId,
        offset: u64,
        cols: u16,
        rows: u16,
    },
    /// A terminal ended. It is the last event of this terminal.
    TerminalExited {
        terminal_id: TerminalId,
        code: Option<i32>,
        reason: TerminalExitReason,
    },
    /// One chunk of the bundle of an `exec_start` request (WI-088). It comes after the
    /// `Request` event of the same `exec_id`, in order.
    ExecBundleChunk {
        exec_id: String,
        index: u32,
        data: String,
    },
    /// The runner cancels an exec (WI-088).
    ExecCancel { exec_id: String },
}

/// The title, creator and time of a terminal that the runner keeps.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TerminalOpenMeta {
    pub title: Option<String>,
    pub created_by: Option<perry_protocol::UserId>,
    pub created_at: Option<String>,
}

/// The answer to [`RunnerClient::terminal_subscribe`]: the kept output of a terminal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalReplay {
    /// The byte offset of the first byte of `data`.
    pub offset: u64,
    pub data: Vec<u8>,
    /// The PTY size at `offset`. `None` when the runner does not send sizes.
    pub start_size: Option<perry_protocol::terminal::TerminalSize>,
    /// The resizes inside the replay.
    pub resizes: Vec<perry_protocol::terminal::TerminalResizeAt>,
}

/// Parameters of [`RunnerClient::start_session`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct StartSession {
    pub session_id: Option<SessionId>,
    pub cwd: String,
    pub pi_session_file: Option<String>,
    pub model: Option<String>,
    pub env: BTreeMap<String, String>,
    /// The session is a delegate (the pi process has no `delegate` tool).
    pub delegate: bool,
    /// Fork the new session from this pi session file (a side chat). See
    /// `ServerToRunner::StartSession::fork_from`.
    pub fork_from: Option<String>,
    /// The parent of a side chat. See `ServerToRunner::StartSession::side_chat_of`.
    pub side_chat_of: Option<perry_protocol::runner::SideChatOf>,
}

/// The answer to `start_session`: the data for the `sessions` index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionStarted {
    pub pi_session_id: Option<String>,
    pub pi_session_file: Option<String>,
    /// The epoch of the session event stream, if the runner sent it.
    pub epoch: Option<String>,
    /// The newest `seq` of the session when the runner answered.
    pub last_seq: Option<u64>,
    /// The fork point of a side chat that the runner forked in this start.
    pub fork_entry_id: Option<String>,
}

/// Parameters of [`RunnerClient::fork_session`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ForkSession {
    pub cwd: String,
    /// The pi session file of the session to fork from.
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
    pub epoch: Option<String>,
    pub last_seq: Option<u64>,
    pub text: String,
}

/// The answer to `resync`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResyncOutcome {
    pub status: ResyncStatus,
    pub last_seq: u64,
    pub epoch: Option<String>,
}

#[derive(Debug, Default)]
struct Track {
    last_seq: u64,
    /// The epoch of `last_seq`. `None` until the runner tells it.
    epoch: Option<String>,
    /// The `id` of the resync that runs for this session.
    resync: Option<RequestId>,
}

type Reply = oneshot::Sender<Result<RunnerToServer, ClientError>>;
type ReplayReply = oneshot::Sender<Result<Replayed, ClientError>>;

/// The answer to [`RunnerClient::replay`]: the events and the result of the resync.
#[derive(Debug, Clone, PartialEq)]
pub struct Replayed {
    /// The events after `since_seq`, in `seq` order. Empty for a gap.
    pub events: Vec<(u64, Value)>,
    pub status: ResyncStatus,
    pub last_seq: u64,
    pub epoch: Option<String>,
}

/// The position of the event stream just before a command ran.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Watermark {
    pub epoch: Option<String>,
    pub last_seq: Option<u64>,
    /// The pi queue at `last_seq` (for `get_entries`). `None` for an older runner.
    pub queue: Option<perry_protocol::QueuedPrompts>,
}

impl Track {
    /// Learn the epoch of an incoming message. Return true when it is a new epoch: the
    /// numbers start again, so the tracked `seq` and the running resync are void.
    fn observe_epoch(&mut self, epoch: &Option<String>) -> bool {
        let Some(new) = epoch else { return false };
        match &self.epoch {
            None => {
                self.epoch = Some(new.clone());
                false
            }
            Some(old) if old == new => false,
            Some(_) => {
                self.epoch = Some(new.clone());
                self.last_seq = 0;
                self.resync = None;
                true
            }
        }
    }
}

enum Cmd {
    Request {
        id: RequestId,
        msg: ServerToRunner,
        reply: Reply,
        /// For a resync: the session and the `since_seq`.
        resync: Option<(SessionId, u64)>,
    },
    /// A resync that returns its events to the caller. It does not change the tracking.
    Replay {
        id: RequestId,
        msg: ServerToRunner,
        reply: ReplayReply,
    },
    /// A message without a response (`terminal_input`, `terminal_resize`, or the answer to a
    /// runner request). It is dropped when the connection is down.
    Send(ServerToRunner),
    Forget(RequestId),
    Shutdown,
}

struct Shared {
    next_id: AtomicU64,
    tracked: Mutex<HashMap<SessionId, Track>>,
    state: watch::Sender<ConnectionState>,
    /// Counts the connections that reached `Connected`. It grows before the state changes.
    generation: AtomicU64,
}

/// A handle to the runner connection. Clone it to share it.
#[derive(Clone)]
pub struct RunnerClient {
    cmds: mpsc::UnboundedSender<Cmd>,
    shared: Arc<Shared>,
    config: Arc<ClientConfig>,
}

impl RunnerClient {
    /// Start the connection task and return at once. The task connects in the
    /// background and keeps trying. Use [`wait_connected`](Self::wait_connected) to wait.
    ///
    /// Call it inside a Tokio runtime. The channel carries all [`ClientEvent`]s.
    pub fn spawn(config: ClientConfig) -> (Self, mpsc::Receiver<ClientEvent>) {
        let (events_tx, events_rx) = mpsc::channel(config.event_queue.max(1));
        let (cmds_tx, cmds_rx) = mpsc::unbounded_channel();
        let (state, _) = watch::channel(ConnectionState::Connecting);
        let shared = Arc::new(Shared {
            next_id: AtomicU64::new(1),
            tracked: Mutex::new(HashMap::new()),
            state,
            generation: AtomicU64::new(0),
        });
        let config = Arc::new(config);
        tokio::spawn(actor(config.clone(), cmds_rx, shared.clone(), events_tx));
        (
            Self {
                cmds: cmds_tx,
                shared,
                config,
            },
            events_rx,
        )
    }

    /// [`spawn`](Self::spawn) and wait for the first connection (`connect_timeout`).
    pub async fn connect(
        config: ClientConfig,
    ) -> Result<(Self, mpsc::Receiver<ClientEvent>), ClientError> {
        let timeout = config.connect_timeout;
        let (client, events) = Self::spawn(config);
        client.wait_connected(timeout).await?;
        Ok((client, events))
    }

    /// Wait until the client is connected.
    pub async fn wait_connected(&self, timeout: Duration) -> Result<(), ClientError> {
        let mut rx = self.shared.state.subscribe();
        let wait = async {
            loop {
                if matches!(*rx.borrow_and_update(), ConnectionState::Connected { .. }) {
                    return Ok(());
                }
                if rx.changed().await.is_err() {
                    return Err(ClientError::Closed);
                }
            }
        };
        tokio::time::timeout(timeout, wait)
            .await
            .map_err(|_| ClientError::NotConnected)?
    }

    /// The number of connections that reached `Connected` so far (1 for the first).
    ///
    /// The client raises it before it sets the state to `Connected`. A caller that sees the
    /// state `Connected` and then reads the generation gets the generation of that connection,
    /// or of a newer one.
    pub fn generation(&self) -> u64 {
        self.shared.generation.load(Ordering::SeqCst)
    }

    /// The current connection state.
    pub fn state(&self) -> ConnectionState {
        self.shared.state.borrow().clone()
    }

    /// Watch the connection state.
    pub fn watch_state(&self) -> watch::Receiver<ConnectionState> {
        self.shared.state.subscribe()
    }

    /// Tell the client the last `seq` that the server has for a session (0 for none).
    /// After each reconnect the client resyncs tracked sessions from this `seq`.
    /// The client also tracks each session that it starts or sees events of.
    pub fn track_session(&self, session_id: SessionId, last_seq: u64) {
        self.track_session_in(session_id, last_seq, None);
    }

    /// Like [`track_session`](Self::track_session). `epoch` is the epoch that `last_seq`
    /// belongs to. With `Some`, a later event of another epoch resets the tracked `seq`.
    pub fn track_session_in(&self, session_id: SessionId, last_seq: u64, epoch: Option<String>) {
        let mut tracked = self.shared.tracked.lock().expect("tracked lock");
        let t = tracked.entry(session_id).or_default();
        t.epoch = epoch;
        t.last_seq = last_seq;
        t.resync = None;
    }

    /// The epoch of the tracked session, if the client knows it.
    pub fn tracked_epoch(&self, session_id: SessionId) -> Option<String> {
        self.shared
            .tracked
            .lock()
            .expect("tracked lock")
            .get(&session_id)
            .and_then(|t| t.epoch.clone())
    }

    /// Stop tracking a session (for example after the archive).
    pub fn untrack_session(&self, session_id: SessionId) {
        self.shared
            .tracked
            .lock()
            .expect("tracked lock")
            .remove(&session_id);
    }

    /// The last `seq` that the client delivered for a session.
    pub fn last_seq(&self, session_id: SessionId) -> Option<u64> {
        self.shared
            .tracked
            .lock()
            .expect("tracked lock")
            .get(&session_id)
            .map(|t| t.last_seq)
    }

    async fn request(
        &self,
        build: impl FnOnce(RequestId) -> ServerToRunner,
        timeout: Duration,
        resync: Option<(SessionId, u64)>,
    ) -> Result<RunnerToServer, ClientError> {
        let id = RequestId(self.shared.next_id.fetch_add(1, Ordering::Relaxed));
        let (reply, rx) = oneshot::channel();
        let msg = build(id);
        self.cmds
            .send(Cmd::Request {
                id,
                msg,
                reply,
                resync,
            })
            .map_err(|_| ClientError::Closed)?;
        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err(ClientError::Closed),
            Err(_) => {
                let _ = self.cmds.send(Cmd::Forget(id));
                Err(ClientError::Timeout)
            }
        }
    }

    /// Make a new pi session from a user message of the session file of another session
    /// (WI-064). An older runner answers with the error code `unsupported`.
    pub async fn fork_session(
        &self,
        session_id: SessionId,
        params: ForkSession,
    ) -> Result<SessionForked, ClientError> {
        let ForkSession {
            cwd,
            parent_pi_session_file,
            entry_id,
            model,
            env,
        } = params;
        let resp = self
            .request(
                |id| ServerToRunner::ForkSession {
                    id,
                    session_id,
                    cwd,
                    parent_pi_session_file,
                    entry_id,
                    model,
                    env,
                },
                self.config.request_timeout,
                None,
            )
            .await?;
        match resp {
            RunnerToServer::SessionForked {
                pi_session_id,
                pi_session_file,
                epoch,
                last_seq,
                text,
                ..
            } => {
                self.shared
                    .tracked
                    .lock()
                    .expect("tracked lock")
                    .entry(session_id)
                    .or_default()
                    .observe_epoch(&epoch);
                Ok(SessionForked {
                    pi_session_id,
                    pi_session_file,
                    epoch,
                    last_seq,
                    text,
                })
            }
            _ => Err(ClientError::UnexpectedResponse),
        }
    }

    /// Start (or resume) a pi session.
    pub async fn start_session(
        &self,
        session_id: SessionId,
        params: StartSession,
    ) -> Result<SessionStarted, ClientError> {
        let StartSession {
            cwd,
            pi_session_file,
            model,
            env,
            delegate,
            fork_from,
            side_chat_of,
            ..
        } = params;
        let resp = self
            .request(
                |id| ServerToRunner::StartSession {
                    id,
                    session_id,
                    cwd,
                    pi_session_file,
                    model,
                    env,
                    delegate,
                    fork_from,
                    side_chat_of,
                },
                self.config.request_timeout,
                None,
            )
            .await?;
        match resp {
            RunnerToServer::SessionStarted {
                pi_session_id,
                pi_session_file,
                epoch,
                last_seq,
                fork_entry_id,
                ..
            } => {
                self.shared
                    .tracked
                    .lock()
                    .expect("tracked lock")
                    .entry(session_id)
                    .or_default()
                    .observe_epoch(&epoch);
                Ok(SessionStarted {
                    pi_session_id,
                    pi_session_file,
                    epoch,
                    last_seq,
                    fork_entry_id,
                })
            }
            _ => Err(ClientError::UnexpectedResponse),
        }
    }

    /// Stop the pi process of a session.
    pub async fn stop_session(&self, session_id: SessionId) -> Result<(), ClientError> {
        let r = self
            .request(
                |id| ServerToRunner::StopSession { id, session_id },
                self.config.request_timeout,
                None,
            )
            .await?;
        expect_ack(r)
    }

    /// Send a pi RPC command. Returns the raw pi response record.
    pub async fn rpc(&self, session_id: SessionId, command: Value) -> Result<Value, ClientError> {
        Ok(self.rpc_marked(session_id, command).await?.0)
    }

    /// Like [`rpc`](Self::rpc). Also returns the position of the event stream just before the
    /// runner sent the command (`None` fields for an older runner). Live events continue
    /// after it. The response can already include some of them.
    pub async fn rpc_marked(
        &self,
        session_id: SessionId,
        command: Value,
    ) -> Result<(Value, Watermark), ClientError> {
        // A compaction and a user bash command answer only when they end.
        let slow = matches!(
            command.get("type").and_then(Value::as_str),
            Some("compact" | "bash")
        );
        let timeout = if slow {
            SLOW_REQUEST_TIMEOUT.max(self.config.request_timeout)
        } else {
            self.config.request_timeout
        };
        let r = self
            .request(
                |id| ServerToRunner::Rpc {
                    id,
                    session_id,
                    command,
                },
                timeout,
                None,
            )
            .await?;
        match r {
            RunnerToServer::RpcResult {
                response,
                epoch,
                last_seq,
                queue,
                ..
            } => Ok((
                response,
                Watermark {
                    epoch,
                    last_seq,
                    queue,
                },
            )),
            _ => Err(ClientError::UnexpectedResponse),
        }
    }

    /// Remove a session in the runner: stop its process and drop its events. A session that
    /// the runner does not know is a success. The client stops to track the session.
    pub async fn remove_session(&self, session_id: SessionId) -> Result<(), ClientError> {
        let r = self
            .request(
                |id| ServerToRunner::RemoveSession { id, session_id },
                self.config.request_timeout,
                None,
            )
            .await?;
        expect_ack(r)?;
        self.untrack_session(session_id);
        Ok(())
    }

    /// Start a shell on a PTY in the runner (design-v2 section 8.3).
    pub async fn terminal_open(
        &self,
        terminal_id: TerminalId,
        session_id: SessionId,
        cwd: String,
        cols: u16,
        rows: u16,
    ) -> Result<(), ClientError> {
        self.terminal_open_with(
            terminal_id,
            session_id,
            cwd,
            cols,
            rows,
            TerminalOpenMeta::default(),
        )
        .await
    }

    /// Like [`RunnerClient::terminal_open`], with the data that the runner keeps for
    /// [`RunnerClient::terminal_list`].
    pub async fn terminal_open_with(
        &self,
        terminal_id: TerminalId,
        session_id: SessionId,
        cwd: String,
        cols: u16,
        rows: u16,
        meta: TerminalOpenMeta,
    ) -> Result<(), ClientError> {
        let r = self
            .request(
                |id| ServerToRunner::TerminalOpen {
                    id,
                    terminal_id,
                    session_id,
                    cwd,
                    cols,
                    rows,
                    title: meta.title.clone(),
                    created_by: meta.created_by,
                    created_at: meta.created_at.clone(),
                },
                self.config.request_timeout,
                None,
            )
            .await?;
        expect_ack(r)
    }

    /// The terminals that the runner holds (for the registry after a server restart).
    pub async fn terminal_list(&self) -> Result<Vec<perry_protocol::Terminal>, ClientError> {
        let r = self
            .request(
                |id| ServerToRunner::TerminalList { id },
                self.config.request_timeout,
                None,
            )
            .await?;
        match r {
            RunnerToServer::TerminalListResult { terminals, .. } => Ok(terminals),
            _ => Err(ClientError::UnexpectedResponse),
        }
    }

    /// Write bytes to a terminal. The call does not wait for the runner. Input that the
    /// client sends while the connection is down is lost.
    pub fn terminal_input(&self, terminal_id: TerminalId, data: &[u8]) -> Result<(), ClientError> {
        self.cmds
            .send(Cmd::Send(ServerToRunner::TerminalInput {
                terminal_id,
                data: perry_protocol::terminal::encode(data),
            }))
            .map_err(|_| ClientError::Closed)
    }

    /// Set the size of a terminal. The call does not wait for the runner.
    pub fn terminal_resize(
        &self,
        terminal_id: TerminalId,
        cols: u16,
        rows: u16,
    ) -> Result<(), ClientError> {
        self.cmds
            .send(Cmd::Send(ServerToRunner::TerminalResize {
                terminal_id,
                cols,
                rows,
            }))
            .map_err(|_| ClientError::Closed)
    }

    /// End a terminal. An unknown terminal is a success.
    pub async fn terminal_close(&self, terminal_id: TerminalId) -> Result<(), ClientError> {
        let r = self
            .request(
                |id| ServerToRunner::TerminalClose { id, terminal_id },
                self.config.request_timeout,
                None,
            )
            .await?;
        expect_ack(r)
    }

    /// Watch a terminal on this connection and get its replay. The first call also starts
    /// the live [`ClientEvent::TerminalOutput`] events. A later call gives a new replay and
    /// the live events go on. Skip the live bytes that are before the end of the replay.
    /// The runner answers `unknown_terminal` for a terminal that it does not have.
    pub async fn terminal_subscribe(
        &self,
        terminal_id: TerminalId,
    ) -> Result<TerminalReplay, ClientError> {
        let r = self
            .request(
                |id| ServerToRunner::TerminalSubscribe { id, terminal_id },
                self.config.request_timeout,
                None,
            )
            .await?;
        match r {
            RunnerToServer::TerminalReplay {
                offset,
                data,
                start_size,
                resizes,
                ..
            } => {
                let data = perry_protocol::terminal::decode(&data)
                    .ok_or(ClientError::UnexpectedResponse)?;
                Ok(TerminalReplay {
                    offset,
                    data,
                    start_size,
                    resizes,
                })
            }
            _ => Err(ClientError::UnexpectedResponse),
        }
    }

    /// Stop the live output of a terminal on this connection.
    pub async fn terminal_unsubscribe(&self, terminal_id: TerminalId) -> Result<(), ClientError> {
        let r = self
            .request(
                |id| ServerToRunner::TerminalUnsubscribe { id, terminal_id },
                self.config.request_timeout,
                None,
            )
            .await?;
        expect_ack(r)
    }

    /// Answer an extension UI request.
    pub async fn ui_response(
        &self,
        session_id: SessionId,
        request_id: impl Into<String>,
        response: UiResponse,
    ) -> Result<(), ClientError> {
        let request_id = request_id.into();
        let r = self
            .request(
                |id| ServerToRunner::UiResponse {
                    id,
                    session_id,
                    request_id,
                    response,
                },
                self.config.request_timeout,
                None,
            )
            .await?;
        expect_ack(r)
    }

    /// Replay the events after `since_seq`. The events arrive on the event channel
    /// (with `replay: true`) before this call returns.
    pub async fn resync(
        &self,
        session_id: SessionId,
        since_seq: u64,
    ) -> Result<ResyncOutcome, ClientError> {
        let r = self
            .request(
                |id| ServerToRunner::Resync {
                    id,
                    session_id,
                    since_seq,
                    epoch: self.tracked_epoch(session_id),
                },
                self.config.request_timeout,
                Some((session_id, since_seq)),
            )
            .await?;
        match r {
            RunnerToServer::ResyncResult {
                status,
                last_seq,
                epoch,
                ..
            } => Ok(ResyncOutcome {
                status,
                last_seq,
                epoch,
            }),
            _ => Err(ClientError::UnexpectedResponse),
        }
    }

    /// Ask for the events after `since_seq` and return them with the result.
    ///
    /// `epoch` is the epoch that `since_seq` belongs to. The runner answers `Gap` when it has
    /// another epoch. `None` means unknown: the runner trusts `since_seq`.
    ///
    /// Unlike [`resync`](Self::resync), this call does not use the event channel and it does
    /// not change the tracked `seq` of the session. The events are the answer to this one
    /// request, so a slow event reader cannot lose them. Use it to answer a client resync.
    /// For a gap the result has no events and the status `Gap`.
    pub async fn replay(
        &self,
        session_id: SessionId,
        since_seq: u64,
        epoch: Option<String>,
    ) -> Result<Replayed, ClientError> {
        let id = RequestId(self.shared.next_id.fetch_add(1, Ordering::Relaxed));
        let (reply, rx) = oneshot::channel();
        let msg = ServerToRunner::Resync {
            id,
            session_id,
            since_seq,
            epoch,
        };
        self.cmds
            .send(Cmd::Replay { id, msg, reply })
            .map_err(|_| ClientError::Closed)?;
        match tokio::time::timeout(self.config.request_timeout, rx).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err(ClientError::Closed),
            Err(_) => {
                let _ = self.cmds.send(Cmd::Forget(id));
                Err(ClientError::Timeout)
            }
        }
    }

    /// Run a git operation.
    pub async fn git(&self, op: GitOp) -> Result<GitResult, ClientError> {
        let r = self
            .request(
                |id| ServerToRunner::Git { id, op },
                self.config.git_timeout,
                None,
            )
            .await?;
        match r {
            RunnerToServer::GitResult { result, .. } => Ok(result),
            _ => Err(ClientError::UnexpectedResponse),
        }
    }

    /// Run a file system operation in the directory `cwd` of a session.
    pub async fn fs(&self, cwd: String, op: FsOp) -> Result<FsResult, ClientError> {
        let r = self
            .request(
                |id| ServerToRunner::Fs { id, cwd, op },
                self.config.git_timeout,
                None,
            )
            .await?;
        match r {
            RunnerToServer::FsResult { result, .. } => Ok(result),
            _ => Err(ClientError::UnexpectedResponse),
        }
    }

    /// Make or remove a chat directory (WI-046). Both are idempotent.
    pub async fn chat_dir(&self, op: perry_protocol::runner::ChatDirOp) -> Result<(), ClientError> {
        let r = self
            .request(
                |id| ServerToRunner::ChatDir { id, op },
                self.config.request_timeout,
                None,
            )
            .await?;
        match r {
            RunnerToServer::Ack { .. } => Ok(()),
            _ => Err(ClientError::UnexpectedResponse),
        }
    }

    /// Store a chunk of an uploaded file, or remove an uploaded file (WI-071).
    pub async fn attachment(
        &self,
        op: perry_protocol::runner::AttachmentOp,
    ) -> Result<(), ClientError> {
        let r = self
            .request(
                |id| ServerToRunner::Attachment { id, op },
                self.config.request_timeout,
                None,
            )
            .await?;
        match r {
            RunnerToServer::Ack { .. } => Ok(()),
            _ => Err(ClientError::UnexpectedResponse),
        }
    }

    /// Stage a chunk of an imported file, abort an import (both answer `ack`), or install the
    /// staged files (`commit`, answer `session_imported`). See
    /// [`perry_protocol::runner::ImportOp`].
    pub async fn import_session(
        &self,
        op: perry_protocol::runner::ImportOp,
    ) -> Result<Option<(String, String)>, ClientError> {
        let r = self
            .request(
                |id| ServerToRunner::ImportSession { id, op },
                self.config.request_timeout,
                None,
            )
            .await?;
        match r {
            RunnerToServer::Ack { .. } => Ok(None),
            RunnerToServer::SessionImported {
                pi_session_id,
                pi_session_file,
                ..
            } => Ok(Some((pi_session_id, pi_session_file))),
            _ => Err(ClientError::UnexpectedResponse),
        }
    }

    /// List the models of pi in `cwd`, with the thinking levels of each model.
    pub async fn models(&self, cwd: String) -> Result<Vec<ModelInfo>, ClientError> {
        let r = self
            .request(
                |id| ServerToRunner::Models { id, cwd },
                self.config.request_timeout,
                None,
            )
            .await?;
        match r {
            RunnerToServer::ModelsResult { models, .. } => Ok(models),
            _ => Err(ClientError::UnexpectedResponse),
        }
    }

    /// List the slash commands of pi in `cwd`.
    pub async fn commands(
        &self,
        cwd: String,
    ) -> Result<Vec<perry_protocol::SlashCommand>, ClientError> {
        let r = self
            .request(
                |id| ServerToRunner::Commands { id, cwd },
                self.config.request_timeout,
                None,
            )
            .await?;
        match r {
            RunnerToServer::CommandsResult { commands, .. } => Ok(commands),
            _ => Err(ClientError::UnexpectedResponse),
        }
    }

    /// Describe the extensions and packages that a pi session in `cwd` loads (WI-059).
    pub async fn extensions(
        &self,
        cwd: String,
    ) -> Result<perry_protocol::ExtensionsInfo, ClientError> {
        let r = self
            .request(
                |id| ServerToRunner::Extensions { id, cwd },
                self.config.request_timeout,
                None,
            )
            .await?;
        match r {
            RunnerToServer::ExtensionsResult { info, .. } => Ok(info),
            _ => Err(ClientError::UnexpectedResponse),
        }
    }

    /// Read the HTML export of a session.
    pub async fn read_export(&self, session_id: SessionId) -> Result<String, ClientError> {
        let r = self
            .request(
                |id| ServerToRunner::ReadExport { id, session_id },
                self.config.request_timeout,
                None,
            )
            .await?;
        match r {
            RunnerToServer::ExportResult { html, .. } => Ok(html),
            _ => Err(ClientError::UnexpectedResponse),
        }
    }

    /// Read one page of a session file of this workspace (WI-146). The runner starts no pi.
    pub async fn read_thread_file(
        &self,
        file: String,
        status: String,
        before: Option<usize>,
        limit: Option<usize>,
        max_chars_per_item: Option<usize>,
    ) -> Result<serde_json::Value, ClientError> {
        let r = self
            .request(
                |id| ServerToRunner::ReadThreadFile {
                    id,
                    file,
                    status,
                    before,
                    limit,
                    max_chars_per_item,
                },
                self.config.request_timeout,
                None,
            )
            .await?;
        match r {
            RunnerToServer::ThreadFileResult { page, .. } => Ok(page),
            _ => Err(ClientError::UnexpectedResponse),
        }
    }

    /// Search session files of this workspace (WI-146). Returns the hits and whether the runner
    /// stopped early.
    pub async fn search_thread_files(
        &self,
        query: String,
        files: Vec<perry_protocol::runner::SearchFile>,
        limit: u32,
    ) -> Result<(Vec<perry_protocol::runner::ThreadFileHit>, bool), ClientError> {
        let r = self
            .request(
                |id| ServerToRunner::SearchThreadFiles {
                    id,
                    query,
                    files,
                    limit,
                },
                self.config.request_timeout,
                None,
            )
            .await?;
        match r {
            RunnerToServer::ThreadFilesSearchResult {
                hits, incomplete, ..
            } => Ok((hits, incomplete)),
            _ => Err(ClientError::UnexpectedResponse),
        }
    }

    /// Read or search files under a root of this workspace (WI-154). The root is a worktree or a
    /// project checkout. Returns the result of the runner.
    pub async fn read_workspace_files(
        &self,
        root: String,
        path: String,
        query: Option<String>,
        offset: Option<usize>,
        limit: Option<usize>,
    ) -> Result<serde_json::Value, ClientError> {
        let r = self
            .request(
                |id| ServerToRunner::ReadWorkspaceFiles {
                    id,
                    root,
                    path,
                    query,
                    offset,
                    limit,
                },
                self.config.request_timeout,
                None,
            )
            .await?;
        match r {
            RunnerToServer::WorkspaceFilesResult { result, .. } => Ok(result),
            _ => Err(ClientError::UnexpectedResponse),
        }
    }

    /// Restart the idle pi process of a session on the same session file.
    pub async fn reload_session(&self, session_id: SessionId) -> Result<(), ClientError> {
        let r = self
            .request(
                |id| ServerToRunner::ReloadSession { id, session_id },
                self.config.request_timeout,
                None,
            )
            .await?;
        match r {
            RunnerToServer::Ack { .. } => Ok(()),
            _ => Err(ClientError::UnexpectedResponse),
        }
    }

    /// Read the JSON Schema files of the pi package in the runner (WI-057).
    ///
    /// Returns the pi version, the settings schema and the models schema (when it exists).
    pub async fn pi_schemas(&self) -> Result<perry_protocol::runner::PiSchemas, ClientError> {
        let r = self
            .request(
                |id| ServerToRunner::PiSchemas { id },
                self.config.request_timeout,
                None,
            )
            .await?;
        match r {
            RunnerToServer::PiSchemasResult {
                pi_version,
                settings,
                models,
                ..
            } => Ok(perry_protocol::runner::PiSchemas {
                pi_version,
                settings,
                models,
            }),
            _ => Err(ClientError::UnexpectedResponse),
        }
    }

    /// Ask a model endpoint for its model ids through the runner (WI-139).
    ///
    /// `api_key` goes to `base_url` as a bearer token. `None` sends no key.
    pub async fn list_provider_models(
        &self,
        base_url: String,
        api_key: Option<String>,
    ) -> Result<Vec<String>, ClientError> {
        let r = self
            .request(
                |id| ServerToRunner::ListProviderModels {
                    id,
                    base_url,
                    api_key: api_key.map(perry_protocol::runner::ApiKey),
                },
                self.config.request_timeout,
                None,
            )
            .await?;
        match r {
            RunnerToServer::ListProviderModelsResult { model_ids, .. } => Ok(model_ids),
            _ => Err(ClientError::UnexpectedResponse),
        }
    }

    /// Write layer files and build the agent dir again.
    pub async fn write_layers(&self, files: Vec<LayerFile>) -> Result<(), ClientError> {
        let r = self
            .request(
                |id| ServerToRunner::WriteLayers { id, files },
                self.config.request_timeout,
                None,
            )
            .await?;
        expect_ack(r)
    }

    /// Replace both layers and the secrets, and build the agent dir.
    pub async fn sync_config(
        &self,
        layers: Vec<LayerFile>,
        secrets: RunnerSecrets,
        env: Option<BTreeMap<String, String>>,
    ) -> Result<(), ClientError> {
        let r = self
            .request(
                |id| ServerToRunner::SyncConfig {
                    id,
                    layers,
                    secrets,
                    env,
                },
                self.config.request_timeout,
                None,
            )
            .await?;
        expect_ack(r)
    }

    /// Replace the SSH keys of the workspace agent (WI-164).
    pub async fn set_ssh_keys(
        &self,
        keys: Vec<perry_protocol::runner::RunnerSshKey>,
        unlock_ttl_secs: u64,
    ) -> Result<(), ClientError> {
        let r = self
            .request(
                |id| ServerToRunner::SetSshKeys {
                    id,
                    keys,
                    unlock_ttl_secs,
                },
                self.config.request_timeout,
                None,
            )
            .await?;
        expect_ack(r)
    }

    /// Replace the user keys of a private session (WI-164). An empty list removes its agent.
    pub async fn set_session_ssh_keys(
        &self,
        session_id: SessionId,
        keys: Vec<perry_protocol::runner::RunnerSshKey>,
    ) -> Result<(), ClientError> {
        let r = self
            .request(
                |id| ServerToRunner::SetSessionSshKeys {
                    id,
                    session_id,
                    keys,
                },
                self.config.request_timeout,
                None,
            )
            .await?;
        expect_ack(r)
    }

    /// Replace the dotfiles of the workspace (the full effective set).
    pub async fn sync_dotfiles(
        &self,
        files: Vec<perry_protocol::dotfiles::DotfileEntry>,
    ) -> Result<(), ClientError> {
        let r = self
            .request(
                |id| ServerToRunner::SyncDotfiles { id, files },
                self.config.request_timeout,
                None,
            )
            .await?;
        expect_ack(r)
    }

    /// Answer a runner request ([`ClientEvent::Request`]). The answer goes out on the
    /// connection that is up now. When the connection is down, the runner has already failed
    /// the request with `disconnected`, so the answer is dropped.
    pub fn respond(&self, rid: impl Into<String>, result: RunnerResponse) {
        let msg = ServerToRunner::Response {
            rid: rid.into(),
            result,
        };
        let _ = self.cmds.send(Cmd::Send(msg));
    }

    /// Send a message that has no response (the exec messages of design-v6: `exec_output`,
    /// `exec_exit`, `exec_result_chunk` and `exec_failed`). The message is dropped when the
    /// connection is down. Returns `false` when the client task is gone.
    pub fn send(&self, msg: ServerToRunner) -> bool {
        self.cmds.send(Cmd::Send(msg)).is_ok()
    }

    /// Make the runner sync a snapshot of a session to an executor (`executor_sync`,
    /// design-v6 section 6.2). The call waits for the answer up to `timeout`. A failure of the
    /// runner is `ClientError::Rejected` with its code (for example `offline`, `forbidden`,
    /// `executor_lost`, `snapshot_failed`, `sync_failed` or `unsupported`).
    pub async fn executor_sync(
        &self,
        session_id: SessionId,
        executor_id: perry_protocol::ExecutorId,
        timeout: Duration,
    ) -> Result<(), ClientError> {
        let r = self
            .request(
                |id| ServerToRunner::ExecutorSync {
                    id,
                    session_id,
                    executor_id,
                },
                timeout,
                None,
            )
            .await?;
        expect_ack(r)
    }

    /// Check the connection.
    pub async fn ping(&self) -> Result<(), ClientError> {
        let r = self
            .request(
                |id| ServerToRunner::Ping { id },
                self.config.request_timeout,
                None,
            )
            .await?;
        match r {
            RunnerToServer::Pong { .. } => Ok(()),
            _ => Err(ClientError::UnexpectedResponse),
        }
    }

    /// Close the connection and stop the task. Requests in flight fail with `Disconnected`.
    pub async fn shutdown(&self) {
        let _ = self.cmds.send(Cmd::Shutdown);
        let mut rx = self.shared.state.subscribe();
        let _ = tokio::time::timeout(Duration::from_secs(5), async {
            while *rx.borrow_and_update() != ConnectionState::Disconnected {
                if rx.changed().await.is_err() {
                    break;
                }
            }
        })
        .await;
    }
}

fn expect_ack(r: RunnerToServer) -> Result<(), ClientError> {
    match r {
        RunnerToServer::Ack { .. } => Ok(()),
        _ => Err(ClientError::UnexpectedResponse),
    }
}

// ---- the connection task ----

type Ws =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

enum Pending {
    User(Reply),
    Replay(ReplayReply, Vec<(u64, Value)>),
    Auto(SessionId),
    Ping,
}

enum Exit {
    Shutdown,
    Lost,
}

fn jitter(base: Duration) -> Duration {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.subsec_nanos());
    // A factor from 0.75 to 1.25.
    let factor = 750 + u64::from(nanos % 500);
    base.mul_f64(factor as f64 / 1000.0)
}

type Hello = (Ws, String, Option<String>, Option<String>);

async fn connect_and_hello(config: &ClientConfig) -> Result<Hello, (String, String)> {
    let fail = |code: &str, message: String| (code.to_owned(), message);
    let attempt = async {
        let (mut ws, _) = tokio_tungstenite::connect_async_with_config(
            config.url.as_str(),
            Some(crate::link::websocket_config()),
            false,
        )
        .await
        .map_err(|e| fail("connect_failed", e.to_string()))?;
        let hello = ServerToRunner::Hello {
            token: config.token.clone(),
            protocol: RUNNER_PROTOCOL_VERSION,
        };
        let text = serde_json::to_string(&hello).expect("hello serializes");
        ws.send(Message::text(text))
            .await
            .map_err(|e| fail("connect_failed", e.to_string()))?;
        loop {
            match ws.next().await {
                Some(Ok(Message::Text(t))) => {
                    return match serde_json::from_str::<RunnerToServer>(t.as_str()) {
                        Ok(RunnerToServer::HelloAck {
                            runner_version,
                            protocol,
                            boot_id,
                            build,
                        }) => {
                            if protocol == RUNNER_PROTOCOL_VERSION {
                                Ok((ws, runner_version, boot_id, build))
                            } else {
                                Err(fail(
                                    "protocol_mismatch",
                                    format!("runner protocol {protocol}"),
                                ))
                            }
                        }
                        Ok(RunnerToServer::Error { code, message, .. }) => Err((code, message)),
                        _ => Err(fail("bad_handshake", "unexpected first message".into())),
                    };
                }
                Some(Ok(Message::Close(_))) | None | Some(Err(_)) => {
                    return Err(fail("connect_failed", "closed during the handshake".into()));
                }
                Some(Ok(_)) => {}
            }
        }
    };
    tokio::time::timeout(config.connect_timeout, attempt)
        .await
        .unwrap_or_else(|_| Err(fail("connect_timeout", "no hello_ack in time".into())))
}

async fn actor(
    config: Arc<ClientConfig>,
    mut cmds: mpsc::UnboundedReceiver<Cmd>,
    shared: Arc<Shared>,
    events: mpsc::Sender<ClientEvent>,
) {
    let mut backoff = config.backoff_min;
    loop {
        shared.state.send_replace(ConnectionState::Connecting);
        let result = {
            let mut connecting = Box::pin(connect_and_hello(&config));
            loop {
                tokio::select! {
                    r = &mut connecting => break r,
                    cmd = cmds.recv() => match cmd {
                        None | Some(Cmd::Shutdown) => {
                            shared.state.send_replace(ConnectionState::Disconnected);
                            return;
                        }
                        Some(Cmd::Request { reply, .. }) => {
                            let _ = reply.send(Err(ClientError::NotConnected));
                        }
                        Some(Cmd::Replay { reply, .. }) => {
                            let _ = reply.send(Err(ClientError::NotConnected));
                        }
                        Some(Cmd::Send(_) | Cmd::Forget(_)) => {}
                    },
                }
            }
        };
        match result {
            Ok((ws, runner_version, boot_id, build)) => {
                backoff = config.backoff_min;
                shared.generation.fetch_add(1, Ordering::SeqCst);
                shared.state.send_replace(ConnectionState::Connected {
                    runner_version: runner_version.clone(),
                });
                let _ = events
                    .send(ClientEvent::Connected {
                        runner_version,
                        boot_id,
                        build,
                    })
                    .await;
                let exit = run_connection(ws, &config, &mut cmds, &shared, &events).await;
                shared.state.send_replace(ConnectionState::Disconnected);
                let _ = events.send(ClientEvent::Disconnected).await;
                if matches!(exit, Exit::Shutdown) {
                    return;
                }
            }
            Err((code, message)) => {
                // The message has no token. It comes from the transport or from the runner.
                tracing::warn!(%code, %message, "cannot connect to the runner");
                shared.state.send_replace(ConnectionState::Disconnected);
                let _ = events.try_send(ClientEvent::Error { code, message });
            }
        }
        // Wait before the next attempt. Fail requests meanwhile.
        let wait = tokio::time::sleep(jitter(backoff));
        tokio::pin!(wait);
        loop {
            tokio::select! {
                () = &mut wait => break,
                cmd = cmds.recv() => match cmd {
                    None | Some(Cmd::Shutdown) => {
                        shared.state.send_replace(ConnectionState::Disconnected);
                        return;
                    }
                    Some(Cmd::Request { reply, .. }) => {
                        let _ = reply.send(Err(ClientError::NotConnected));
                    }
                    Some(Cmd::Replay { reply, .. }) => {
                        let _ = reply.send(Err(ClientError::NotConnected));
                    }
                    Some(Cmd::Send(_) | Cmd::Forget(_)) => {}
                },
            }
        }
        backoff = (backoff * 2).min(config.backoff_max);
    }
}

struct Conn<'a> {
    shared: &'a Shared,
    events: &'a mpsc::Sender<ClientEvent>,
    pending: HashMap<RequestId, Pending>,
    /// Messages to send after handling a frame.
    outbox: Vec<ServerToRunner>,
    /// Sessions with missing events that wait for room in the event channel.
    dirty: HashSet<SessionId>,
    /// Control events (state, UI requests, gaps, terminal output) that did not fit in the
    /// channel.
    /// They must not be lost. The client sends them when there is room, in order.
    backlog: VecDeque<ClientEvent>,
}

/// The most control events that the client keeps for a slow reader.
/// How long the client waits for a compaction or a user bash command.
const SLOW_REQUEST_TIMEOUT: Duration = Duration::from_secs(30 * 60);

const BACKLOG_LIMIT: usize = 4096;

impl Conn<'_> {
    fn next_id(&self) -> RequestId {
        RequestId(self.shared.next_id.fetch_add(1, Ordering::Relaxed))
    }

    /// Send the backlog while the channel has room.
    fn flush(&mut self) {
        while let Some(front) = self.backlog.pop_front() {
            if let Err(e) = self.events.try_send(front) {
                self.backlog.push_front(e.into_inner());
                break;
            }
        }
    }

    /// Deliver a session event. Return false when the channel is full.
    /// The caller then marks the session dirty. The event stays in the runner buffer.
    fn emit(&mut self, event: ClientEvent) -> bool {
        self.flush();
        self.backlog.is_empty() && self.events.try_send(event).is_ok()
    }

    /// Deliver a control event. It waits in the backlog when the channel is full.
    fn emit_control(&mut self, event: ClientEvent) {
        if self.backlog.len() >= BACKLOG_LIMIT {
            // Drop the oldest event that can be lost. A state change is replaced by a newer
            // one. A client finds lost terminal output with the offsets. A runner request
            // must stay: the runner waits for its answer. Drop it last.
            let lost = [
                |e: &ClientEvent| matches!(e, ClientEvent::SessionState { .. }),
                |e: &ClientEvent| matches!(e, ClientEvent::TerminalOutput { .. }),
                |e: &ClientEvent| !matches!(e, ClientEvent::Request { .. }),
                |_: &ClientEvent| true,
            ]
            .iter()
            .find_map(|keep| self.backlog.iter().position(keep));
            if let Some(i) = lost {
                self.backlog.remove(i);
            }
        }
        self.backlog.push_back(event);
        self.flush();
    }

    fn start_auto_resync(&mut self, session_id: SessionId, track: &mut Track) {
        let id = self.next_id();
        track.resync = Some(id);
        self.pending.insert(id, Pending::Auto(session_id));
        self.outbox.push(ServerToRunner::Resync {
            id,
            session_id,
            since_seq: track.last_seq,
            epoch: track.epoch.clone(),
        });
    }

    fn on_session_event(
        &mut self,
        session_id: SessionId,
        epoch: Option<String>,
        seq: u64,
        event: Value,
        replay_of: Option<RequestId>,
    ) {
        if let Some(id) = replay_of
            && let Some(Pending::Replay(_, events)) = self.pending.get_mut(&id)
        {
            events.push((seq, event));
            return;
        }
        let shared = self.shared;
        let mut tracked = shared.tracked.lock().expect("tracked lock");
        let track = tracked.entry(session_id).or_default();
        let replay = replay_of.is_some();
        if replay {
            // A replay counts only while its resync runs. Check this before the epoch: a
            // late replay of an old epoch must not reset the tracking of the new epoch.
            if track.resync != replay_of {
                return;
            }
            track.observe_epoch(&epoch);
        } else {
            // A new epoch resets the tracked `seq` and the running resync. This is not a
            // guess from the numbers.
            track.observe_epoch(&epoch);
        }
        if !replay && track.resync.is_some() {
            // The replay covers this event.
            return;
        }
        if seq <= track.last_seq {
            return;
        }
        if seq == track.last_seq + 1 {
            let delivered = self.emit(ClientEvent::SessionEvent {
                session_id,
                epoch,
                seq,
                event,
                replay,
            });
            if delivered {
                track.last_seq = seq;
            } else {
                // The channel is full. The event stays in the runner buffer.
                self.dirty.insert(session_id);
            }
            return;
        }
        // A jump in `seq`: ask for the missing events.
        if !replay && track.resync.is_none() {
            if self.events.capacity() > 0 {
                self.start_auto_resync(session_id, track);
            } else {
                self.dirty.insert(session_id);
            }
        }
    }

    fn on_frame(&mut self, text: &str) {
        let Ok(msg) = serde_json::from_str::<RunnerToServer>(text) else {
            tracing::warn!("the runner sent a message that is not valid");
            return;
        };
        match msg {
            RunnerToServer::HelloAck { .. } => {}
            RunnerToServer::ExecBundleChunk {
                exec_id,
                index,
                data,
            } => self.emit_control(ClientEvent::ExecBundleChunk {
                exec_id,
                index,
                data,
            }),
            RunnerToServer::ExecCancel { exec_id } => {
                self.emit_control(ClientEvent::ExecCancel { exec_id })
            }
            RunnerToServer::SessionEvent {
                session_id,
                epoch,
                seq,
                event,
                replay_of,
            } => self.on_session_event(session_id, epoch, seq, event, replay_of),
            RunnerToServer::SessionState {
                session_id,
                status,
                process_alive,
                last_seq,
                epoch,
            } => {
                self.emit_control(ClientEvent::SessionState {
                    session_id,
                    status,
                    process_alive,
                    last_seq,
                    epoch: epoch.clone(),
                });
                // A state with a newer `last_seq` than we have shows lost events
                // (the runner receiver lagged). Ask for them.
                let shared = self.shared;
                let mut tracked = shared.tracked.lock().expect("tracked lock");
                if let Some(track) = tracked.get_mut(&session_id)
                    && {
                        track.observe_epoch(&epoch);
                        track.resync.is_none()
                    }
                    && last_seq > track.last_seq
                {
                    if self.events.capacity() > 0 && self.backlog.is_empty() {
                        self.start_auto_resync(session_id, track);
                    } else {
                        self.dirty.insert(session_id);
                    }
                }
            }
            RunnerToServer::UiRequest {
                session_id,
                request,
            } => {
                self.emit_control(ClientEvent::UiRequest {
                    session_id,
                    request,
                });
            }
            RunnerToServer::Request { rid, body } => {
                self.emit_control(ClientEvent::Request { rid, body });
            }
            RunnerToServer::ResyncResult {
                id,
                session_id,
                status,
                last_seq,
                epoch,
            } => {
                if matches!(self.pending.get(&id), Some(Pending::Replay(..))) {
                    if let Some(Pending::Replay(reply, mut events)) = self.pending.remove(&id) {
                        events.sort_by_key(|(seq, _)| *seq);
                        events.dedup_by_key(|(seq, _)| *seq);
                        let _ = reply.send(Ok(Replayed {
                            events,
                            status,
                            last_seq,
                            epoch,
                        }));
                    }
                    return;
                }
                {
                    let shared = self.shared;
                    let mut tracked = shared.tracked.lock().expect("tracked lock");
                    if let Some(t) = tracked.get_mut(&session_id)
                        && t.resync == Some(id)
                    {
                        t.resync = None;
                        if status == ResyncStatus::Gap {
                            // The runner buffer cannot serve us. Follow from its newest
                            // event, in its epoch.
                            t.last_seq = last_seq;
                            if epoch.is_some() {
                                t.epoch.clone_from(&epoch);
                            }
                        } else {
                            t.observe_epoch(&epoch);
                            if last_seq > t.last_seq {
                                // The channel was full and some replayed events were
                                // dropped. Ask again when there is room.
                                self.dirty.insert(session_id);
                            }
                        }
                    }
                }
                if status == ResyncStatus::Gap {
                    self.emit_control(ClientEvent::Gap {
                        session_id,
                        last_seq,
                        epoch: epoch.clone(),
                    });
                }
                self.resolve(
                    id,
                    Ok(RunnerToServer::ResyncResult {
                        id,
                        session_id,
                        status,
                        last_seq,
                        epoch,
                    }),
                );
            }
            RunnerToServer::Error {
                id: None,
                code,
                message,
            } => {
                tracing::warn!(%code, "the runner sent an error without a request");
                self.emit_control(ClientEvent::Error { code, message });
            }
            RunnerToServer::Error {
                id: Some(id),
                code,
                message,
            } => {
                if let Some(Pending::Auto(session_id)) = self.pending.get(&id) {
                    let session_id = *session_id;
                    if code == "unknown_session" {
                        if let Some(t) = self
                            .shared
                            .tracked
                            .lock()
                            .expect("tracked lock")
                            .get_mut(&session_id)
                        {
                            t.last_seq = 0;
                            t.epoch = None;
                            t.resync = None;
                        }
                        self.emit_control(ClientEvent::SessionUnknown { session_id });
                    } else {
                        self.emit_control(ClientEvent::Error {
                            code: code.clone(),
                            message: message.clone(),
                        });
                    }
                }
                self.resolve(id, Err(ClientError::Remote { code, message }));
            }
            RunnerToServer::TerminalOutput {
                terminal_id,
                offset,
                data,
            } => match perry_protocol::terminal::decode(&data) {
                Some(data) => self.emit_control(ClientEvent::TerminalOutput {
                    terminal_id,
                    offset,
                    data,
                }),
                None => tracing::warn!("the runner sent terminal output that is not base64"),
            },
            RunnerToServer::TerminalResized {
                terminal_id,
                offset,
                cols,
                rows,
            } => self.emit_control(ClientEvent::TerminalResized {
                terminal_id,
                offset,
                cols,
                rows,
            }),
            RunnerToServer::TerminalExited {
                terminal_id,
                code,
                reason,
            } => self.emit_control(ClientEvent::TerminalExited {
                terminal_id,
                code,
                reason,
            }),
            RunnerToServer::Ack { id }
            | RunnerToServer::TerminalReplay { id, .. }
            | RunnerToServer::TerminalListResult { id, .. }
            | RunnerToServer::Pong { id }
            | RunnerToServer::SessionStarted { id, .. }
            | RunnerToServer::SessionForked { id, .. }
            | RunnerToServer::SessionImported { id, .. }
            | RunnerToServer::RpcResult { id, .. }
            | RunnerToServer::GitResult { id, .. }
            | RunnerToServer::ModelsResult { id, .. }
            | RunnerToServer::CommandsResult { id, .. }
            | RunnerToServer::ExtensionsResult { id, .. }
            | RunnerToServer::ExportResult { id, .. }
            | RunnerToServer::ThreadFileResult { id, .. }
            | RunnerToServer::ThreadFilesSearchResult { id, .. }
            | RunnerToServer::WorkspaceFilesResult { id, .. }
            | RunnerToServer::PiSchemasResult { id, .. }
            | RunnerToServer::ListProviderModelsResult { id, .. }
            | RunnerToServer::FsResult { id, .. } => {
                // Rebuild the message for the waiting caller.
                let msg = serde_json::from_str::<RunnerToServer>(text).expect("parsed above");
                self.resolve(id, Ok(msg));
            }
        }
    }

    fn resolve(&mut self, id: RequestId, result: Result<RunnerToServer, ClientError>) {
        match self.pending.remove(&id) {
            Some(Pending::User(reply)) => {
                let _ = reply.send(result);
            }
            Some(Pending::Auto(session_id)) => {
                // An auto resync that failed. Allow a new one.
                if result.is_err()
                    && let Some(t) = self
                        .shared
                        .tracked
                        .lock()
                        .expect("tracked lock")
                        .get_mut(&session_id)
                    && t.resync == Some(id)
                {
                    t.resync = None;
                }
            }
            Some(Pending::Replay(reply, _)) => {
                let _ = reply.send(result.and(Err(ClientError::UnexpectedResponse)));
            }
            Some(Pending::Ping) | None => {}
        }
    }
}

async fn send_msg(
    sink: &mut futures_util::stream::SplitSink<Ws, Message>,
    msg: &ServerToRunner,
) -> bool {
    let text = serde_json::to_string(msg).expect("message serializes");
    sink.send(Message::text(text)).await.is_ok()
}

async fn run_connection(
    ws: Ws,
    config: &ClientConfig,
    cmds: &mut mpsc::UnboundedReceiver<Cmd>,
    shared: &Shared,
    events: &mpsc::Sender<ClientEvent>,
) -> Exit {
    let (mut sink, mut stream) = ws.split();
    let mut conn = Conn {
        shared,
        events,
        pending: HashMap::new(),
        outbox: Vec::new(),
        dirty: HashSet::new(),
        backlog: VecDeque::new(),
    };

    // Resync every tracked session from the last `seq` that we delivered.
    {
        let mut tracked = shared.tracked.lock().expect("tracked lock");
        let ids: Vec<SessionId> = tracked.keys().copied().collect();
        for sid in ids {
            if let Some(track) = tracked.get_mut(&sid) {
                conn.start_auto_resync(sid, track);
            }
        }
    }

    let mut ping = tokio::time::interval(config.ping_interval);
    ping.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    ping.tick().await;
    let mut last_rx = Instant::now();
    let mut retry = tokio::time::interval(Duration::from_millis(100));
    retry.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    let exit = 'outer: loop {
        for msg in std::mem::take(&mut conn.outbox) {
            if !send_msg(&mut sink, &msg).await {
                break 'outer Exit::Lost;
            }
        }
        tokio::select! {
            frame = stream.next() => match frame {
                None | Some(Ok(Message::Close(_))) => break Exit::Lost,
                Some(Err(e)) => {
                    // The reason is useful: a message over the limit looks like this.
                    tracing::warn!(error = %e, "the runner link failed while reading");
                    break Exit::Lost;
                }
                Some(Ok(Message::Text(t))) => {
                    last_rx = Instant::now();
                    conn.on_frame(t.as_str());
                }
                Some(Ok(_)) => last_rx = Instant::now(),
            },
            cmd = cmds.recv() => match cmd {
                None | Some(Cmd::Shutdown) => {
                    let _ = sink.close().await;
                    break Exit::Shutdown;
                }
                Some(Cmd::Forget(id)) => { conn.pending.remove(&id); }
                Some(Cmd::Send(msg)) => {
                    if !send_msg(&mut sink, &msg).await {
                        break Exit::Lost;
                    }
                }
                Some(Cmd::Replay { id, msg, reply }) => {
                    if send_msg(&mut sink, &msg).await {
                        conn.pending.insert(id, Pending::Replay(reply, Vec::new()));
                    } else {
                        let _ = reply.send(Err(ClientError::Disconnected));
                        break Exit::Lost;
                    }
                }
                Some(Cmd::Request { id, msg, reply, resync }) => {
                    if let Some((sid, since)) = resync {
                        let mut tracked = shared.tracked.lock().expect("tracked lock");
                        let t = tracked.entry(sid).or_default();
                        t.last_seq = since;
                        t.resync = Some(id);
                    }
                    if send_msg(&mut sink, &msg).await {
                        conn.pending.insert(id, Pending::User(reply));
                    } else {
                        let _ = reply.send(Err(ClientError::Disconnected));
                        break Exit::Lost;
                    }
                }
            },
            _ = retry.tick(), if !conn.dirty.is_empty() || !conn.backlog.is_empty() => {
                conn.flush();
                if events.capacity() > 0 && conn.backlog.is_empty() {
                    let ids: Vec<SessionId> = conn.dirty.drain().collect();
                    let mut tracked = shared.tracked.lock().expect("tracked lock");
                    for sid in ids {
                        if let Some(track) = tracked.get_mut(&sid)
                            && track.resync.is_none()
                        {
                            conn.start_auto_resync(sid, track);
                        }
                    }
                }
            }
            _ = ping.tick() => {
                if last_rx.elapsed() > config.idle_timeout {
                    tracing::warn!("no message from the runner, closing the connection");
                    break Exit::Lost;
                }
                let id = conn.next_id();
                conn.pending.insert(id, Pending::Ping);
                if !send_msg(&mut sink, &ServerToRunner::Ping { id }).await {
                    break Exit::Lost;
                }
            }
        }
    };

    // Deliver the control events that wait. The reader gets them before `Disconnected`.
    for event in std::mem::take(&mut conn.backlog) {
        let _ = events.send(event).await;
    }
    // Fail the requests in flight. The runner may have done the work.
    for (_, p) in conn.pending.drain() {
        let error = if matches!(exit, Exit::Shutdown) {
            ClientError::Closed
        } else {
            ClientError::Disconnected
        };
        match p {
            Pending::User(reply) => {
                let _ = reply.send(Err(error));
            }
            Pending::Replay(reply, _) => {
                let _ = reply.send(Err(error));
            }
            Pending::Auto(_) | Pending::Ping => {}
        }
    }
    // No resync runs on a closed connection.
    for t in shared.tracked.lock().expect("tracked lock").values_mut() {
        t.resync = None;
    }
    exit
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A full backlog drops terminal output before a runner request.
    #[test]
    fn a_full_backlog_keeps_runner_requests() {
        let shared = Shared {
            next_id: AtomicU64::new(1),
            tracked: Mutex::new(HashMap::new()),
            state: watch::channel(ConnectionState::Disconnected).0,
            generation: AtomicU64::new(0),
        };
        // A channel with no room, so every control event goes to the backlog.
        let (tx, _rx) = mpsc::channel(1);
        tx.try_send(ClientEvent::TerminalExited {
            terminal_id: TerminalId::new(),
            code: None,
            reason: TerminalExitReason::Closed,
        })
        .unwrap();
        let mut conn = Conn {
            shared: &shared,
            events: &tx,
            pending: HashMap::new(),
            outbox: Vec::new(),
            dirty: HashSet::new(),
            backlog: VecDeque::new(),
        };
        let request = ClientEvent::Request {
            rid: "r-1".to_owned(),
            body: RunnerRequest::CreateDelegate {
                delegate_key: "k".to_owned(),
                parent_session_id: SessionId::new(),
                task: "t".to_owned(),
                title: None,
                model: None,
            },
        };
        conn.emit_control(request);
        let terminal_id = TerminalId::new();
        for offset in 0..(BACKLOG_LIMIT as u64 + 10) {
            conn.emit_control(ClientEvent::TerminalOutput {
                terminal_id,
                offset,
                data: vec![0],
            });
        }
        assert_eq!(conn.backlog.len(), BACKLOG_LIMIT);
        assert!(matches!(
            conn.backlog.front(),
            Some(ClientEvent::Request { .. })
        ));
    }
}
