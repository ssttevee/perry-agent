//! Delegates: the loopback HTTP API for the pi `delegate` extension, the first-run state
//! machine and the runner requests (design-v2 section 7.2).
//!
//! - [`Delegates`] owns the token registry, the state of each delegate and the HTTP server.
//! - The extension calls `POST /delegates`, `GET /delegates/{id}/result` (long poll) and
//!   `POST /delegates/{id}/abort`. Each call has `Authorization: Bearer <token>`. The runner
//!   makes a new token for each pi process and drops it when the process stops.
//! - [`RunnerRequests`] sends the requests of the runner to the server (`create_delegate`) on
//!   the active connection and matches the responses by `rid`.
//! - The state machine reads the events of the supervisor through an observer. The observer
//!   runs before the event goes to the buffer. So it sees every event of every session, in
//!   order, also when no server connection exists.

use std::collections::HashMap;
use std::convert::Infallible;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant};

use bytes::Bytes;
use http_body_util::{BodyExt, Full, Limited};
use hyper::body::Incoming;
use hyper::header::{AUTHORIZATION, CONTENT_TYPE};
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use perry_protocol::SessionId;
use perry_protocol::runner::{RunnerRequest, RunnerResponse, RunnerToServer};
use serde::Deserialize;
use serde_json::{Value, json};
use subtle::ConstantTimeEq;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc, oneshot, watch};

use crate::backend::EnvHook;
use crate::pi::PiBackend;
use crate::supervisor::{SESSION_STOPPED_EVENT, SessionSupervisor};

/// Where the runner image installs the extension.
pub const DEFAULT_EXTENSION: &str = "/opt/perry/pi/perry/index.ts";

/// The longest result text. The runner cuts the last assistant text at this size.
pub const MAX_TEXT_BYTES: usize = 50 * 1024;

/// The largest body of a `POST /delegates` request.
const MAX_BODY_BYTES: usize = 1024 * 1024;

/// Settings of the delegate service.
#[derive(Debug, Clone)]
pub struct DelegateSettings {
    /// Open delegates for each parent. More calls wait. Default 4.
    pub max_open: usize,
    /// The longest time that a long poll (and a wait for a free slot) holds a request.
    /// Default 25 s.
    pub poll_wait: Duration,
    /// Time to wait for the response to a runner request. Default 30 s.
    pub request_timeout: Duration,
    /// Time that `abort` waits for the end of the first run. Default 5 s.
    pub abort_wait: Duration,
    /// How long the runner keeps the result of a finished delegate. Default 1 hour.
    pub keep_final: Duration,
}

impl Default for DelegateSettings {
    fn default() -> Self {
        Self {
            max_open: 4,
            poll_wait: Duration::from_secs(25),
            request_timeout: Duration::from_secs(30),
            abort_wait: Duration::from_secs(5),
            keep_final: Duration::from_secs(3600),
        }
    }
}

// ---- runner requests ----

/// Why a runner request failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum RequestError {
    /// No connection, or the connection ended before the response came. The server can have
    /// done the work.
    #[error("disconnected")]
    Disconnected,
    /// No response in time. The server can have done the work.
    #[error("timeout")]
    Timeout,
}

struct Link {
    generation: u64,
    out: mpsc::Sender<RunnerToServer>,
    pending: HashMap<String, oneshot::Sender<RunnerResponse>>,
}

/// The requests of the runner to the server. It uses the active connection.
pub struct RunnerRequests {
    next: AtomicU64,
    timeout: Duration,
    link: Mutex<Option<Link>>,
}

impl RunnerRequests {
    pub fn new(timeout: Duration) -> Self {
        Self {
            next: AtomicU64::new(1),
            timeout,
            link: Mutex::new(None),
        }
    }

    /// Use a new connection. The requests of an older connection fail with `Disconnected`.
    pub fn attach(&self, generation: u64, out: mpsc::Sender<RunnerToServer>) {
        // Dropping the old link drops its pending senders.
        *self.link.lock().expect("link lock") = Some(Link {
            generation,
            out,
            pending: HashMap::new(),
        });
    }

    /// The connection ended. All its open requests fail with `Disconnected`. A newer
    /// connection is not affected.
    pub fn detach(&self, generation: u64) {
        let mut link = self.link.lock().expect("link lock");
        if link.as_ref().is_some_and(|l| l.generation == generation) {
            *link = None;
        }
    }

    /// Deliver a response. Returns false for an unknown `rid` (for example after a timeout).
    pub fn resolve(&self, rid: &str, result: RunnerResponse) -> bool {
        let tx = self
            .link
            .lock()
            .expect("link lock")
            .as_mut()
            .and_then(|l| l.pending.remove(rid));
        match tx {
            Some(tx) => tx.send(result).is_ok(),
            None => false,
        }
    }

    /// The generation of the active connection.
    pub fn generation(&self) -> Option<u64> {
        self.link
            .lock()
            .expect("link lock")
            .as_ref()
            .map(|l| l.generation)
    }

    /// Send a message that is not a request, on the active connection. It waits for room in
    /// the queue, so that a big bundle does not fill the memory.
    pub async fn send(&self, msg: RunnerToServer) -> Result<(), RequestError> {
        let out = self
            .link
            .lock()
            .expect("link lock")
            .as_ref()
            .map(|l| l.out.clone())
            .ok_or(RequestError::Disconnected)?;
        out.send(msg).await.map_err(|_| RequestError::Disconnected)
    }

    /// Send a request and wait for the response.
    pub async fn request(&self, body: RunnerRequest) -> Result<RunnerResponse, RequestError> {
        self.request_with(body, Vec::new()).await
    }

    /// Send a request and the messages that follow it (the bundle chunks of `exec_start`) in
    /// order, and then wait for the response. The wait for the response starts after the last
    /// message is queued, so a long upload does not count against the response time.
    pub async fn request_with(
        &self,
        body: RunnerRequest,
        follow: Vec<RunnerToServer>,
    ) -> Result<RunnerResponse, RequestError> {
        let pending = self.submit(body, follow).await?;
        self.wait(pending).await
    }

    /// Queue a request and the messages that follow it, in order. It returns when the last
    /// message is queued. Wait for the response with [`Self::wait`].
    pub async fn submit(
        &self,
        body: RunnerRequest,
        follow: Vec<RunnerToServer>,
    ) -> Result<PendingResponse, RequestError> {
        let rid = format!("r-{}", self.next.fetch_add(1, Ordering::Relaxed));
        let (tx, rx) = oneshot::channel();
        let out = {
            let mut link = self.link.lock().expect("link lock");
            let link = link.as_mut().ok_or(RequestError::Disconnected)?;
            link.pending.insert(rid.clone(), tx);
            link.out.clone()
        };
        let mut sent = out
            .send(RunnerToServer::Request {
                rid: rid.clone(),
                body,
            })
            .await
            .map_err(|_| RequestError::Disconnected);
        for msg in follow {
            if sent.is_err() {
                break;
            }
            sent = out.send(msg).await.map_err(|_| RequestError::Disconnected);
        }
        if let Err(e) = sent {
            self.forget(&rid);
            return Err(e);
        }
        Ok(PendingResponse { rid, rx })
    }

    /// Wait for the response of a queued request.
    pub async fn wait(&self, pending: PendingResponse) -> Result<RunnerResponse, RequestError> {
        self.wait_for(pending, self.timeout).await
    }

    /// Send a request and wait at most `timeout` for the response. A request that waits for
    /// a person (an agent action with a confirmation) needs more than the normal time.
    pub async fn request_timeout(
        &self,
        body: RunnerRequest,
        timeout: Duration,
    ) -> Result<RunnerResponse, RequestError> {
        let pending = self.submit(body, Vec::new()).await?;
        self.wait_for(pending, timeout).await
    }

    async fn wait_for(
        &self,
        pending: PendingResponse,
        timeout: Duration,
    ) -> Result<RunnerResponse, RequestError> {
        let PendingResponse { rid, rx } = pending;
        let result = match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(response)) => Ok(response),
            Ok(Err(_)) => Err(RequestError::Disconnected),
            Err(_) => Err(RequestError::Timeout),
        };
        if result.is_err() {
            self.forget(&rid);
        }
        result
    }

    fn forget(&self, rid: &str) {
        if let Some(link) = self.link.lock().expect("link lock").as_mut() {
            link.pending.remove(rid);
        }
    }
}

/// A request that is queued and waits for its response.
pub struct PendingResponse {
    rid: String,
    rx: oneshot::Receiver<RunnerResponse>,
}

// ---- state of a delegate ----

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Status {
    Starting,
    Running,
    Done,
    Failed,
    Aborted,
}

