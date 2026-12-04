//! An in-process fake Perry server for the tests. It uses axum on 127.0.0.1.
#![allow(dead_code)]

use axum::Router;
use axum::body::Body;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post};
use perry_client_core::Backoff;
use perry_client_core::{ClientStore, MemoryCache, MemoryCredentials, Options, ServerId};
use perry_protocol::client_ws::{ClientMsg, ResyncStatus, ServerMsg};
use perry_protocol::rest::{
    CreateChatRequest, CreateSessionRequest, CreateSideChatRequest, PromptRequest, SetModelRequest,
    UiResponseRequest, UpdateSessionRequest,
};
use perry_protocol::{Session, SessionId};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::broadcast;

/// A UUID v7 string with a number in the last group.
pub fn id(n: u64) -> String {
    format!("018f6b2e-7c3a-7b1e-8a4d-{n:012x}")
}

pub fn sid(n: u64) -> SessionId {
    id(n).parse().unwrap()
}

pub fn workspace_json(n: u64, name: &str) -> Value {
    json!({"id": id(n), "slug": name, "name": name, "owner_id": id(900), "runner_state": "running",
           "runner_image": null, "created_at": "2026-01-01T00:00:00Z", "archived_at": null, "my_role": "owner"})
}

pub fn project_json(n: u64, ws: u64, name: &str) -> Value {
    json!({"id": id(n), "workspace_id": id(ws), "slug": name, "name": name, "git_url": null,
           "default_branch": "main", "path": format!("/ws/projects/{name}"),
           "created_at": "2026-01-01T00:00:00Z", "archived_at": null})
}

pub fn session_json(n: u64, ws: u64, project: u64, status: &str, activity: &str) -> Value {
    json!({"id": id(n), "workspace_id": id(ws), "project_id": id(project), "pi_session_id": null,
           "title": format!("session {n}"), "cwd": "/ws/projects/x", "worktree": null, "model": null,
           "status": status, "trigger": "manual", "schedule_run_id": null, "created_by": null,
           "created_at": "2026-01-01T00:00:00Z", "last_activity_at": activity, "archived_at": null,
           "cost_usd": 0.0, "tokens_in": 0, "tokens_out": 0})
}

pub fn user_message(ts: f64, text: &str) -> Value {
    json!({"type": "message", "message": {"role": "user", "content": text, "timestamp": ts}})
}

pub fn message_end(ts: f64, text: &str) -> Value {
    json!({"type": "message_end", "message": {"role": "assistant",
        "content": [{"type": "text", "text": text}], "model": "m", "stopReason": "stop", "timestamp": ts}})
}

#[derive(Clone)]
enum Push {
    Msg(Box<ServerMsg>),
    Kick,
}

#[derive(Default)]
struct FakeState {
    token: Option<String>,
    workspaces: Vec<Value>,
    projects: Vec<Value>,
    sessions: Vec<Value>,
    entries: HashMap<SessionId, Vec<Value>>,
    /// Page the entries by this count (a server with paging, WI-136). `None`: all in one answer.
    entries_page_size: Option<usize>,
    /// The number of requests of `GET /sessions/{s}/entries`.
    entries_requests: usize,
    /// The events that the "ring buffer" holds, in order.
    events: HashMap<SessionId, Vec<(u64, Value)>>,
    /// The epoch of the event stream of a session. A session without an epoch behaves like
    /// a server from before the epoch change: no epoch and no watermark anywhere.
    epochs: HashMap<SessionId, String>,
    /// Answer each resync like a server whose runner does not know the session.
    resync_unknown: bool,
    /// The `restored_from` value that a restore (`archived: false`) answers with.
    restored_from: Option<String>,
    /// The pi queue that `GET /sessions/{s}/entries` returns (none: the field is missing).
    queues: HashMap<SessionId, Value>,
    /// UI requests that wait for an answer. The server sends them with a subscription.
    pending_ui: HashMap<SessionId, Vec<Value>>,
    prompts: Vec<(String, PromptRequest)>,
    ui_responses: Vec<(String, UiResponseRequest)>,
    created: Vec<(String, CreateSessionRequest)>,
    chats: Vec<(String, CreateChatRequest)>,
    side_chats: Vec<(String, CreateSideChatRequest)>,
    /// The forks made through `POST /sessions/{s}/fork`: the source and the entry id.
    forks: Vec<(String, String)>,
    aborts: Vec<String>,
    models: Vec<(String, SetModelRequest)>,
    updates: Vec<(String, UpdateSessionRequest)>,
    client_msgs: Vec<ClientMsg>,
    /// The marks of the user, by session ID.
    marks: HashMap<String, Value>,
    marks_puts: Vec<(String, perry_protocol::rest::PutSessionMarks)>,
    /// The shared panel tabs by session ID, and the writes that the server took.
    panel_tabs: HashMap<String, perry_protocol::PanelTabs>,
    panel_tab_puts: Vec<(String, perry_protocol::rest::PutPanelTabs)>,
    /// The links of every workspace (design v9 section 3). `None`: the route answers 404, like
    /// a server before design v9.
    links: Option<Vec<Value>>,
    /// The number of requests of `GET /workspaces/{ws}/links`.
    links_requests: usize,
    /// The workspaces whose session list answers 403.
    forbidden_lists: Vec<String>,
}

