//! The executors ("runners") of the fixture (design-v6 section 6.3, WI-091).
//!
//! Two executors exist at the start: `mac-mini` (macOS, online, with one user label) and
//! `linux-box` (Linux, offline). The instance admin calls need `set_admin(true)`. A revoked
//! executor stays in the admin list with `revoked_at`. A member sees only the executors that
//! the workspace can use, without the admin fields.
//!
//! An enrollment makes a token. A test (or the manual run, with `set_auto_connect`) then
//! connects the runner with [`FixtureServer::connect_enrolled`]. The connect adds the executor
//! online and sends `executor_status`. A rename or a label change sends no event, like the real
//! server.

use super::{FixtureServer, Shared, St, authorized, id};
use axum::Router;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post};
use perry_protocol::client_ws::ServerMsg;
use perry_protocol::executor::ExecutorStatus;
use serde_json::{Value, json};
use std::sync::Arc;

const REPORTED: [&str; 4] = ["os", "arch", "docker", "hostname"];

#[derive(Default)]
pub(crate) struct Executors {
    /// The admin view of each executor (with `user_labels`, `workspaces`, `last_address`).
    items: Vec<Value>,
    /// `(token, name)` of the enrollments that no runner used yet.
    enrollments: Vec<(String, String)>,
    made: u64,
    /// The enrollment connects a runner after a short time (the manual run of the fixture).
    pub auto_connect: bool,
}

impl Executors {
    pub(crate) fn seeded() -> Self {
        Self {
            items: vec![
                executor_json(
                    1,
                    "mac-mini",
                    ("macos", "aarch64", "mac-mini.local"),
                    "online",
                    json!({"team": "ci"}),
                ),
                executor_json(
                    2,
                    "linux-box",
                    ("linux", "x86_64", "linux-box"),
                    "offline",
                    json!({}),
                ),
            ],
            enrollments: Vec::new(),
            made: 2,
            auto_connect: false,
        }
    }

    /// The online executor with this ID (for a terminal).
    pub(crate) fn find(&self, executor: &str) -> Option<&Value> {
        self.items.iter().find(|e| e["id"] == executor)
    }

    /// Can this workspace use the executor?
    pub(crate) fn allows(executor: &Value, workspace: &str) -> bool {
        executor["revoked_at"].is_null()
            && match executor["workspaces"].as_array() {
                None => true,
                Some(list) => list.iter().any(|w| w == workspace),
            }
    }
}

fn executor_json(
    n: u64,
    name: &str,
    (os, arch, host): (&str, &str, &str),
    status: &str,
    user_labels: Value,
) -> Value {
    let mut labels = json!({"os": os, "arch": arch, "docker": "false", "hostname": host});
    for (k, v) in user_labels.as_object().into_iter().flatten() {
        labels[k] = v.clone();
    }
    json!({"id": id(7000 + n), "name": name, "labels": labels, "user_labels": user_labels,
           "workspaces": null, "status": status,
           "capabilities": {"os": os, "arch": arch, "hostname": host, "docker": false, "mise": false},
           "created_at": "2026-03-01T00:00:00Z",
           "last_seen_at": "2026-03-05T10:00:00Z",
           "last_address": "192.168.1.20:51234", "version": "0.1.0", "revoked_at": null})
}

/// The view of a member: no admin fields.
fn member_view(e: &Value) -> Value {
    let mut v = e.clone();
    for key in ["last_address", "user_labels", "workspaces", "revoked_at"] {
        v.as_object_mut().unwrap().remove(key);
    }
    v
}

pub(crate) fn routes() -> Router<Arc<Shared>> {
    Router::new()
        .route("/api/v1/executors", get(list))
        .route("/api/v1/executors/enrollments", post(enroll))
        .route("/api/v1/executors/{e}", patch(update).delete(revoke))
        .route("/api/v1/executors/{e}/delete", post(purge))
        .route("/api/v1/workspaces/{ws}/executors", get(workspace_list))
}

fn error(status: StatusCode, code: &str, message: &str) -> Response {
    (
        status,
        axum::Json(json!({"code": code, "message": message})),
    )
        .into_response()
}

fn admin_only(sh: &Shared, h: &HeaderMap) -> Option<Response> {
    if !authorized(h) {
        return Some(error(
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "sign in first",
        ));
    }
    if !sh.state.lock().unwrap().settings.is_admin {
        return Some(error(
            StatusCode::FORBIDDEN,
            "forbidden",
            "only instance admins can manage executors",
        ));
    }
    None
}

async fn list(State(sh): St, h: HeaderMap) -> Response {
    if let Some(r) = admin_only(&sh, &h) {
        return r;
    }
    let st = sh.state.lock().unwrap();
    axum::Json(json!({"items": st.executors.items})).into_response()
}