impl Status {
    fn is_final(self) -> bool {
        matches!(self, Self::Done | Self::Failed | Self::Aborted)
    }

    /// The name on the wire. `starting` shows as `running`: the extension needs no more.
    fn name(self) -> &'static str {
        match self {
            Self::Starting | Self::Running => "running",
            Self::Done => "done",
            Self::Failed => "failed",
            Self::Aborted => "aborted",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
struct Snapshot {
    status: Status,
    text: String,
    usage: Value,
}

impl Snapshot {
    fn pending(status: Status) -> Self {
        Self {
            status,
            text: String::new(),
            usage: Value::Null,
        }
    }

    fn failed(text: &str) -> Self {
        Self {
            status: Status::Failed,
            text: text.to_owned(),
            usage: Value::Null,
        }
    }

    fn to_json(&self) -> Value {
        if self.status.is_final() {
            json!({"status": self.status.name(), "text": self.text, "usage": self.usage})
        } else {
            json!({"status": self.status.name()})
        }
    }
}

struct Entry {
    /// The parent session that may read and abort this delegate. Set when the server has
    /// answered `create_delegate`.
    parent: Option<SessionId>,
    /// Holds one of the open slots of the parent until the first run ends.
    permit: Option<OwnedSemaphorePermit>,
    tx: watch::Sender<Snapshot>,
    final_at: Option<Instant>,
}

impl Entry {
    fn new(snapshot: Snapshot) -> Self {
        Self {
            parent: None,
            permit: None,
            final_at: snapshot.status.is_final().then(Instant::now),
            tx: watch::channel(snapshot).0,
        }
    }

    fn status(&self) -> Status {
        self.tx.borrow().status
    }

    /// Set the final result. The first final result stays.
    fn finish(&mut self, snapshot: Snapshot) {
        if self.status().is_final() {
            return;
        }
        self.permit = None;
        self.final_at = Some(Instant::now());
        self.tx.send_replace(snapshot);
    }
}

#[derive(Clone, Copy)]
struct TokenInfo {
    session_id: SessionId,
    depth: u8,
}

#[derive(Default)]
struct Tokens {
    by_token: HashMap<String, TokenInfo>,
    by_session: HashMap<SessionId, String>,
}

struct Inner {
    settings: DelegateSettings,
    requests: Arc<RunnerRequests>,
    url: OnceLock<String>,
    supervisor: OnceLock<SessionSupervisor<PiBackend>>,
    tokens: Mutex<Tokens>,
    entries: Mutex<HashMap<SessionId, Entry>>,
    slots: Mutex<HashMap<SessionId, Arc<Semaphore>>>,
    /// Slots of creations whose outcome is not known (a timeout or a disconnect). The server
    /// can still make the delegate. The slot stays held until the same call asks again, or
    /// until `request_timeout * 2` has passed.
    unknown: Mutex<HashMap<String, (OwnedSemaphorePermit, Instant)>>,
    /// The parents of the side chats (WI-063).
    side_chats: crate::side_chat::SideChats,
    /// The links of the prompt of each session (WI-072).
    links: crate::links::LinkSlots,
    /// The messages from linked workspaces that wait for the extension (WI-143).
    workspace_messages: crate::workspace_messages::WorkspaceMessageSlots,
    /// Remote commands: `list_runners` and `run_on` (design-v6).
    execs: crate::exec::Execs,
}

/// The delegate service of the runner.
#[derive(Clone)]
pub struct Delegates {
    inner: Arc<Inner>,
}

/// A body from the extension that the runner rejects.
struct HttpError(StatusCode, &'static str, String);

type HttpResult = Result<Response<Full<Bytes>>, HttpError>;

fn json_response(status: StatusCode, body: &Value) -> Response<Full<Bytes>> {
    Response::builder()
        .status(status)
        .header(CONTENT_TYPE, "application/json")
        .body(Full::new(Bytes::from(body.to_string())))
        .expect("a response with a static head")
}

impl HttpError {
    fn into_response(self) -> Response<Full<Bytes>> {
        json_response(self.0, &json!({"code": self.1, "message": self.2}))
    }
}

impl Delegates {
    pub fn new(settings: DelegateSettings) -> Self {
        let requests = Arc::new(RunnerRequests::new(settings.request_timeout));
        let execs = crate::exec::Execs::new(
            requests.clone(),
            crate::exec::ExecSettings {
                poll_wait: settings.poll_wait,
                ..Default::default()
            },
        );
        Self {
            inner: Arc::new(Inner {
                settings,
                execs,
                requests,
                url: OnceLock::new(),
                supervisor: OnceLock::new(),
                tokens: Mutex::default(),
                entries: Mutex::default(),
                slots: Mutex::default(),
                unknown: Mutex::default(),
                side_chats: Default::default(),
                links: Default::default(),
                workspace_messages: Default::default(),
            }),
        }
    }

    /// The remote command service (for the connection code).
    pub fn execs(&self) -> &crate::exec::Execs {
        &self.inner.execs
    }

    /// The runner requests (for the connection code).
    pub fn requests(&self) -> &Arc<RunnerRequests> {
        &self.inner.requests
    }

    /// The loopback address, for example `http://127.0.0.1:7071`. `None` before `start`.
    pub fn url(&self) -> Option<&str> {
        self.inner.url.get().map(String::as_str)
    }

    /// Bind a loopback port, start the HTTP server and the observer of the supervisor.
    /// Call it inside a Tokio runtime and before the first session starts.
    pub fn start(&self, supervisor: SessionSupervisor<PiBackend>) -> std::io::Result<()> {
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0))?;
        listener.set_nonblocking(true)?;
        let addr = listener.local_addr()?;
        let listener = tokio::net::TcpListener::from_std(listener)?;
        let _ = self.inner.url.set(format!("http://{addr}"));
        let weak = Arc::downgrade(&self.inner);
        supervisor.set_observer(Arc::new(move |key, event| {
            if let Some(inner) = weak.upgrade() {
                Delegates { inner }.observe(key, event);
            }
        }));
        let _ = self.inner.supervisor.set(supervisor);
        let weak = Arc::downgrade(&self.inner);
        tokio::spawn(serve(listener, weak));
        Ok(())
    }

    /// Prepare a session start. Returns the environment hook for the pi process, or `None`
    /// when the service is not running. A delegate gets its state entry here, before its
    /// process runs, so the state machine sees the first `agent_start`.
    pub fn prepare_session(&self, id: SessionId, delegate: bool) -> Option<EnvHook> {
        self.prepare_session_of(id, delegate, None)
    }

    /// [`Self::prepare_session`] for a side chat: `link` names its parent. The side chat has no
    /// delegate state entry, and its pi process gets `PERRY_SESSION_KIND` and
    /// `PERRY_PARENT_SESSION_ID`.
    pub fn prepare_session_of(
        &self,
        id: SessionId,
        delegate: bool,
        link: Option<crate::side_chat::SideChatLink>,
    ) -> Option<EnvHook> {
        let url = self.inner.url.get()?.clone();
        let parent = link.as_ref().map(|l| l.parent);
        if let Some(link) = link {
            self.inner.side_chats.set(id, link);
        }
        if delegate && parent.is_none() {
            let mut entries = self.inner.entries.lock().expect("entries lock");
            entries
                .entry(id)
                .or_insert_with(|| Entry::new(Snapshot::pending(Status::Starting)));
        }
        let depth = u8::from(delegate);
        let weak = Arc::downgrade(&self.inner);
        Some(EnvHook(Arc::new(move || {
            let mut env = std::collections::BTreeMap::new();
            if let Some(inner) = weak.upgrade() {
                let token = Delegates { inner }.mint_token(id, depth);
                env.insert("PERRY_SESSION_ID".to_owned(), id.to_string());
                env.insert("PERRY_DELEGATE_URL".to_owned(), url.clone());
                env.insert("PERRY_DELEGATE_TOKEN".to_owned(), token);
                env.insert("PERRY_DELEGATE_DEPTH".to_owned(), depth.to_string());
                if let Some(parent) = parent {
                    env.insert("PERRY_SESSION_KIND".to_owned(), "side_chat".to_owned());
                    env.insert("PERRY_PARENT_SESSION_ID".to_owned(), parent.to_string());
                }
            }
            env
        })))
    }

    /// The runner forgets a session, or its start failed. Its token stops to work. A delegate
    /// entry that no parent has taken yet goes away too: nobody can ask for its result.
    pub fn forget_session(&self, id: SessionId) {
        self.drop_token(id);
        self.inner.side_chats.forget(id);
        self.inner.links.forget(id);
        self.inner.workspace_messages.forget(id);
        let mut entries = self.inner.entries.lock().expect("entries lock");
        if entries.get(&id).is_some_and(|e| e.parent.is_none()) {
            entries.remove(&id);
        }
    }

    /// Keep the links of the prompt of a session until the prompt ends (WI-072).
    pub fn set_links(&self, id: SessionId, context: perry_protocol::runner::ThreadLinksContext) {
        self.inner.links.set(id, context);
    }

    /// The prompt that carried the links failed. Drop the links of this delivery.
    pub fn clear_links(&self, id: SessionId, delivery_id: &str) {
        self.inner.links.clear_if(id, delivery_id);
    }

    /// Keep a message from a linked workspace until the extension reads it (WI-143).
    pub fn set_workspace_message(
        &self,
        id: SessionId,
        context: perry_protocol::runner::WorkspaceMessageContext,
    ) {
        self.inner.workspace_messages.set(id, context);
    }

    /// The prompt of a workspace message failed. Drop its context.
    pub fn clear_workspace_message(&self, id: SessionId, delivery_id: &str) {
        self.inner.workspace_messages.clear(id, delivery_id);
    }

    /// Set the fork point of a side chat after the runner has read it from the forked file.
    pub fn set_fork_entry(&self, id: SessionId, fork_entry_id: Option<String>) {
        self.inner.side_chats.set_fork_entry(id, fork_entry_id);
    }

    /// Make a token for a session, as the process start does. For tests of a server with a real
    /// runner: the test then plays the pi extension.
    #[doc(hidden)]
    pub fn issue_token(&self, session_id: SessionId, depth: u8) -> String {
        self.mint_token(session_id, depth)
    }

    fn mint_token(&self, session_id: SessionId, depth: u8) -> String {
        let mut bytes = [0u8; 32];
        getrandom::fill(&mut bytes).expect("the system has a random source");
        let token: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        let mut tokens = self.inner.tokens.lock().expect("tokens lock");
        if let Some(old) = tokens.by_session.insert(session_id, token.clone()) {
            tokens.by_token.remove(&old);
        }
        tokens
            .by_token
            .insert(token.clone(), TokenInfo { session_id, depth });
        token
    }

    fn drop_token(&self, session_id: SessionId) {
        let mut tokens = self.inner.tokens.lock().expect("tokens lock");
        if let Some(old) = tokens.by_session.remove(&session_id) {
            tokens.by_token.remove(&old);
        }
    }

    /// Find the owner of a token. The comparison takes the same time for each stored token.
    fn authenticate(&self, header: Option<&str>) -> Option<TokenInfo> {
        let given = header?.strip_prefix("Bearer ")?.trim().as_bytes();
        let tokens = self.inner.tokens.lock().expect("tokens lock");
        let mut found = None;
        for (token, info) in &tokens.by_token {
            if bool::from(token.as_bytes().ct_eq(given)) {
                found = Some(*info);
            }
        }
        found
    }

    // ---- the state machine ----

    /// Look at one event of a session. It runs under the lock of the session. It must not block.
    fn observe(&self, key: &str, event: &Value) {
        if let Ok(id) = key.parse::<SessionId>() {
            self.inner.links.observe(id, event);
            self.inner.workspace_messages.observe(id, event);
        }
        let kind = event
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if !matches!(kind, "agent_start" | "agent_end" | SESSION_STOPPED_EVENT) {
            return;
        }
        let Ok(id) = key.parse::<SessionId>() else {
            return;
        };
        if kind == SESSION_STOPPED_EVENT {
            // The process is gone. Its token must not work any more.
            self.drop_token(id);
        }
        let mut entries = self.inner.entries.lock().expect("entries lock");
        let Some(entry) = entries.get_mut(&id) else {
            return;
        };
        if entry.status().is_final() {
            return;
        }
        match kind {
            "agent_start" => {
                entry.tx.send_replace(Snapshot::pending(Status::Running));
            }
            "agent_end" => {
                // Pi retries after an `agent_end` with `willRetry`. The run goes on.
                if event.get("willRetry").and_then(Value::as_bool) == Some(true) {
                    return;
                }
                entry.finish(outcome_of(event));
            }
            _ => {
                let reason = event.get("reason").and_then(Value::as_str);
                let text = match reason {
                    Some("exited") | None => "process exited",
                    _ => "process stopped",
                };
                entry.finish(Snapshot::failed(text));
            }
        }
    }

    /// The server made the session. Give the delegate to its parent.
    fn bind(&self, session_id: SessionId, parent: SessionId, permit: OwnedSemaphorePermit) {
        let mut entries = self.inner.entries.lock().expect("entries lock");
        let keep = self.inner.settings.keep_final;
        entries.retain(|_, e| e.final_at.is_none_or(|t| t.elapsed() < keep));
        match entries.get_mut(&session_id) {
            Some(entry) => {
                if entry.parent.is_none() {
                    entry.parent = Some(parent);
                }
                if !entry.status().is_final() && entry.permit.is_none() {
                    entry.permit = Some(permit);
                }
            }
            None => {
                // The server answered with a session that this runner does not know (the
                // runner restarted after the first request). Its first run is lost.
                let mut entry = Entry::new(Snapshot::failed("runner restarted"));
                entry.parent = Some(parent);
                entries.insert(session_id, entry);
            }
        }
        drop(entries);
        let mut slots = self.inner.slots.lock().expect("slots lock");
        let max = self.inner.settings.max_open;
        slots.retain(|_, s| Arc::strong_count(s) > 1 || s.available_permits() < max);
    }

    fn slot(&self, parent: SessionId) -> Arc<Semaphore> {
        self.inner
            .slots
            .lock()
            .expect("slots lock")
            .entry(parent)
            .or_insert_with(|| Arc::new(Semaphore::new(self.inner.settings.max_open)))
            .clone()
    }

    // ---- HTTP handlers ----

    async fn handle(&self, req: Request<Incoming>) -> Response<Full<Bytes>> {
        match self.route(req).await {
            Ok(response) => response,
            Err(e) => e.into_response(),
        }
    }

    async fn route(&self, req: Request<Incoming>) -> HttpResult {
        let header = req
            .headers()
            .get(AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        let Some(caller) = self.authenticate(header.as_deref()) else {
            return Err(HttpError(
                StatusCode::UNAUTHORIZED,
                "unauthorized",
                "the token is not valid".into(),
            ));
        };
        let method = req.method().clone();
        let path = req.uri().path().to_owned();
        let query = req.uri().query().map(str::to_owned);
        let parts: Vec<&str> = path.trim_matches('/').split('/').collect();
        match (method, parts.as_slice()) {
            (Method::POST, ["delegates"]) => {
                let body = read_body(req).await?;
                self.create(caller, body).await
            }
            (Method::GET, ["delegates", id, "result"]) => self.result(caller, parse_id(id)?).await,
            (Method::POST, ["delegates", id, "abort"]) => self.abort(caller, parse_id(id)?).await,
            (Method::GET, ["context", "links"]) => Ok(json_response(
                StatusCode::OK,
                &match self.inner.links.get(caller.session_id) {
                    Some(c) => json!({"links": c}),
                    None => json!({"links": null}),
                },
            )),
            (Method::GET, ["context", "workspace-message"]) => {
                let id = crate::workspace_messages::query_value(query.as_deref(), "id")
                    .unwrap_or_default();
                Ok(json_response(
                    StatusCode::OK,
                    &match self.inner.workspace_messages.take(caller.session_id, &id) {
                        Some(c) => json!({"message": c}),
                        None => json!({"message": null}),
                    },
                ))
            }
            (Method::GET, ["workspaces", "linked-sessions"]) => {
                self.linked_sessions(caller, query.as_deref()).await
            }
            (Method::POST, ["workspaces", "message"]) => {
                let body: WorkspaceMessageBody = read_body(req).await?;
                self.message_session(caller, body).await
            }
            (Method::GET, ["threads"]) => self.threads(caller).await,
            (Method::GET, ["threads", "files"]) => {
                self.workspace_files(caller, query.as_deref()).await
            }
            (Method::GET, ["threads", "search"]) => {
                self.search_threads(caller, query.as_deref()).await
            }
            (Method::GET, ["threads", id, "entries"]) => {
                self.thread_entries(caller, id, query.as_deref()).await
            }
            (Method::POST, ["agent-actions"]) => {
                let body: AgentActionBody = read_body(req).await?;
                self.agent_action(caller, body).await
            }
            (Method::POST, ["update"]) => {
                let body: UpdateBody = read_body(req).await?;
                self.start_update(caller, body).await
            }
            (Method::POST, ["load-images"]) => {
                let body: LoadImagesBody = read_body(req).await?;
                self.load_images(caller, body).await
            }
            (Method::GET, ["runners"]) => {
                let answer = self.inner.execs.list_runners(caller.session_id).await;
                exec_response(answer)
            }
            (Method::POST, ["exec"]) => {
                let body: crate::exec::RunBody = read_body(req).await?;
                let started = self.inner.execs.start(caller.session_id, body);
                exec_response(started.map(|id| json!({"exec_id": id})))
            }
            (Method::GET, ["exec", id, "result"]) => {
                exec_response(self.inner.execs.result(caller.session_id, id).await)
            }
            (Method::POST, ["exec", id, "abort"]) => {
                exec_response(self.inner.execs.abort(caller.session_id, id).await)
            }
            (Method::GET, ["side-chat", "context"]) => self.side_chat_context(caller).await,
            (Method::GET, ["side-chat", "parent", "entries"]) => {
                self.side_chat_entries(caller, query.as_deref()).await
            }
            _ => Err(HttpError(
                StatusCode::NOT_FOUND,
                "not_found",
                "no such path".into(),
            )),
        }
    }

    /// Ask the server and map a failure to an HTTP error. The caller handles the success.
    async fn ask_server(&self, request: RunnerRequest) -> Result<RunnerResponse, HttpError> {
        match self.inner.requests.request(request).await {
            Ok(RunnerResponse::Error { code, message }) => {
                let status = match code.as_str() {
                    "not_found" => StatusCode::NOT_FOUND,
                    "conflict" => StatusCode::CONFLICT,
                    "bad_request" | "invalid_request" | "invalid_input" => StatusCode::BAD_REQUEST,
                    "forbidden" => StatusCode::FORBIDDEN,
                    "rate_limited" => StatusCode::TOO_MANY_REQUESTS,
                    "unsupported" => StatusCode::NOT_IMPLEMENTED,
                    "unavailable" => StatusCode::SERVICE_UNAVAILABLE,
                    _ => StatusCode::BAD_GATEWAY,
                };
                Err(HttpError(status, "server_error", message))
            }
            Ok(response) => Ok(response),
            Err(e) => Err(HttpError(
                StatusCode::SERVICE_UNAVAILABLE,
                "unavailable",
                format!("the server did not answer: {e}"),
            )),
        }
    }

    /// `GET /workspaces/linked-sessions?workspace=&limit=`: the sessions of the linked
    /// workspaces (WI-143). The sender is the session of the token.
    async fn linked_sessions(&self, caller: TokenInfo, query: Option<&str>) -> HttpResult {
        let limit = match crate::workspace_messages::query_value(query, "limit") {
            Some(v) if !v.is_empty() => Some(v.parse::<u32>().map_err(|_| {
                HttpError(
                    StatusCode::BAD_REQUEST,
                    "bad_request",
                    "limit must be a whole number".into(),
                )
            })?),
            _ => None,
        };
        let workspace = crate::workspace_messages::query_value(query, "workspace")
            .filter(|w| !w.trim().is_empty());
        let answer = self
            .ask_server(RunnerRequest::LinkedSessions {
                session_id: caller.session_id,
                workspace,
                limit,
            })
            .await?;
        match answer {
            RunnerResponse::LinkedSessions { workspaces } => Ok(json_response(
                StatusCode::OK,
                &json!({"workspaces": workspaces}),
            )),
            _ => Err(HttpError(
                StatusCode::BAD_GATEWAY,
                "server_error",
                "the server answered with the wrong response".into(),
            )),
        }
    }

    /// `POST /workspaces/message {session, text, mode?}`: a message to a session of a linked
    /// workspace (WI-143). The sender is the session of the token. The body cannot name it.
    ///
    /// With `project` and no `session`, the message starts a new session (WI-155).
    async fn message_session(&self, caller: TokenInfo, body: WorkspaceMessageBody) -> HttpResult {
        let starts = body.session.is_none();
        if starts && body.project.as_deref().is_none_or(|p| p.trim().is_empty()) {
            return Err(HttpError(
                StatusCode::BAD_REQUEST,
                "bad_request",
                "give a session, or a project to start a new session".into(),
            ));
        }
        if !starts && (body.project.is_some() || body.workspace.is_some() || body.title.is_some()) {
            return Err(HttpError(
                StatusCode::BAD_REQUEST,
                "bad_request",
                "give a session, or a project to start a new session, not both".into(),
            ));
        }
        let answer = self
            .ask_server(RunnerRequest::MessageSession {
                session_id: caller.session_id,
                target_session_id: body.session,
                text: body.text,
                mode: body.mode.unwrap_or_default(),
                project: body.project,
                workspace: body.workspace,
                title: body.title,
            })
            .await
            .map_err(|HttpError(status, code, message)| {
                // An older server cannot decode a start, so it does not answer.
                if starts && status == StatusCode::SERVICE_UNAVAILABLE {
                    HttpError(
                        status,
                        code,
                        format!(
                            "{message}. If the server is older than the update of WI-155, it cannot start a session. Update the server."
                        ),
                    )
                } else {
                    HttpError(status, code, message)
                }
            })?;
        match answer {
            RunnerResponse::MessageDelivered { status, session } => {
                if starts && session.is_none() {
                    return Err(HttpError(
                        StatusCode::NOT_IMPLEMENTED,
                        "unsupported",
                        "the server did not start a session. Update the server (WI-155).".into(),
                    ));
                }
                let mut out = json!({"delivered": true, "status": status});
                if let Some(session) = session {
                    out["session"] = json!(session);
                }
                Ok(json_response(StatusCode::OK, &out))
            }
            _ => Err(HttpError(
                StatusCode::BAD_GATEWAY,
                "server_error",
                "the server answered with the wrong response".into(),
            )),
        }
    }

    /// `POST /agent-actions {tool, action, args?}`: an action of an agent tool (WI-158,
    /// design-v10 section 6). The session is the session of the token. The body cannot name
    /// it. The server decides the user, the level, the confirmation and the record, so a call
    /// that does not use the pi extension gets the same checks. The call waits for a
    /// confirmation, at most [`AGENT_ACTION_WAIT`].
    async fn agent_action(&self, caller: TokenInfo, body: AgentActionBody) -> HttpResult {
        let answer = self
            .inner
            .requests
            .request_timeout(
                RunnerRequest::AgentAction {
                    session_id: caller.session_id,
                    tool: body.tool,
                    action: body.action,
                    args: body.args,
                },
                AGENT_ACTION_WAIT,
            )
            .await
            .map_err(|e| {
                HttpError(
                    StatusCode::SERVICE_UNAVAILABLE,
                    match e {
                        RequestError::Disconnected => "disconnected",
                        RequestError::Timeout => "timeout",
                    },
                    format!("the server did not answer: {e}"),
                )
            })?;
        match answer {
            RunnerResponse::AgentActionResult { result } => {
                Ok(json_response(StatusCode::OK, &json!({"result": result})))
            }
            RunnerResponse::Error { code, message } => {
                let (status, code) = match code.as_str() {
                    "forbidden" => (StatusCode::FORBIDDEN, "forbidden"),
                    "denied" => (StatusCode::FORBIDDEN, "denied"),
                    "timeout" => (StatusCode::REQUEST_TIMEOUT, "confirm_timeout"),
                    "cancelled" => (StatusCode::CONFLICT, "cancelled"),
                    "not_found" => (StatusCode::NOT_FOUND, "not_found"),
                    "conflict" => (StatusCode::CONFLICT, "conflict"),
                    "invalid_input" | "invalid_request" | "bad_request" => {
                        (StatusCode::BAD_REQUEST, "invalid_input")
                    }
                    "unsupported" => (StatusCode::NOT_IMPLEMENTED, "unsupported"),
                    "unavailable" => (StatusCode::SERVICE_UNAVAILABLE, "unavailable"),
                    _ => (StatusCode::BAD_GATEWAY, "server_error"),
                };
                Err(HttpError(status, code, message))
            }
            _ => Err(HttpError(
                StatusCode::BAD_GATEWAY,
                "server_error",
                "the server answered with the wrong response".into(),
            )),
        }
    }

    /// `POST /load-images {images}`: copy images from the Docker of this workspace into the Docker
    /// of the host (WI-172). The body has the names only. The server streams the archive out of
    /// the workspace container itself, so no archive goes through the link. The call waits for
    /// the end of the copy, at most [`LOAD_IMAGES_WAIT`]. The server checks that the session
    /// belongs to an instance admin.
    async fn load_images(&self, caller: TokenInfo, body: LoadImagesBody) -> HttpResult {
        let answer = self
            .inner
            .requests
            .request_timeout(
                RunnerRequest::LoadImages {
                    session_id: caller.session_id,
                    images: body.images,
                },
                LOAD_IMAGES_WAIT,
            )
            .await
            .map_err(|e| {
                HttpError(
                    StatusCode::SERVICE_UNAVAILABLE,
                    match e {
                        RequestError::Disconnected => "disconnected",
                        RequestError::Timeout => "timeout",
                    },
                    format!("the server did not answer: {e}"),
                )
            })?;
        match answer {
            RunnerResponse::ImagesLoaded { images } => {
                Ok(json_response(StatusCode::OK, &json!({"images": images})))
            }
            RunnerResponse::Error { code, message } => {
                let status = match code.as_str() {
                    "forbidden" => StatusCode::FORBIDDEN,
                    "invalid_request" => StatusCode::BAD_REQUEST,
                    "not_found" => StatusCode::NOT_FOUND,
                    "conflict" => StatusCode::CONFLICT,
                    "no_space" => StatusCode::INSUFFICIENT_STORAGE,
                    "unavailable" => StatusCode::SERVICE_UNAVAILABLE,
                    _ => StatusCode::BAD_GATEWAY,
                };
                Err(HttpError(status, "server_error", message))
            }
            _ => Err(HttpError(
                StatusCode::BAD_GATEWAY,
                "server_error",
                "the server answered with the wrong response".into(),
            )),
        }
    }

    /// `POST /update`: start a self-update of the Perry stack (WI-114). The server checks that
    /// the session belongs to an instance admin.
    async fn start_update(&self, caller: TokenInfo, body: UpdateBody) -> HttpResult {
        let answer = self
            .inner
            .requests
            .request(RunnerRequest::StartUpdate {
                session_id: caller.session_id,
                tag: body.tag,
            })
            .await
            .map_err(|e| {
                HttpError(
                    StatusCode::SERVICE_UNAVAILABLE,
                    match e {
                        RequestError::Disconnected => "disconnected",
                        RequestError::Timeout => "timeout",
                    },
                    format!("the server did not answer: {e}"),
                )
            })?;
        match answer {
            RunnerResponse::UpdateStarted { update_id } => Ok(json_response(
                StatusCode::OK,
                &json!({"update_id": update_id}),
            )),
            RunnerResponse::Error { code, message } => {
                let status = match code.as_str() {
                    "forbidden" => StatusCode::FORBIDDEN,
                    "conflict" => StatusCode::CONFLICT,
                    "invalid_request" => StatusCode::BAD_REQUEST,
                    "not_found" => StatusCode::NOT_FOUND,
                    "unavailable" => StatusCode::NOT_IMPLEMENTED,
                    _ => StatusCode::BAD_GATEWAY,
                };
                Err(HttpError(status, "server_error", message))
            }
            _ => Err(HttpError(
                StatusCode::BAD_GATEWAY,
                "server_error",
                "the server answered with the wrong response".into(),
            )),
        }
    }

    async fn create(&self, caller: TokenInfo, body: CreateBody) -> HttpResult {
        if caller.depth != 0 {
            return Err(HttpError(
                StatusCode::FORBIDDEN,
                "forbidden",
                "a delegate cannot start delegates".into(),
            ));
        }
        if body.parent_session_id != caller.session_id {
            return Err(HttpError(
                StatusCode::FORBIDDEN,
                "forbidden",
                "the parent session does not belong to this token".into(),
            ));
        }
        if body.task.trim().is_empty() {
            return Err(HttpError(
                StatusCode::BAD_REQUEST,
                "bad_request",
                "task must not be empty".into(),
            ));
        }
        if body.tool_call_id.is_empty() || body.tool_call_id.len() > 256 {
            return Err(HttpError(
                StatusCode::BAD_REQUEST,
                "bad_request",
                "tool_call_id must have 1 to 256 bytes".into(),
            ));
        }
        let parent = caller.session_id;
        let key = format!("{parent}/{}", body.tool_call_id);
        // A call that asks again after a lost answer takes back the slot of its first try.
        let held = self.take_unknown(&key);
        let permit = match held {
            Some(permit) => permit,
            None => {
                // Wait for a free slot. A long wait ends with 202. The extension then asks
                // again with the same key, so no HTTP request waits longer than a long poll.
                let slot = self.slot(parent);
                match tokio::time::timeout(self.inner.settings.poll_wait, slot.acquire_owned())
                    .await
                {
                    Ok(Ok(permit)) => permit,
                    Ok(Err(_)) | Err(_) => {
                        return Ok(json_response(
                            StatusCode::ACCEPTED,
                            &json!({"status": "queued"}),
                        ));
                    }
                }
            }
        };
        let request = RunnerRequest::CreateDelegate {
            delegate_key: key.clone(),
            parent_session_id: parent,
            task: body.task,
            title: body.title,
            model: body.model,
        };
        // The creation runs in its own task. When the extension stops waiting (it aborts, or
        // the connection drops), the task still ends and binds the delegate to its parent.
        // Then the slot and the abort path work as for any other delegate.
        let this = self.clone();
        let task =
            tokio::spawn(async move { this.create_task(parent, key, request, permit).await });
        match task.await {
            Ok(result) => result,
            Err(_) => Err(HttpError(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal",
                "the creation task failed".into(),
            )),
        }
    }

    async fn create_task(
        &self,
        parent: SessionId,
        key: String,
        request: RunnerRequest,
        permit: OwnedSemaphorePermit,
    ) -> HttpResult {
        match self.inner.requests.request(request).await {
            Err(e) => {
                // The server can have made the delegate. Keep the slot for the next try.
                self.inner
                    .unknown
                    .lock()
                    .expect("unknown lock")
                    .insert(key, (permit, Instant::now()));
                Err(HttpError(
                    StatusCode::SERVICE_UNAVAILABLE,
                    match e {
                        RequestError::Disconnected => "disconnected",
                        RequestError::Timeout => "timeout",
                    },
                    format!("the server did not answer: {e}"),
                ))
            }
            Ok(RunnerResponse::Error { code, message }) => {
                let status = match code.as_str() {
                    "not_found" => StatusCode::NOT_FOUND,
                    "conflict" => StatusCode::CONFLICT,
                    "bad_request" | "invalid_request" => StatusCode::BAD_REQUEST,
                    "forbidden" => StatusCode::FORBIDDEN,
                    _ => StatusCode::BAD_GATEWAY,
                };
                Err(HttpError(
                    status,
                    "server_error",
                    format!("{code}: {message}"),
                ))
            }
            Ok(
                RunnerResponse::ReadableThreads { .. }
                | RunnerResponse::LinkedThreadPage { .. }
                | RunnerResponse::ThreadSearch { .. }
                | RunnerResponse::WorkspaceFiles { .. }
                | RunnerResponse::LinkedSessions { .. }
                | RunnerResponse::MessageDelivered { .. }
                | RunnerResponse::AgentActionResult { .. }
                | RunnerResponse::SshUnlockAnswer { .. }
                | RunnerResponse::Executors { .. }
                | RunnerResponse::Executor { .. }
                | RunnerResponse::ExecAccepted { .. }
                | RunnerResponse::UpdateStarted { .. }
                | RunnerResponse::ImagesLoaded { .. },
            ) => Err(HttpError(
                StatusCode::BAD_GATEWAY,
                "server_error",
                "the server answered with the wrong response".into(),
            )),
            Ok(RunnerResponse::DelegateCreated { session_id }) => {
                self.bind(session_id, parent, permit);
                Ok(json_response(
                    StatusCode::OK,
                    &json!({"session_id": session_id.to_string()}),
                ))
            }
        }
    }

    /// Take back the slot of an earlier try of the same call. Old ones go away.
    fn take_unknown(&self, key: &str) -> Option<OwnedSemaphorePermit> {
        let mut unknown = self.inner.unknown.lock().expect("unknown lock");
        let keep = self.inner.settings.request_timeout * 2;
        unknown.retain(|_, (_, at)| at.elapsed() < keep);
        unknown.remove(key).map(|(permit, _)| permit)
    }

    /// Check that the caller owns the delegate. Returns the watch of its state.
    /// `Ok(None)` means the runner does not know the delegate.
    fn owned(
        &self,
        caller: TokenInfo,
        id: SessionId,
    ) -> Result<Option<watch::Receiver<Snapshot>>, HttpError> {
        let entries = self.inner.entries.lock().expect("entries lock");
        match entries.get(&id) {
            None => Ok(None),
            Some(entry) if entry.parent == Some(caller.session_id) => {
                Ok(Some(entry.tx.subscribe()))
            }
            Some(_) => Err(HttpError(
                StatusCode::NOT_FOUND,
                "not_found",
                "no such delegate".into(),
            )),
        }
    }

    async fn result(&self, caller: TokenInfo, id: SessionId) -> HttpResult {
        let Some(mut rx) = self.owned(caller, id)? else {
            return Ok(json_response(
                StatusCode::OK,
                &Snapshot::failed("runner restarted").to_json(),
            ));
        };
        let snapshot = wait_final(&mut rx, self.inner.settings.poll_wait).await;
        Ok(json_response(StatusCode::OK, &snapshot.to_json()))
    }

    /// The parent of the side chat that the token belongs to. The extension cannot name a
    /// parent: the server named it at the start.
    fn side_chat_link(
        &self,
        caller: TokenInfo,
    ) -> Result<(crate::side_chat::SideChatLink, SessionSupervisor<PiBackend>), HttpError> {
        let link = self
            .inner
            .side_chats
            .get(caller.session_id)
            .ok_or_else(|| {
                HttpError(
                    StatusCode::FORBIDDEN,
                    "forbidden",
                    "this session is not a side chat".into(),
                )
            })?;
        let supervisor = self.inner.supervisor.get().cloned().ok_or_else(|| {
            HttpError(
                StatusCode::SERVICE_UNAVAILABLE,
                "unavailable",
                "the runner is not ready".into(),
            )
        })?;
        Ok((link, supervisor))
    }

    /// The threads that the session of the caller can read. The server answers at each call, so
    /// the set is never old. When the server does not answer, the call fails (no guess).
    async fn readable_threads(
        &self,
        caller: TokenInfo,
    ) -> Result<Vec<perry_protocol::runner::ThreadInfo>, HttpError> {
        let request = RunnerRequest::ReadableThreads {
            session_id: caller.session_id,
        };
        match self.inner.requests.request(request).await {
            Ok(RunnerResponse::ReadableThreads { threads }) => Ok(threads),
            Ok(RunnerResponse::Error { message, .. }) => Err(HttpError(
                StatusCode::BAD_GATEWAY,
                "server_error",
                format!("the server refused the list of threads: {message}"),
            )),
            Ok(_) => Err(HttpError(
                StatusCode::BAD_GATEWAY,
                "server_error",
                "the server answered with the wrong response".into(),
            )),
            Err(e) => Err(HttpError(
                StatusCode::SERVICE_UNAVAILABLE,
                "unavailable",
                format!("the server did not answer: {e}"),
            )),
        }
    }

    async fn threads(&self, caller: TokenInfo) -> HttpResult {
        let threads = self.readable_threads(caller).await?;
        Ok(json_response(StatusCode::OK, &json!({"threads": threads})))
    }

    /// Read one thread: `target` is an id or `parent`. A thread in the list of related threads
    /// that the server gives now is read from its live process or its file. Any other id goes to
    /// the server (WI-151, WI-146), which checks the right of the user and names the file.
    async fn thread_entries(
        &self,
        caller: TokenInfo,
        target: &str,
        query: Option<&str>,
    ) -> HttpResult {
        let query = crate::side_chat::ReadQuery::parse(query)
            .map_err(|m| HttpError(StatusCode::BAD_REQUEST, "bad_request", m))?;
        let threads = self.readable_threads(caller).await?;
        let found = if target == "parent" {
            threads.iter().find(|t| t.relation == "parent")
        } else {
            let id: SessionId = target.parse().map_err(|_| {
                HttpError(
                    StatusCode::BAD_REQUEST,
                    "bad_request",
                    "thread must be an id or \"parent\"".into(),
                )
            })?;
            threads.iter().find(|t| t.id == id)
        };
        let Some(thread) = found else {
            if target == "parent" {
                return Err(HttpError(
                    StatusCode::FORBIDDEN,
                    "forbidden",
                    "this thread has no parent".into(),
                ));
            }
            // Not in the list of related threads. The thread can be any other session of this
            // workspace or a session of a linked workspace: the server checks the right of the
            // user, and the runner of the workspace reads the file (WI-151, WI-146).
            let thread_id: SessionId = target.parse().map_err(|_| {
                HttpError(
                    StatusCode::BAD_REQUEST,
                    "bad_request",
                    "thread must be an id or \"parent\"".into(),
                )
            })?;
            return self.linked_thread_entries(caller, thread_id, query).await;
        };
        let supervisor = self.inner.supervisor.get().cloned().ok_or_else(|| {
            HttpError(
                StatusCode::SERVICE_UNAVAILABLE,
                "unavailable",
                "the runner is not ready".into(),
            )
        })?;
        let link = crate::side_chat::SideChatLink {
            parent: thread.id,
            parent_file: thread.session_file.clone().map(Into::into),
            fork_entry_id: None,
        };
        let read = crate::side_chat::read_parent(&supervisor, &link, None).await;
        let mut page = crate::side_chat::read_page(&read.entries, &query, read.status(), read.live);
        page["thread"] = json!(thread);
        page["no_transcript"] = json!(read.no_transcript);
        Ok(json_response(StatusCode::OK, &page))
    }

    /// Read a session of a linked workspace through the server (WI-146). The page has the
    /// workspace of the thread.
    async fn linked_thread_entries(
        &self,
        caller: TokenInfo,
        thread_id: SessionId,
        query: crate::side_chat::ReadQuery,
    ) -> HttpResult {
        let answer = self
            .ask_server(RunnerRequest::ReadLinkedThread {
                session_id: caller.session_id,
                thread_id,
                before: query.before,
                limit: query.limit,
                max_chars_per_item: query.max_chars_per_item,
            })
            .await?;
        match answer {
            RunnerResponse::LinkedThreadPage { page } => Ok(json_response(StatusCode::OK, &page)),
            _ => Err(HttpError(
                StatusCode::BAD_GATEWAY,
                "server_error",
                "the server answered with the wrong response".into(),
            )),
        }
    }

    /// `GET /threads/search?query=&workspace=&thread=&limit=`: the search mode of `read_thread`
    /// (WI-146). The server searches the workspaces in scope. The sender is the session of the
    /// token.
    async fn search_threads(&self, caller: TokenInfo, query: Option<&str>) -> HttpResult {
        let text = crate::workspace_messages::query_value(query, "query").unwrap_or_default();
        if text.trim().is_empty() {
            return Err(HttpError(
                StatusCode::BAD_REQUEST,
                "bad_request",
                "query must not be empty".into(),
            ));
        }
        let limit = match crate::workspace_messages::query_value(query, "limit") {
            Some(v) if !v.is_empty() => Some(v.parse::<u32>().map_err(|_| {
                HttpError(
                    StatusCode::BAD_REQUEST,
                    "bad_request",
                    "limit must be a whole number".into(),
                )
            })?),
            _ => None,
        };
        let pick = |key: &str| {
            crate::workspace_messages::query_value(query, key).filter(|v| !v.trim().is_empty())
        };
        let answer = self
            .ask_server(RunnerRequest::SearchThreads {
                session_id: caller.session_id,
                query: text,
                workspace: pick("workspace"),
                thread: pick("thread"),
                limit,
            })
            .await?;
        match answer {
            RunnerResponse::ThreadSearch { hits, notes } => Ok(json_response(
                StatusCode::OK,
                &json!({"hits": hits, "notes": notes}),
            )),
            _ => Err(HttpError(
                StatusCode::BAD_GATEWAY,
                "server_error",
                "the server answered with the wrong response".into(),
            )),
        }
    }

    /// `GET /threads/files?thread=&project=&workspace=&path=&query=&offset=&limit=`: read or
    /// search files in a worktree or a project checkout (WI-154). The server names the root,
    /// checks the right of the user and counts the call. `path` can be empty (the root).
    async fn workspace_files(&self, caller: TokenInfo, query: Option<&str>) -> HttpResult {
        let bad = |m: &str| HttpError(StatusCode::BAD_REQUEST, "bad_request", m.to_owned());
        let pick = |key: &str| {
            crate::workspace_messages::query_value(query, key).filter(|v| !v.trim().is_empty())
        };
        let number = |key: &str| -> Result<Option<usize>, HttpError> {
            match crate::workspace_messages::query_value(query, key) {
                Some(v) if !v.is_empty() => v
                    .parse::<usize>()
                    .map(Some)
                    .map_err(|_| bad(&format!("{key} must be a whole number"))),
                _ => Ok(None),
            }
        };
        let path = crate::workspace_messages::query_value(query, "path")
            .ok_or_else(|| bad("path is missing"))?;
        let answer = self
            .ask_server(RunnerRequest::ReadWorkspaceFiles {
                session_id: caller.session_id,
                thread: pick("thread"),
                project: pick("project"),
                workspace: pick("workspace"),
                path,
                query: pick("query"),
                offset: number("offset")?,
                limit: number("limit")?,
            })
            .await?;
        match answer {
            RunnerResponse::WorkspaceFiles { result } => Ok(json_response(StatusCode::OK, &result)),
            _ => Err(HttpError(
                StatusCode::BAD_GATEWAY,
                "server_error",
                "the server answered with the wrong response".into(),
            )),
        }
    }

    async fn side_chat_context(&self, caller: TokenInfo) -> HttpResult {
        let (link, supervisor) = self.side_chat_link(caller)?;
        let side_file = supervisor
            .status(&caller.session_id.to_string())
            .await
            .ok()
            .and_then(|s| s.session_file);
        let answer = crate::side_chat::context(&supervisor, &link, side_file.as_deref()).await;
        Ok(json_response(StatusCode::OK, &answer.to_json()))
    }

    async fn side_chat_entries(&self, caller: TokenInfo, query: Option<&str>) -> HttpResult {
        let (link, supervisor) = self.side_chat_link(caller)?;
        let query = crate::side_chat::ReadQuery::parse(query)
            .map_err(|m| HttpError(StatusCode::BAD_REQUEST, "bad_request", m))?;
        let parent = crate::side_chat::read_parent(&supervisor, &link, None).await;
        let page =
            crate::side_chat::read_page(&parent.entries, &query, parent.status(), parent.live);
        Ok(json_response(StatusCode::OK, &page))
    }

    async fn abort(&self, caller: TokenInfo, id: SessionId) -> HttpResult {
        let Some(mut rx) = self.owned(caller, id)? else {
            return Ok(json_response(
                StatusCode::OK,
                &Snapshot::failed("runner restarted").to_json(),
            ));
        };
        if !rx.borrow().status.is_final()
            && let Some(supervisor) = self.inner.supervisor.get()
        {
            // The agent can be between runs. Then the command has no effect.
            if let Err(e) = supervisor
                .send(&id.to_string(), crate::commands::abort())
                .await
            {
                tracing::debug!(delegate = %id, error = %e, "abort command failed");
            }
        }
        let snapshot = wait_final(&mut rx, self.inner.settings.abort_wait).await;
        Ok(json_response(StatusCode::OK, &snapshot.to_json()))
    }
}

fn exec_response(result: Result<Value, crate::exec::ExecError>) -> HttpResult {
    match result {
        Ok(value) => Ok(json_response(StatusCode::OK, &value)),
        Err(e) => Err(HttpError(
            StatusCode::from_u16(e.status).unwrap_or(StatusCode::BAD_GATEWAY),
            e.code,
            e.message,
        )),
    }
}

/// Wait until the state is final, for at most `limit`. Returns the newest state.
async fn wait_final(rx: &mut watch::Receiver<Snapshot>, limit: Duration) -> Snapshot {
    let waited = tokio::time::timeout(limit, rx.wait_for(|s| s.status.is_final()))
        .await
        .map(|r| r.map(|snapshot| snapshot.clone()));
    match waited {
        Ok(Ok(snapshot)) => snapshot,
        Ok(Err(_)) => Snapshot::failed("the delegate state is gone"),
        Err(_) => rx.borrow().clone(),
    }
}

/// The body of `POST /workspaces/message`. There is no sender field.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WorkspaceMessageBody {
    #[serde(default)]
    session: Option<SessionId>,
    text: String,
    #[serde(default)]
    mode: Option<perry_protocol::runner::MessageMode>,
    #[serde(default)]
    project: Option<String>,
    #[serde(default)]
    workspace: Option<String>,
    #[serde(default)]
    title: Option<String>,
}

/// The body of `POST /agent-actions`. There is no session field: the token names it.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AgentActionBody {
    tool: String,
    action: String,
    #[serde(default)]
    args: Value,
}