pub struct Shared {
    state: Mutex<FakeState>,
    tx: broadcast::Sender<Push>,
    blocked: AtomicBool,
    fail_entries: AtomicBool,
    /// A request for an older page (`before`) never answers.
    hang_older: AtomicBool,
    /// When set, `POST /projects/{p}/sessions` waits for this gate before it answers.
    create_gate: Mutex<Option<Arc<tokio::sync::Notify>>>,
    /// When set, `GET /workspaces/{ws}/sessions` takes its snapshot, then waits for this gate.
    /// The gate of the next session list, and the connection count that the list must pass.
    list_gate: Mutex<Option<(usize, Arc<tokio::sync::Notify>)>>,
    /// The next `GET /sessions/{s}/children` reads its answer, then waits for this gate.
    children_gate: Mutex<Option<Arc<tokio::sync::Notify>>>,
    conns: AtomicUsize,
    total_conns: AtomicUsize,
}

pub struct Fake {
    pub addr: SocketAddr,
    pub shared: Arc<Shared>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Fake {
    fn drop(&mut self) {
        self.task.abort();
    }
}

type St = State<Arc<Shared>>;

fn authorized(shared: &Shared, headers: &HeaderMap) -> bool {
    match &shared.state.lock().unwrap().token {
        None => true,
        Some(token) => {
            headers
                .get(header::AUTHORIZATION)
                .and_then(|v| v.to_str().ok())
                == Some(format!("Bearer {token}").as_str())
        }
    }
}

macro_rules! auth {
    ($shared:expr, $headers:expr) => {
        if !authorized(&$shared, &$headers) {
            return (
                StatusCode::UNAUTHORIZED,
                r#"{"code":"unauthorized","message":"no"}"#,
            )
                .into_response();
        }
    };
}

fn list(items: Vec<Value>) -> Response {
    axum::Json(json!({ "items": items })).into_response()
}

impl Fake {
    pub async fn start() -> Self {
        let (tx, _) = broadcast::channel(256);
        let shared = Arc::new(Shared {
            state: Mutex::new(FakeState::default()),
            tx,
            blocked: AtomicBool::new(false),
            fail_entries: AtomicBool::new(false),
            hang_older: AtomicBool::new(false),
            create_gate: Mutex::new(None),
            list_gate: Mutex::new(None),
            children_gate: Mutex::new(None),
            conns: AtomicUsize::new(0),
            total_conns: AtomicUsize::new(0),
        });
        let app = Router::new()
            .route(
                "/api/v1/version",
                get(|| async {
                    axum::Json(json!({"service": "perry", "version": "0.1.0", "protocol": 6}))
                }),
            )
            .route("/api/v1/workspaces", get(workspaces).post(create_workspace))
            .route("/api/v1/workspaces/{ws}", patch(update_workspace))
            .route("/api/v1/workspaces/{ws}/projects", get(projects))
            .route("/api/v1/workspaces/{ws}/links", get(links))
            .route(
                "/api/v1/workspaces/{ws}/sessions",
                get(sessions).post(create_chat),
            )
            .route("/api/v1/workspaces/{ws}/session-marks", get(session_marks))
            .route("/api/v1/sessions/{s}/marks", axum::routing::put(put_marks))
            .route(
                "/api/v1/sessions/{s}/panel-tabs",
                get(get_panel_tabs).put(put_panel_tabs),
            )
            .route("/api/v1/sessions/{s}/delegates", get(delegates))
            .route("/api/v1/sessions/{s}/children", get(children))
            .route("/api/v1/sessions/{s}/side-chats", post(create_side_chat))
            .route("/api/v1/sessions/{s}/fork", post(fork_session))
            .route("/api/v1/projects/{p}/sessions", post(create_session))
            .route(
                "/api/v1/projects/{p}/initial-commit",
                post(|| async { axum::Json(json!({"created": true})) }),
            )
            .route("/api/v1/sessions/{s}/entries", get(entries))
            .route("/api/v1/sessions/{s}/prompt", post(prompt))
            .route("/api/v1/sessions/{s}/ui-response", post(ui_response))
            .route("/api/v1/sessions/{s}/abort", post(abort))
            .route("/api/v1/sessions/{s}/model", post(set_model))
            .route("/api/v1/sessions/{s}", patch(update_session))
            .route("/api/v1/auth/login", get(login))
            .route("/api/v1/auth/token", post(token))
            .route("/api/v1/ws", get(ws_handler))
            .with_state(shared.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let task = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        Fake { addr, shared, task }
    }

    pub fn url(&self) -> String {
        format!("http://{}", self.addr)
    }

    fn with<R>(&self, f: impl FnOnce(&mut FakeState) -> R) -> R {
        f(&mut self.shared.state.lock().unwrap())
    }

    pub fn require_token(&self, token: &str) {
        self.with(|s| s.token = Some(token.to_owned()));
    }

    pub fn add_workspace(&self, v: Value) {
        self.with(|s| s.workspaces.push(v));
    }

    /// Set the answer of `GET /workspaces/{ws}/links`: link items, or `None` for a 404.
    pub fn set_links(&self, items: Option<Vec<Value>>) {
        self.with(|s| s.links = items);
    }

    pub fn links_requests(&self) -> usize {
        self.with(|s| s.links_requests)
    }

    /// Make the session list of a workspace answer 403 (or answer again).
    pub fn set_list_forbidden(&self, ws: &str, forbidden: bool) {
        self.with(|s| {
            s.forbidden_lists.retain(|w| w != ws);
            if forbidden {
                s.forbidden_lists.push(ws.to_owned());
            }
        });
    }

    pub fn add_project(&self, v: Value) {
        self.with(|s| s.projects.push(v));
    }

    pub fn add_session(&self, v: Value) {
        self.with(|s| s.sessions.push(v));
    }

    /// Replace the stored session with the same `id`.
    pub fn replace_session(&self, v: Value) {
        self.with(|s| {
            if let Some(x) = s.sessions.iter_mut().find(|x| x["id"] == v["id"]) {
                *x = v;
            }
        });
    }

    /// Set the marks that the server returns for a session.
    pub fn set_marks(&self, session: &str, marks: Value) {
        self.with(|s| {
            s.marks.insert(session.to_owned(), marks);
        });
    }

    /// Forget the marks of a session (the list of the server does not have them).
    pub fn remove_marks(&self, session: &str) {
        self.with(|s| {
            s.marks.remove(session);
        });
    }

    /// Set the shared panel tabs that the server has for a session.
    pub fn set_panel_tabs(&self, session: &str, list: perry_protocol::PanelTabs) {
        self.with(|s| {
            s.panel_tabs.insert(session.to_owned(), list);
        });
    }

    pub fn panel_tabs_of(&self, session: &str) -> perry_protocol::PanelTabs {
        self.with(|s| s.panel_tabs.get(session).cloned().unwrap_or_default())
    }

    /// The writes of the panel tabs that the server took (a conflict is not in this list).
    pub fn panel_tab_puts(&self) -> Vec<(String, perry_protocol::rest::PutPanelTabs)> {
        self.with(|s| s.panel_tab_puts.clone())
    }

    pub fn marks_puts(&self) -> Vec<(String, perry_protocol::rest::PutSessionMarks)> {
        self.with(|s| s.marks_puts.clone())
    }

    /// Remove a session from the lists of the server.
    pub fn remove_session(&self, session: &str) {
        self.with(|s| s.sessions.retain(|x| x["id"] != session));
    }

    /// Page the entries by `size` entries, newest first, like a server with paging.
    pub fn set_entries_page_size(&self, size: Option<usize>) {
        self.with(|s| s.entries_page_size = size);
    }

    pub fn entries_requests(&self) -> usize {
        self.with(|s| s.entries_requests)
    }

    pub fn set_entries(&self, session: SessionId, entries: Vec<Value>) {
        self.with(|s| {
            s.entries.insert(session, entries);
        });
    }

    /// Answer each resync with a gap and no epoch, like a server whose runner restarted and
    /// does not know the session (`unknown_session`).
    pub fn set_resync_unknown(&self, on: bool) {
        self.with(|s| s.resync_unknown = on);
    }

    /// Set the epoch of a session. The fake then sends it with events, entries and results.
    pub fn set_epoch(&self, session: SessionId, epoch: &str) {
        self.with(|s| {
            s.epochs.insert(session, epoch.to_owned());
        });
    }

    /// Make a restore (`archived: false`) answer with this `restored_from` value.
    pub fn set_restored_from(&self, value: &str) {
        self.with(|s| s.restored_from = Some(value.to_owned()));
    }

    /// Set the queue that the entries answer carries (the `queue` field).
    pub fn set_queue(&self, session: SessionId, steering: &[&str], follow_up: &[&str]) {
        self.with(|s| {
            s.queues.insert(
                session,
                json!({"steering": steering, "follow_up": follow_up}),
            );
        });
    }

    /// Open a UI request. The fake sends it with each subscription of the session.
    pub fn add_pending_ui(&self, session: SessionId, request: Value) {
        self.with(|s| s.pending_ui.entry(session).or_default().push(request));
    }

    pub fn clear_pending_ui(&self, session: SessionId) {
        self.with(|s| {
            s.pending_ui.remove(&session);
        });
    }

    /// Log an event and send it to the clients that subscribed to the session.
    pub fn publish(&self, session: SessionId, seq: u64, event: Value) {
        self.log_event(session, seq, event.clone());
        self.send_event(session, seq, event);
    }

    /// Send an event without a log entry, in the current epoch of the session.
    pub fn send_event(&self, session: SessionId, seq: u64, event: Value) {
        let epoch = self.with(|s| s.epochs.get(&session).cloned());
        self.send(ServerMsg::SessionEvent {
            session_id: session,
            epoch,
            seq,
            event,
        });
    }

    /// Log an event, but do not send it.
    pub fn log_event(&self, session: SessionId, seq: u64, event: Value) {
        self.with(|s| s.events.entry(session).or_default().push((seq, event)));
    }

    /// Forget the logged events (the ring buffer wrapped, or the runner restarted).
    pub fn clear_events(&self, session: SessionId) {
        self.with(|s| {
            s.events.remove(&session);
        });
    }

    pub fn send(&self, msg: ServerMsg) {
        let _ = self.shared.tx.send(Push::Msg(Box::new(msg)));
    }

    /// Make `POST /projects/{p}/sessions` store the session and then wait. The answer is the
    /// session as it was stored (so it gets older while the gate is closed). Call
    /// `notify_one` on the gate to send the answer.
    pub fn gate_create(&self) -> Arc<tokio::sync::Notify> {
        let gate = Arc::new(tokio::sync::Notify::new());
        *self.shared.create_gate.lock().unwrap() = Some(gate.clone());
        gate
    }

    /// Make the next session list of a later WebSocket connection take its snapshot and then
    /// wait. Call `notify_one` on the gate to send the answer.
    /// Make the next children list wait after it has read its answer. Call `notify_one` on
    /// the result to let it go.
    pub fn gate_next_children(&self) -> Arc<tokio::sync::Notify> {
        let gate = Arc::new(tokio::sync::Notify::new());
        *self.shared.children_gate.lock().unwrap() = Some(gate.clone());
        gate
    }

    pub fn gate_next_list(&self) -> Arc<tokio::sync::Notify> {
        let gate = Arc::new(tokio::sync::Notify::new());
        let after = self.total_connections();
        *self.shared.list_gate.lock().unwrap() = Some((after, gate.clone()));
        gate
    }

    /// Close all WebSocket connections.
    pub fn kick(&self) {
        let _ = self.shared.tx.send(Push::Kick);
    }

    /// Refuse new WebSocket connections.
    pub fn block_ws(&self, blocked: bool) {
        self.shared.blocked.store(blocked, Ordering::SeqCst);
    }

    /// Make a request for an older page of the entries (`before`) hang. The newest page still
    /// answers.
    pub fn hang_older_entries(&self, hang: bool) {
        self.shared.hang_older.store(hang, Ordering::SeqCst);
    }

    /// Make `GET /sessions/{s}/entries` fail with status 500.
    pub fn fail_entries(&self, fail: bool) {
        self.shared.fail_entries.store(fail, Ordering::SeqCst);
    }

    pub fn open_connections(&self) -> usize {
        self.shared.conns.load(Ordering::SeqCst)
    }

    pub fn total_connections(&self) -> usize {
        self.shared.total_conns.load(Ordering::SeqCst)
    }

    pub fn client_msgs(&self) -> Vec<ClientMsg> {
        self.with(|s| s.client_msgs.clone())
    }

    pub fn prompts(&self) -> Vec<(String, PromptRequest)> {
        self.with(|s| s.prompts.clone())
    }

    pub fn ui_responses(&self) -> Vec<(String, UiResponseRequest)> {
        self.with(|s| s.ui_responses.clone())
    }

    pub fn aborts(&self) -> Vec<String> {
        self.with(|s| s.aborts.clone())
    }

    pub fn models(&self) -> Vec<(String, SetModelRequest)> {
        self.with(|s| s.models.clone())
    }

    pub fn updates(&self) -> Vec<(String, UpdateSessionRequest)> {
        self.with(|s| s.updates.clone())
    }

    pub fn created(&self) -> Vec<(String, CreateSessionRequest)> {
        self.with(|s| s.created.clone())
    }

    /// The side chats made through `POST /sessions/{s}/side-chats`, with the parent.
    pub fn side_chats(&self) -> Vec<(String, CreateSideChatRequest)> {
        self.with(|s| s.side_chats.clone())
    }

    /// The forks made through `POST /sessions/{s}/fork`: the source session and the entry id.
    pub fn forks(&self) -> Vec<(String, String)> {
        self.with(|s| s.forks.clone())
    }

    /// The chats made through `POST /workspaces/{ws}/sessions`, with the workspace.
    pub fn chats(&self) -> Vec<(String, CreateChatRequest)> {
        self.with(|s| s.chats.clone())
    }
}

async fn workspaces(State(sh): St, h: HeaderMap) -> Response {
    auth!(sh, h);
    list(sh.state.lock().unwrap().workspaces.clone())
}

/// `POST /workspaces`: the new workspace gets the ID `id(100 + count)` and the user as owner.
async fn create_workspace(
    State(sh): St,
    h: HeaderMap,
    axum::Json(req): axum::Json<perry_protocol::rest::CreateWorkspaceRequest>,
) -> Response {
    auth!(sh, h);
    let mut st = sh.state.lock().unwrap();
    let n = 100 + st.workspaces.len() as u64;
    let mut ws = workspace_json(n, &req.name);
    ws["slug"] = Value::String(req.slug);
    st.workspaces.push(ws.clone());
    (StatusCode::CREATED, axum::Json(ws)).into_response()
}

/// `PATCH /workspaces/{ws}`: name and archive only.
async fn update_workspace(
    State(sh): St,
    h: HeaderMap,
    Path(ws): Path<String>,
    axum::Json(req): axum::Json<perry_protocol::rest::UpdateWorkspaceRequest>,
) -> Response {
    auth!(sh, h);
    let mut st = sh.state.lock().unwrap();
    let Some(item) = st.workspaces.iter_mut().find(|x| x["id"] == ws.as_str()) else {
        return (
            StatusCode::NOT_FOUND,
            r#"{"code":"not_found","message":"no"}"#,
        )
            .into_response();
    };
    if let Some(name) = req.name {
        item["name"] = Value::String(name);
    }
    match req.archived {
        Some(true) => item["archived_at"] = json!("2026-07-01T00:00:00Z"),
        Some(false) => item["archived_at"] = Value::Null,
        None => {}
    }
    axum::Json(item.clone()).into_response()
}

async fn projects(State(sh): St, h: HeaderMap, Path(ws): Path<String>) -> Response {
    auth!(sh, h);
    let items = sh
        .state
        .lock()
        .unwrap()
        .projects
        .iter()
        .filter(|p| p["workspace_id"] == ws.as_str())
        .cloned()
        .collect();
    list(items)
}

async fn delegates(State(sh): St, h: HeaderMap, Path(s): Path<String>) -> Response {
    auth!(sh, h);
    let items = sh
        .state
        .lock()
        .unwrap()
        .sessions
        .iter()
        .filter(|p| p["parent_session_id"] == s.as_str())
        .cloned()
        .collect();
    list(items)
}

#[derive(serde::Deserialize)]
struct ChildrenQuery {
    archived: Option<bool>,
}

/// `GET /sessions/{s}/children`: like the server, newest first, open children by default.
async fn children(
    State(sh): St,
    h: HeaderMap,
    Path(s): Path<String>,
    Query(q): Query<ChildrenQuery>,
) -> Response {
    auth!(sh, h);
    let archived = q.archived == Some(true);
    let mut items: Vec<Value> = sh
        .state
        .lock()
        .unwrap()
        .sessions
        .iter()
        .filter(|p| p["parent_session_id"] == s.as_str())
        .filter(|p| p["archived_at"].is_string() == archived)
        .cloned()
        .collect();
    items.sort_by(|a, b| {
        (b["created_at"].as_str(), b["id"].as_str())
            .cmp(&(a["created_at"].as_str(), a["id"].as_str()))
    });
    let gate = sh.children_gate.lock().unwrap().take();
    if let Some(gate) = gate {
        gate.notified().await;
    }
    list(items)
}

async fn create_side_chat(
    State(sh): St,
    h: HeaderMap,
    Path(s): Path<String>,
    axum::Json(req): axum::Json<CreateSideChatRequest>,
) -> Response {
    auth!(sh, h);
    let mut st = sh.state.lock().unwrap();
    let Some(parent) = st.sessions.iter().find(|x| x["id"] == s.as_str()).cloned() else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let n = 7000 + st.side_chats.len() as u64;
    let mut session = session_json(n, 0, 0, "idle", "2026-06-01T00:00:00Z");
    session["workspace_id"] = parent["workspace_id"].clone();
    session["project_id"] = parent["project_id"].clone();
    session["trigger"] = json!("side_chat");
    session["parent_session_id"] = json!(s);
    session["created_at"] = json!("2026-06-01T00:00:00Z");
    st.side_chats.push((s, req));
    st.sessions.push(session.clone());
    (StatusCode::CREATED, axum::Json(session)).into_response()
}

/// A fork from a message: a new top-level session with `forked_from`. The text is "text of
/// <entry id>"; the entry id `bad` is refused with the code `fork_cancelled`.
async fn fork_session(
    State(sh): St,
    h: HeaderMap,
    Path(s): Path<String>,
    axum::Json(req): axum::Json<perry_protocol::ForkSessionRequest>,
) -> Response {
    auth!(sh, h);
    let mut st = sh.state.lock().unwrap();
    let Some(source) = st.sessions.iter().find(|x| x["id"] == s.as_str()).cloned() else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if req.entry_id == "bad" {
        return (
            StatusCode::CONFLICT,
            axum::Json(
                json!({"code": "fork_cancelled", "message": "an extension cancelled the fork"}),
            ),
        )
            .into_response();
    }
    let n = 8000 + st.forks.len() as u64;
    let mut session = session_json(n, 0, 0, "idle", "2026-06-01T00:00:00Z");
    session["workspace_id"] = source["workspace_id"].clone();
    session["project_id"] = source["project_id"].clone();
    session["forked_from"] = json!(s);
    session["text"] = json!(format!("text of {}", req.entry_id));
    st.forks.push((s, req.entry_id));
    st.sessions.push({
        let mut row = session.clone();
        row.as_object_mut().unwrap().remove("text");
        row
    });
    (StatusCode::CREATED, axum::Json(session)).into_response()
}

async fn links(State(sh): St, h: HeaderMap, Path(_ws): Path<String>) -> Response {
    auth!(sh, h);
    let mut st = sh.state.lock().unwrap();
    st.links_requests += 1;
    match st.links.clone() {
        Some(items) => list(items),
        None => (
            StatusCode::NOT_FOUND,
            r#"{"code":"not_found","message":"no such route"}"#,
        )
            .into_response(),
    }
}

async fn sessions(State(sh): St, h: HeaderMap, Path(ws): Path<String>) -> Response {
    auth!(sh, h);
    if sh.state.lock().unwrap().forbidden_lists.contains(&ws) {
        return (
            StatusCode::FORBIDDEN,
            r#"{"code":"forbidden","message":"no"}"#,
        )
            .into_response();
    }
    let items = sh
        .state
        .lock()
        .unwrap()
        .sessions
        .iter()
        .filter(|p| p["workspace_id"] == ws.as_str())
        // Like the server: delegate sessions are not in the list of the workspace.
        .filter(|p| p["parent_session_id"].is_null())
        .cloned()
        .collect();
    // Only a list of a later connection takes the gate. A list of the first load that is still
    // running when the test sets the gate does not.
    let gate = {
        let mut slot = sh.list_gate.lock().unwrap();
        match slot.as_ref() {
            Some((after, _)) if sh.total_conns.load(Ordering::SeqCst) > *after => {
                slot.take().map(|(_, g)| g)
            }
            _ => None,
        }
    };
    if let Some(gate) = gate {
        gate.notified().await;
    }
    list(items)
}

async fn session_marks(State(sh): St, h: HeaderMap, Path(ws): Path<String>) -> Response {
    auth!(sh, h);
    let st = sh.state.lock().unwrap();
    let items = st
        .sessions
        .iter()
        .filter(|x| x["workspace_id"] == ws.as_str())
        .filter_map(|x| st.marks.get(x["id"].as_str()?).cloned())
        .collect();
    list(items)
}

async fn put_marks(
    State(sh): St,
    h: HeaderMap,
    Path(s): Path<String>,
    axum::Json(req): axum::Json<perry_protocol::rest::PutSessionMarks>,
) -> Response {
    auth!(sh, h);
    let mut st = sh.state.lock().unwrap();
    let Some(rev) = st
        .sessions
        .iter()
        .find(|x| x["id"] == s.as_str())
        .map(|x| x["activity_rev"].as_u64().unwrap_or(0))
    else {
        return (
            StatusCode::NOT_FOUND,
            r#"{"code":"not_found","message":"no"}"#,
        )
            .into_response();
    };
    let marks = st
        .marks
        .entry(s.clone())
        .or_insert_with(|| json!({"session_id": s}));
    match req.settled {
        Some(true) => {
            marks["settled_rev"] = json!(rev);
            marks["settled_at"] = json!("2026-07-01T00:00:00Z");
        }
        Some(false) => {
            marks["settled_rev"] = Value::Null;
            marks["settled_at"] = Value::Null;
            marks["unsettled_at"] = json!("2026-07-01T00:00:00Z");
        }
        None => {}
    }
    match req.seen {
        Some(true) => marks["seen_rev"] = json!(rev),
        Some(false) => marks["seen_rev"] = Value::Null,
        None => {}
    }
    let version = marks["version"].as_u64().unwrap_or(0) + 1;
    marks["version"] = json!(version);
    let out = marks.clone();
    st.marks_puts.push((s, req));
    axum::Json(out).into_response()
}

async fn get_panel_tabs(State(sh): St, h: HeaderMap, Path(s): Path<String>) -> Response {
    auth!(sh, h);
    let st = sh.state.lock().unwrap();
    axum::Json(st.panel_tabs.get(&s).cloned().unwrap_or_default()).into_response()
}

async fn put_panel_tabs(
    State(sh): St,
    h: HeaderMap,
    Path(s): Path<String>,
    axum::Json(req): axum::Json<perry_protocol::rest::PutPanelTabs>,
) -> Response {
    auth!(sh, h);
    let mut st = sh.state.lock().unwrap();
    let current = st.panel_tabs.get(&s).cloned().unwrap_or_default();
    if current.rev != req.rev {
        return (StatusCode::CONFLICT, axum::Json(current)).into_response();
    }
    let list = perry_protocol::PanelTabs {
        tabs: req.tabs.clone(),
        rev: req.rev + 1,
    };
    st.panel_tabs.insert(s.clone(), list.clone());
    st.panel_tab_puts.push((s, req));
    axum::Json(list).into_response()
}

async fn create_session(
    State(sh): St,
    h: HeaderMap,
    Path(p): Path<String>,
    axum::Json(req): axum::Json<CreateSessionRequest>,
) -> Response {
    auth!(sh, h);
    let session = {
        let mut st = sh.state.lock().unwrap();
        let ws = st
            .projects
            .iter()
            .find(|x| x["id"] == p.as_str())
            .map(|x| x["workspace_id"].clone());
        let n = 5000 + st.created.len() as u64;
        let mut session = session_json(n, 0, 0, "idle", "2026-06-01T00:00:00Z");
        session["workspace_id"] = ws.unwrap_or(Value::Null);
        session["project_id"] = Value::String(p.clone());
        st.created.push((p, req));
        st.sessions.push(session.clone());
        session
    };
    let gate = sh.create_gate.lock().unwrap().clone();
    if let Some(gate) = gate {
        gate.notified().await;
    }
    axum::Json(session).into_response()
}

async fn create_chat(
    State(sh): St,
    h: HeaderMap,
    Path(ws): Path<String>,
    axum::Json(req): axum::Json<CreateChatRequest>,
) -> Response {
    auth!(sh, h);
    let mut st = sh.state.lock().unwrap();
    let n = 6000 + st.chats.len() as u64;
    let mut session = session_json(n, 0, 0, "idle", "2026-06-01T00:00:00Z");
    session["workspace_id"] = Value::String(ws.clone());
    session["project_id"] = Value::Null;
    session["cwd"] = json!("/ws/chats/s-1");
    st.chats.push((ws, req));
    st.sessions.push(session.clone());
    axum::Json(session).into_response()
}

#[derive(serde::Deserialize)]
struct Since {
    since: Option<String>,
    before: Option<String>,
}

async fn entries(
    State(sh): St,
    h: HeaderMap,
    Path(s): Path<String>,
    Query(q): Query<Since>,
) -> Response {
    auth!(sh, h);
    if q.before.is_some() && sh.hang_older.load(Ordering::SeqCst) {
        tokio::time::sleep(std::time::Duration::from_secs(3600)).await;
    }
    if sh.fail_entries.load(Ordering::SeqCst) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            r#"{"code":"internal","message":"boom"}"#,
        )
            .into_response();
    }
    let mut st = sh.state.lock().unwrap();
    let session: SessionId = s.parse().unwrap();
    let entries = st.entries.get(&session).cloned().unwrap_or_default();
    let mut body = json!({"entries": entries, "cursor": "c"});
    st.entries_requests += 1;
    // A server that pages (WI-136): `before` is the index of an entry in this fake.
    if let (Some(size), None) = (st.entries_page_size, &q.since) {
        let end = q
            .before
            .as_deref()
            .map_or(entries.len(), |b| b.parse::<usize>().unwrap());
        let start = end.saturating_sub(size);
        body["entries"] = json!(entries[start..end]);
        body["paged"] = json!(true);
        body["next_before"] = if start > 0 {
            json!(start.to_string())
        } else {
            Value::Null
        };
    }
    if let Some(epoch) = st.epochs.get(&session) {
        let newest = st
            .events
            .get(&session)
            .and_then(|l| l.last())
            .map_or(0, |(s, _)| *s);
        body["epoch"] = json!(epoch);
        body["last_seq"] = json!(newest);
    }
    if let Some(queue) = st.queues.get(&session) {
        body["queue"] = queue.clone();
    }
    axum::Json(body).into_response()
}