async fn workspace_list(State(sh): St, h: HeaderMap, Path(ws): Path<String>) -> Response {
    if !authorized(&h) {
        return error(StatusCode::UNAUTHORIZED, "unauthorized", "sign in first");
    }
    let st = sh.state.lock().unwrap();
    let items: Vec<Value> = st
        .executors
        .items
        .iter()
        .filter(|e| Executors::allows(e, &ws))
        .map(member_view)
        .collect();
    axum::Json(json!({ "items": items })).into_response()
}

async fn enroll(State(sh): St, h: HeaderMap, axum::Json(req): axum::Json<Value>) -> Response {
    if let Some(r) = admin_only(&sh, &h) {
        return r;
    }
    let Some(name) = req["name"]
        .as_str()
        .map(str::trim)
        .filter(|n| !n.is_empty())
    else {
        return error(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "the name is required",
        );
    };
    let mut st = sh.state.lock().unwrap();
    let ex = &mut st.executors;
    if ex.items.iter().any(|e| e["name"] == name) || ex.enrollments.iter().any(|(_, n)| n == name) {
        return error(
            StatusCode::CONFLICT,
            "name_taken",
            "an executor has this name",
        );
    }
    ex.made += 1;
    let token = format!("pe_fixture_{:04}", ex.made);
    ex.enrollments.push((token.clone(), name.to_owned()));
    let auto = ex.auto_connect;
    drop(st);
    if auto {
        let (sh, name) = (sh.clone(), name.to_owned());
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_secs(4)).await;
            connect(&sh, &name);
        });
    }
    let cmd = |os: &str| {
        format!("perry-executor enroll http://127.0.0.1 --token {token} --name {name}  # {os}")
    };
    axum::Json(json!({
        "token": token, "expires_at": "2099-01-01T01:00:00Z",
        "commands": {"macos": cmd("macos"), "linux": cmd("linux"), "windows": cmd("windows")}
    }))
    .into_response()
}

/// Make the runner of an enrollment connect: it is added online, and the status goes out.
fn connect(sh: &Shared, name: &str) -> bool {
    let mut st = sh.state.lock().unwrap();
    let ex = &mut st.executors;
    let Some(i) = ex.enrollments.iter().position(|(_, n)| n == name) else {
        return false;
    };
    ex.enrollments.remove(i);
    ex.made += 1;
    let n = ex.made;
    let mut e = executor_json(
        n,
        name,
        ("linux", "x86_64", "new-executor"),
        "online",
        json!({}),
    );
    e["last_seen_at"] = json!("2026-03-05T12:00:00Z");
    let id = e["id"].as_str().unwrap().parse().unwrap();
    ex.items.push(e);
    drop(st);
    let _ = sh.tx.send(ServerMsg::ExecutorStatus {
        id,
        status: ExecutorStatus::Online,
        last_seen_at: Some("2026-03-05T12:00:00Z".to_owned()),
    });
    true
}

async fn update(
    State(sh): St,
    h: HeaderMap,
    Path(e): Path<String>,
    axum::Json(req): axum::Json<Value>,
) -> Response {
    if let Some(r) = admin_only(&sh, &h) {
        return r;
    }
    let mut st = sh.state.lock().unwrap();
    let items = &mut st.executors.items;
    let Some(i) = items.iter().position(|x| x["id"] == e) else {
        return error(StatusCode::NOT_FOUND, "not_found", "no such executor");
    };
    if let Some(name) = req.get("name").and_then(Value::as_str) {
        if name.trim().is_empty() {
            return error(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "the name is empty",
            );
        }
        if items.iter().any(|x| x["name"] == name && x["id"] != e) {
            return error(
                StatusCode::CONFLICT,
                "name_taken",
                "an executor has this name",
            );
        }
    }
    if let Some(labels) = req.get("labels").and_then(Value::as_object)
        && let Some(key) = labels.keys().find(|k| REPORTED.contains(&k.as_str()))
    {
        return error(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            &format!("the key {key} is reported by the executor"),
        );
    }
    let item = &mut items[i];
    if let Some(name) = req.get("name").and_then(Value::as_str) {
        item["name"] = json!(name);
    }
    if let Some(labels) = req.get("labels").and_then(Value::as_object) {
        let caps = item["capabilities"].clone();
        let mut all = json!({"os": caps["os"], "arch": caps["arch"],
                             "docker": caps["docker"].to_string(), "hostname": caps["hostname"]});
        for (k, v) in labels {
            all[k] = v.clone();
        }
        item["labels"] = all;
        item["user_labels"] = Value::Object(labels.clone());
    }
    if let Some(ws) = req.get("workspaces") {
        item["workspaces"] = ws.clone();
    }
    axum::Json(item.clone()).into_response()
}

async fn revoke(State(sh): St, h: HeaderMap, Path(e): Path<String>) -> Response {
    if let Some(r) = admin_only(&sh, &h) {
        return r;
    }
    let mut st = sh.state.lock().unwrap();
    let Some(item) = st.executors.items.iter_mut().find(|x| x["id"] == e) else {
        return error(StatusCode::NOT_FOUND, "not_found", "no such executor");
    };
    item["revoked_at"] = json!("2026-03-05T12:30:00Z");
    item["status"] = json!("offline");
    axum::Json(json!({})).into_response()
}