/// How long a call of an agent action waits for the server. A confirmation of the user can
/// take 10 minutes (design-v10 section 5), so this is a little longer.
const AGENT_ACTION_WAIT: Duration = Duration::from_secs(11 * 60);

/// How long `POST /load-images` waits for the server. A copy of several GB can take many
/// minutes. The pi tool waits a little longer, so this route answers first.
const LOAD_IMAGES_WAIT: Duration = Duration::from_secs(45 * 60);

/// The body of `POST /load-images`. There is no session field: the token names it.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LoadImagesBody {
    images: Vec<String>,
}

#[derive(Deserialize)]
struct UpdateBody {
    tag: String,
}

#[derive(Deserialize)]
struct CreateBody {
    parent_session_id: SessionId,
    tool_call_id: String,
    task: String,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    model: Option<String>,
}

fn parse_id(text: &str) -> Result<SessionId, HttpError> {
    text.parse().map_err(|_| {
        HttpError(
            StatusCode::BAD_REQUEST,
            "bad_request",
            "the delegate id is not valid".into(),
        )
    })
}

async fn read_body<T: serde::de::DeserializeOwned>(req: Request<Incoming>) -> Result<T, HttpError> {
    let bad = |message: String| HttpError(StatusCode::BAD_REQUEST, "bad_request", message);
    let bytes = Limited::new(req.into_body(), MAX_BODY_BYTES)
        .collect()
        .await
        .map_err(|_| bad(format!("the body is larger than {MAX_BODY_BYTES} bytes")))?
        .to_bytes();
    serde_json::from_slice(&bytes).map_err(|e| bad(format!("the body is not valid: {e}")))
}