async fn prompt(
    State(sh): St,
    h: HeaderMap,
    Path(s): Path<String>,
    axum::Json(req): axum::Json<PromptRequest>,
) -> Response {
    auth!(sh, h);
    sh.state.lock().unwrap().prompts.push((s, req));
    axum::Json(json!({})).into_response()
}

async fn ui_response(
    State(sh): St,
    h: HeaderMap,
    Path(s): Path<String>,
    axum::Json(req): axum::Json<UiResponseRequest>,
) -> Response {
    auth!(sh, h);
    sh.state.lock().unwrap().ui_responses.push((s, req));
    axum::Json(json!({})).into_response()
}

async fn abort(State(sh): St, h: HeaderMap, Path(s): Path<String>) -> Response {
    auth!(sh, h);
    sh.state.lock().unwrap().aborts.push(s);
    axum::Json(json!({})).into_response()
}

async fn set_model(
    State(sh): St,
    h: HeaderMap,
    Path(s): Path<String>,
    axum::Json(req): axum::Json<SetModelRequest>,
) -> Response {
    auth!(sh, h);
    let mut st = sh.state.lock().unwrap();
    let Some(session) = st.sessions.iter_mut().find(|x| x["id"] == s.as_str()) else {
        return (
            StatusCode::NOT_FOUND,
            r#"{"code":"not_found","message":"no"}"#,
        )
            .into_response();
    };
    session["model"] = Value::String(req.model_id.clone());
    let out = session.clone();
    st.models.push((s, req));
    axum::Json(out).into_response()
}