/// `POST /executors/{e}/delete`: 204 for a revoked runner, 409 for a live one.
async fn purge(State(sh): St, h: HeaderMap, Path(e): Path<String>) -> Response {
    if let Some(r) = admin_only(&sh, &h) {
        return r;
    }
    let mut st = sh.state.lock().unwrap();
    let Some(at) = st.executors.items.iter().position(|x| x["id"] == e) else {
        return error(StatusCode::NOT_FOUND, "not_found", "no such executor");
    };
    if st.executors.items[at]["revoked_at"].is_null() {
        return error(
            StatusCode::CONFLICT,
            "conflict",
            "revoke the executor first",
        );
    }
    st.executors.items.remove(at);
    StatusCode::NO_CONTENT.into_response()
}

impl FixtureServer {
    /// The runner of a pending enrollment connects. It is `online` in the list and the
    /// `executor_status` event goes out. Returns `false` when no enrollment has this name.
    pub fn connect_enrolled(&self, name: &str) -> bool {
        connect(&self.shared, name)
    }

    /// Make a runner connect after a few seconds when an admin enrolls it (the manual run).
    pub fn set_auto_connect(&self, on: bool) {
        self.shared.state.lock().unwrap().executors.auto_connect = on;
    }

    /// Set the status of a runner by name and send `executor_status`.
    pub fn set_executor_status(&self, name: &str, online: bool) {
        let mut st = self.shared.state.lock().unwrap();
        let Some(e) = st.executors.items.iter_mut().find(|x| x["name"] == name) else {
            return;
        };
        e["status"] = json!(if online { "online" } else { "offline" });
        let id = e["id"].as_str().unwrap().parse().unwrap();
        drop(st);
        let _ = self.shared.tx.send(ServerMsg::ExecutorStatus {
            id,
            status: if online {
                ExecutorStatus::Online
            } else {
                ExecutorStatus::Offline
            },
            last_seen_at: Some("2026-03-05T12:10:00Z".to_owned()),
        });
    }

    /// The ID of a runner by name.
    pub fn executor_id(&self, name: &str) -> Option<String> {
        let st = self.shared.state.lock().unwrap();
        st.executors
            .items
            .iter()
            .find(|x| x["name"] == name)
            .and_then(|x| x["id"].as_str().map(str::to_owned))
    }

    /// The admin view of all runners, as the server holds them.
    pub fn executors(&self) -> Vec<Value> {
        self.shared.state.lock().unwrap().executors.items.clone()
    }
}

/// The fake `run_on` tool calls of one turn (a prompt with the word `run_on`). The first runs
/// `cargo test` on `mac-mini` and ends with exit code 0. The second runs on the selector
/// `os=linux` and ends with exit code 2. The result text has the header lines that
/// `model::runners::parse_run_on_result` reads: `Target`, `Exit code`, `Duration` and `Output:`.
pub(crate) async fn run_tool_calls(sh: &Arc<Shared>, session: &str) {
    use super::{clock, emit, pause};
    let calls = [
        (
            "call-run-on-1",
            json!({"target": "mac-mini", "command": "cargo test", "timeout_s": 600}),
            "mac-mini",
            0,
            "12.3s",
            "running 2 tests\ntest a ... ok\ntest b ... ok\n\ntest result: ok. 2 passed\n",
        ),
        (
            "call-run-on-2",
            json!({"target": "os=linux", "command": "make check", "sync_back": true}),
            "linux-box",
            2,
            "3.1s",
            "make: *** [check] Error 2\n",
        ),
    ];
    for (call, args, target, code, duration, output) in calls {
        emit(
            sh,
            session,
            json!({"type": "message_end", "message": {"role": "assistant",
            "content": [{"type": "toolCall", "id": call, "name": "run_on", "arguments": args}],
            "model": "fixture-model", "stopReason": "toolUse", "timestamp": clock()}}),
        );
        emit(
            sh,
            session,
            json!({"type": "tool_execution_start", "toolCallId": call,
            "toolName": "run_on", "args": args}),
        );
        pause(150).await;
        let text =
            format!("Target: {target}\nExit code: {code}\nDuration: {duration}\nOutput:\n{output}");
        let result = json!({"content": [{"type": "text", "text": text}]});
        emit(
            sh,
            session,
            json!({"type": "tool_execution_end", "toolCallId": call, "toolName": "run_on",
            "result": result, "isError": code != 0}),
        );
        emit(
            sh,
            session,
            json!({"type": "message_end", "message": {"role": "toolResult",
            "toolCallId": call, "toolName": "run_on", "content": result["content"],
            "isError": code != 0, "timestamp": clock()}}),
        );
    }
}