async fn serve(listener: tokio::net::TcpListener, inner: Weak<Inner>) {
    loop {
        let Ok((stream, _)) = listener.accept().await else {
            // A transient accept error (for example no file descriptors). Try again.
            tokio::time::sleep(Duration::from_millis(100)).await;
            continue;
        };
        let inner = inner.clone();
        tokio::spawn(async move {
            let service = service_fn(move |req| {
                let inner = inner.upgrade();
                async move {
                    Ok::<_, Infallible>(match inner {
                        Some(inner) => Delegates { inner }.handle(req).await,
                        None => json_response(
                            StatusCode::SERVICE_UNAVAILABLE,
                            &json!({"code": "unavailable", "message": "the runner stops"}),
                        ),
                    })
                }
            });
            let conn = hyper::server::conn::http1::Builder::new()
                .serve_connection(TokioIo::new(stream), service);
            if let Err(e) = conn.await {
                tracing::debug!(error = %e, "delegate HTTP connection ended");
            }
        });
    }
}

// ---- the result of a run ----

/// The final result from an `agent_end` event: the status from the `stopReason` of the last
/// assistant message, the text of that message and the summed usage.
fn outcome_of(event: &Value) -> Snapshot {
    let messages = event
        .get("messages")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    let (mut input, mut output, mut cost) = (0u64, 0u64, 0f64);
    let mut last: Option<&Value> = None;
    for m in messages
        .iter()
        .filter(|m| m.get("role").and_then(Value::as_str) == Some("assistant"))
    {
        if let Some(usage) = m.get("usage") {
            input += usage.get("input").and_then(Value::as_u64).unwrap_or(0);
            output += usage.get("output").and_then(Value::as_u64).unwrap_or(0);
            cost += usage
                .pointer("/cost/total")
                .and_then(Value::as_f64)
                .unwrap_or(0.0);
        }
        last = Some(m);
    }
    let stop = last
        .and_then(|m| m.get("stopReason"))
        .and_then(Value::as_str);
    let status = match stop {
        Some("aborted") => Status::Aborted,
        Some("error") => Status::Failed,
        _ => Status::Done,
    };
    let mut text = last.map(assistant_text).unwrap_or_default();
    if text.is_empty()
        && let Some(error) = last
            .and_then(|m| m.get("errorMessage"))
            .and_then(Value::as_str)
    {
        text = error.to_owned();
    }
    Snapshot {
        status,
        text: truncate(text, MAX_TEXT_BYTES),
        usage: json!({"input": input, "output": output, "cost_usd": cost}),
    }
}