async fn update_session(
    State(sh): St,
    h: HeaderMap,
    Path(s): Path<String>,
    axum::Json(req): axum::Json<UpdateSessionRequest>,
) -> Response {
    auth!(sh, h);
    let mut st = sh.state.lock().unwrap();
    let Some(session) = st.sessions.iter_mut().find(|x| x["id"] == s.as_str()) else {
        return (
            StatusCode::NOT_FOUND,
            r#"{"code":"not_found","message":"no"}"#,
        )
            .into_response();
    };
    if let Some(title) = &req.title {
        session["title"] = Value::String(title.clone());
    }
    match req.archived {
        Some(true) => session["archived_at"] = json!("2026-07-01T00:00:00Z"),
        Some(false) => session["archived_at"] = Value::Null,
        None => {}
    }
    let mut out = session.clone();
    // A restore of a worktree session says where the branch came from.
    if req.archived == Some(false)
        && let Some(from) = st.restored_from.clone()
    {
        out["restored_from"] = json!(from);
    }
    st.updates.push((s, req));
    axum::Json(out).into_response()
}

#[derive(serde::Deserialize)]
struct LoginQ {
    client: String,
    redirect: String,
    state: String,
}

async fn login(Query(q): Query<LoginQ>) -> Response {
    if q.client != "desktop" {
        return StatusCode::BAD_REQUEST.into_response();
    }
    Response::builder()
        .status(StatusCode::FOUND)
        .header(
            header::LOCATION,
            format!("{}?code=one-time&state={}", q.redirect, q.state),
        )
        .body(Body::empty())
        .unwrap()
}

async fn token(axum::Json(req): axum::Json<Value>) -> Response {
    if req["code"] != "one-time" {
        return (
            StatusCode::BAD_REQUEST,
            r#"{"code":"invalid_code","message":"bad"}"#,
        )
            .into_response();
    }
    axum::Json(json!({"token": "desktop-token", "expires_at": null,
        "user": {"id": id(900), "email": null, "display_name": null, "is_admin": false,
                 "created_at": "2026-01-01T00:00:00Z", "last_seen_at": null}}))
    .into_response()
}

async fn ws_handler(State(sh): St, h: HeaderMap, ws: WebSocketUpgrade) -> Response {
    auth!(sh, h);
    if sh.blocked.load(Ordering::SeqCst) {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    ws.on_upgrade(move |socket| serve_ws(sh, socket))
}

struct ConnGuard(Arc<Shared>);

impl Drop for ConnGuard {
    fn drop(&mut self) {
        self.0.conns.fetch_sub(1, Ordering::SeqCst);
    }
}

async fn serve_ws(sh: Arc<Shared>, mut socket: WebSocket) {
    sh.conns.fetch_add(1, Ordering::SeqCst);
    sh.total_conns.fetch_add(1, Ordering::SeqCst);
    let _guard = ConnGuard(sh.clone());
    let mut rx = sh.tx.subscribe();
    let mut topics: HashSet<String> = HashSet::new();
    loop {
        let mut out: Vec<ServerMsg> = Vec::new();
        tokio::select! {
            incoming = socket.recv() => {
                let Some(Ok(msg)) = incoming else { return };
                let Message::Text(text) = msg else { continue };
                let Ok(msg) = serde_json::from_str::<ClientMsg>(text.as_str()) else { continue };
                sh.state.lock().unwrap().client_msgs.push(msg.clone());
                match msg {
                    ClientMsg::Subscribe { topics: t } => {
                        topics.extend(t.iter().map(|t| t.to_string()));
                        let st = sh.state.lock().unwrap();
                        for topic in &t {
                            if let perry_protocol::Topic::Session(session_id) = topic {
                                for request in st.pending_ui.get(session_id).cloned().unwrap_or_default() {
                                    out.push(ServerMsg::UiRequest { session_id: *session_id, request });
                                }
                            }
                        }
                    }
                    ClientMsg::Unsubscribe { topics: t } => {
                        for t in t { topics.remove(&t.to_string()); }
                    }
                    ClientMsg::Ping => out.push(ServerMsg::Pong),
                    ClientMsg::TerminalInput { .. }
                    | ClientMsg::TerminalResize { .. }
                    | ClientMsg::TerminalHidden { .. } => {}
                    ClientMsg::Resync { session_id, last_seq, epoch } => {
                        let st = sh.state.lock().unwrap();
                        let unknown = st.resync_unknown;
                        let log = st.events.get(&session_id).cloned().unwrap_or_default();
                        let newest = log.last().map(|(s, _)| *s).unwrap_or(0);
                        let oldest = log.first().map(|(s, _)| *s).unwrap_or(1);
                        let current = st.epochs.get(&session_id).cloned();
                        // A foreign epoch is a gap. So is an epoch that the client lacks.
                        let foreign = current.is_some() && epoch != current;
                        if unknown {
                            out.push(ServerMsg::ResyncResult { session_id, status: ResyncStatus::Gap, last_seq: 0, epoch: None });
                        } else if !foreign && oldest <= last_seq + 1 {
                            for (seq, event) in log.into_iter().filter(|(s, _)| *s > last_seq) {
                                out.push(ServerMsg::SessionEvent { session_id, epoch: current.clone(), seq, event });
                            }
                            out.push(ServerMsg::ResyncResult { session_id, status: ResyncStatus::Replayed, last_seq: newest, epoch: current });
                        } else {
                            out.push(ServerMsg::ResyncResult { session_id, status: ResyncStatus::Gap, last_seq: newest, epoch: current });
                        }
                    }
                }
            }
            push = rx.recv() => match push {
                Ok(Push::Kick) | Err(broadcast::error::RecvError::Closed) => return,
                Err(_) => continue,
                Ok(Push::Msg(msg)) => match *msg {
                    ServerMsg::SessionEvent { session_id, .. }
                        if !topics.contains(&format!("session:{session_id}")) => {}
                    other => out.push(other),
                },
            },
        }
        for msg in out {
            let text = serde_json::to_string(&msg).unwrap();
            if socket.send(Message::Text(text.into())).await.is_err() {
                return;
            }
        }
    }
}

// ---- helpers for the tests ----

pub fn fast_options() -> Options {
    Options {
        backoff: Backoff {
            base: Duration::from_millis(20),
            max: Duration::from_millis(100),
        },
        ping_interval: Duration::from_secs(5),
        http: None,
        cookie_origin: None,
    }
}

pub fn new_store() -> (ClientStore, Arc<MemoryCache>, Arc<MemoryCredentials>) {
    let cache = Arc::new(MemoryCache::new());
    let creds = Arc::new(MemoryCredentials::new());
    let store = ClientStore::new(cache.clone(), creds.clone(), fast_options()).unwrap();
    (store, cache, creds)
}

/// Poll until `cond` is true. Panics after 5 seconds.
pub async fn wait_until(what: &str, mut cond: impl FnMut() -> bool) {
    for _ in 0..500 {
        if cond() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("timeout while waiting for: {what}");
}

pub async fn wait_connected(store: &ClientStore, server: ServerId) {
    wait_until("connected", || {
        store.connection_status(server) == Some(perry_client_core::ConnectionStatus::Connected)
    })
    .await;
}

/// A fake server with one workspace (1), one project (2) and the given sessions.
pub async fn fake_with_sessions(sessions: Vec<Value>) -> Fake {
    let fake = Fake::start().await;
    fake.add_workspace(workspace_json(1, "home"));
    fake.add_project(project_json(2, 1, "app"));
    for s in sessions {
        fake.add_session(s);
    }
    fake
}

pub fn session_of(v: &Value) -> Session {
    serde_json::from_value(v.clone()).unwrap()
}