/// The text blocks of an assistant message, joined by a blank line.
fn assistant_text(message: &Value) -> String {
    match message.get("content") {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(blocks)) => blocks
            .iter()
            .filter(|b| b.get("type").and_then(Value::as_str) == Some("text"))
            .filter_map(|b| b.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n\n"),
        _ => String::new(),
    }
}

/// Cut a text at `max` bytes on a character boundary. A cut text ends with a note.
fn truncate(mut text: String, max: usize) -> String {
    if text.len() <= max {
        return text;
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text.truncate(end);
    text.push_str("\n[the text was cut]");
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id() -> SessionId {
        SessionId::new()
    }

    fn end(stop: &str, text: &str) -> Value {
        json!({"type": "agent_end", "willRetry": false, "messages": [
            {"role": "user", "content": "task"},
            {"role": "assistant", "stopReason": stop,
             "content": [{"type": "text", "text": text}],
             "usage": {"input": 10, "output": 5, "cost": {"total": 0.25}}},
        ]})
    }

    fn service() -> (Delegates, SessionId) {
        let d = Delegates::new(DelegateSettings::default());
        let sid = id();
        d.inner
            .entries
            .lock()
            .unwrap()
            .insert(sid, Entry::new(Snapshot::pending(Status::Starting)));
        (d, sid)
    }

    fn status_of(d: &Delegates, sid: SessionId) -> Snapshot {
        d.inner.entries.lock().unwrap()[&sid].tx.borrow().clone()
    }

    #[test]
    fn the_first_run_ends_as_done_failed_or_aborted() {
        for (stop, want) in [
            ("stop", Status::Done),
            ("toolUse", Status::Done),
            ("error", Status::Failed),
            ("aborted", Status::Aborted),
        ] {
            let (d, sid) = service();
            let key = sid.to_string();
            d.observe(&key, &json!({"type": "agent_start"}));
            assert_eq!(status_of(&d, sid).status, Status::Running);
            d.observe(&key, &end(stop, "the answer"));
            let s = status_of(&d, sid);
            assert_eq!(s.status, want, "{stop}");
            assert_eq!(s.text, "the answer");
            assert_eq!(s.usage, json!({"input": 10, "output": 5, "cost_usd": 0.25}));
        }
    }

    #[test]
    fn a_later_run_does_not_change_the_result() {
        let (d, sid) = service();
        let key = sid.to_string();
        d.observe(&key, &json!({"type": "agent_start"}));
        d.observe(&key, &end("stop", "first"));
        d.observe(&key, &json!({"type": "agent_start"}));
        d.observe(&key, &end("error", "second"));
        d.observe(
            &key,
            &json!({"type": SESSION_STOPPED_EVENT, "reason": "exited"}),
        );
        let s = status_of(&d, sid);
        assert_eq!((s.status, s.text.as_str()), (Status::Done, "first"));
    }

    #[test]
    fn an_agent_end_that_will_retry_does_not_end_the_run() {
        let (d, sid) = service();
        let key = sid.to_string();
        d.observe(&key, &json!({"type": "agent_start"}));
        let mut retry = end("error", "overloaded");
        retry["willRetry"] = json!(true);
        d.observe(&key, &retry);
        assert_eq!(status_of(&d, sid).status, Status::Running);
        d.observe(&key, &end("stop", "ok"));
        assert_eq!(status_of(&d, sid).status, Status::Done);
    }

    #[test]
    fn a_process_exit_before_the_end_is_a_failure() {
        let (d, sid) = service();
        let key = sid.to_string();
        d.observe(&key, &json!({"type": "agent_start"}));
        d.observe(
            &key,
            &json!({"type": SESSION_STOPPED_EVENT, "reason": "exited"}),
        );
        let s = status_of(&d, sid);
        assert_eq!(
            (s.status, s.text.as_str()),
            (Status::Failed, "process exited")
        );
    }

    #[test]
    fn the_end_releases_the_slot_of_the_parent() {
        let (d, sid) = service();
        let parent = id();
        let slot = d.slot(parent);
        let permit = slot.clone().try_acquire_owned().unwrap();
        d.bind(sid, parent, permit);
        assert_eq!(slot.available_permits(), d.inner.settings.max_open - 1);
        d.observe(&sid.to_string(), &end("stop", "x"));
        assert_eq!(slot.available_permits(), d.inner.settings.max_open);
    }

    #[test]
    fn a_session_that_the_runner_does_not_know_is_a_restart() {
        let d = Delegates::new(DelegateSettings::default());
        let (parent, sid) = (id(), id());
        let permit = d.slot(parent).try_acquire_owned().unwrap();
        d.bind(sid, parent, permit);
        let s = status_of(&d, sid);
        assert_eq!(
            (s.status, s.text.as_str()),
            (Status::Failed, "runner restarted")
        );
        assert_eq!(
            d.slot(parent).available_permits(),
            d.inner.settings.max_open
        );
    }

    #[test]
    fn text_is_cut_on_a_character_boundary() {
        let text = "é".repeat(MAX_TEXT_BYTES); // 2 bytes each
        let cut = truncate(text, MAX_TEXT_BYTES);
        assert!(cut.ends_with("[the text was cut]"));
        assert!(cut.len() <= MAX_TEXT_BYTES + 32);
        assert_eq!(truncate("short".into(), 10), "short");
    }

    #[test]
    fn the_error_message_is_the_text_of_a_failed_run() {
        let event = json!({"type": "agent_end", "messages": [
            {"role": "assistant", "stopReason": "error", "content": [], "errorMessage": "401"}]});
        let s = outcome_of(&event);
        assert_eq!((s.status, s.text.as_str()), (Status::Failed, "401"));
    }

    #[test]
    fn a_token_belongs_to_one_process() {
        let d = Delegates::new(DelegateSettings::default());
        let sid = id();
        let first = d.mint_token(sid, 0);
        let second = d.mint_token(sid, 0);
        assert_ne!(first, second);
        assert!(d.authenticate(Some(&format!("Bearer {first}"))).is_none());
        let info = d.authenticate(Some(&format!("Bearer {second}"))).unwrap();
        assert_eq!(info.session_id, sid);
        assert!(d.authenticate(Some("Bearer nope")).is_none());
        assert!(d.authenticate(None).is_none());
        d.observe(
            &sid.to_string(),
            &json!({"type": SESSION_STOPPED_EVENT, "reason": "idle"}),
        );
        assert!(d.authenticate(Some(&format!("Bearer {second}"))).is_none());
    }

    #[tokio::test]
    async fn requests_fail_without_a_connection_and_on_disconnect() {
        let r = Arc::new(RunnerRequests::new(Duration::from_secs(5)));
        let body = || RunnerRequest::CreateDelegate {
            delegate_key: "k".into(),
            parent_session_id: SessionId::new(),
            task: "t".into(),
            title: None,
            model: None,
        };
        assert_eq!(r.request(body()).await, Err(RequestError::Disconnected));
        let (tx, mut rx) = mpsc::channel(8);
        r.attach(1, tx);
        let r2 = r.clone();
        let call = tokio::spawn(async move { r2.request(body()).await });
        let sent = rx.recv().await.unwrap();
        let RunnerToServer::Request { rid, .. } = sent else {
            panic!("expected a request");
        };
        assert!(rid.starts_with("r-"));
        r.detach(1);
        assert_eq!(call.await.unwrap(), Err(RequestError::Disconnected));
        assert!(!r.resolve(
            &rid,
            RunnerResponse::Error {
                code: "x".into(),
                message: "y".into()
            }
        ));
    }

    #[tokio::test]
    async fn a_request_times_out_and_a_late_response_is_dropped() {
        let r = Arc::new(RunnerRequests::new(Duration::from_millis(50)));
        let (tx, mut rx) = mpsc::channel(8);
        r.attach(1, tx);
        let result = r
            .request(RunnerRequest::CreateDelegate {
                delegate_key: "k".into(),
                parent_session_id: SessionId::new(),
                task: "t".into(),
                title: None,
                model: None,
            })
            .await;
        assert_eq!(result, Err(RequestError::Timeout));
        let RunnerToServer::Request { rid, .. } = rx.recv().await.unwrap() else {
            panic!("expected a request");
        };
        assert!(!r.resolve(
            &rid,
            RunnerResponse::Error {
                code: "x".into(),
                message: "y".into()
            }
        ));
    }

    #[tokio::test]
    async fn a_response_reaches_the_waiting_request() {
        let r = Arc::new(RunnerRequests::new(Duration::from_secs(5)));
        let (tx, mut rx) = mpsc::channel(8);
        r.attach(1, tx);
        let sid = SessionId::new();
        let r2 = r.clone();
        let call = tokio::spawn(async move {
            r2.request(RunnerRequest::CreateDelegate {
                delegate_key: "k".into(),
                parent_session_id: SessionId::new(),
                task: "t".into(),
                title: None,
                model: None,
            })
            .await
        });
        let RunnerToServer::Request { rid, .. } = rx.recv().await.unwrap() else {
            panic!("expected a request");
        };
        assert!(r.resolve(&rid, RunnerResponse::DelegateCreated { session_id: sid }));
        assert_eq!(
            call.await.unwrap(),
            Ok(RunnerResponse::DelegateCreated { session_id: sid })
        );
    }
}
