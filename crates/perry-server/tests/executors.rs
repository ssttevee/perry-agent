//! Executors: enrollment, the connection, the relay and the terminals, with a fake executor
//! (an in-process WebSocket client) and the fake home runner (WI-088).

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::Request;
use axum::http::{Method, StatusCode};
use axum::middleware::{Next, from_fn};
use axum::response::Response;
use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use ed25519_dalek::{Signer, SigningKey};
use futures_util::{SinkExt, StreamExt};
use http_body_util::BodyExt;
use perry_protocol::client_ws::{ClientMsg, ServerMsg};
use perry_protocol::executor::{
    EXECUTOR_PROTOCOL_MIN, EXECUTOR_PROTOCOL_VERSION, ExecutorCapabilities, ExecutorStatus,
    ExecutorToServer, ServerToExecutor, signing_payload,
};
use perry_protocol::runner::{RunnerRequest, RunnerResponse, ServerToRunner};
use perry_protocol::terminal::{decode, encode};
use perry_protocol::{ExecutorId, TerminalExitReason, WorkspaceId};
use perry_server::api::fake::{Call, FakeRunner};
use perry_server::api::runner::{RunnerError, RunnerRequestHandler};
use perry_server::api::{ApiConfig, AppState, executor_router, router};
use perry_server::db::{Db, OidcLogin, SecretsKey};
use perry_server::identity::{AuthMethod, AuthenticatedUser};
use serde_json::{Value, json};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};
use tower::ServiceExt;

const SNAPSHOT: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

async fn test_auth(mut req: Request, next: Next) -> Response {
    let user = req
        .headers()
        .get("x-test-user")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let admin = req.headers().contains_key("x-test-admin");
    if let Some(user_id) = user {
        req.extensions_mut().insert(AuthenticatedUser {
            user_id,
            is_admin: admin,
            method: AuthMethod::Dev,
        });
    }
    next.run(req).await
}

#[derive(Clone)]
struct U {
    id: String,
    admin: bool,
}

struct H {
    db: Db,
    runner: Arc<FakeRunner>,
    state: AppState,
    app: Router,
    addr: SocketAddr,
    handler: Arc<dyn RunnerRequestHandler>,
}

async fn harness() -> H {
    let db = Db::open_memory(SecretsKey::from_slice(&[7u8; 32]).unwrap())
        .await
        .unwrap();
    db.migrate().await.unwrap();
    let runner = Arc::new(FakeRunner::new());
    let config = ApiConfig {
        public_url: "https://perry.example".to_owned(),
        ..ApiConfig::default()
    };
    let state = AppState::new(db.clone(), runner.clone(), &config);
    let handler = state.request_handler();
    let app = router(state.clone())
        .merge(executor_router(state.clone()))
        .layer(from_fn(test_auth));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let serve = app.clone();
    tokio::spawn(async move { axum::serve(listener, serve).await.unwrap() });
    H {
        db,
        runner,
        state,
        app,
        addr,
        handler,
    }
}

/// The wait limit for the steps of the real executor.
const REAL_EXECUTOR_LIMIT: Duration = Duration::from_secs(30);

async fn eventually(what: &str, ok: impl FnMut() -> bool) {
    eventually_within(what, Duration::from_secs(3), ok).await;
}

/// Like [`eventually`], with a longer limit. The tests with the real executor run git and a
/// shell, which can take more than 3 s on a machine under high load.
async fn eventually_within(what: &str, limit: Duration, mut ok: impl FnMut() -> bool) {
    let end = tokio::time::Instant::now() + limit;
    while tokio::time::Instant::now() < end {
        if ok() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    if ok() {
        return;
    }
    panic!("timeout: {what}");
}

impl H {
    async fn user(&self, name: &str, admin: bool) -> U {
        let row = self
            .db
            .upsert_user_from_oidc(OidcLogin {
                issuer: "test".to_owned(),
                sub: name.to_owned(),
                email: Some(format!("{name}@example.test")),
                display_name: Some(name.to_owned()),
                is_admin: admin,
            })
            .await
            .unwrap();
        U { id: row.id, admin }
    }

    async fn call(
        &self,
        who: Option<&U>,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let mut req = Request::builder()
            .method(method)
            .uri(format!("/api/v1{path}"));
        if let Some(who) = who {
            req = req.header("x-test-user", &who.id);
            if who.admin {
                req = req.header("x-test-admin", "1");
            }
        }
        let body = match body {
            Some(v) => {
                req = req.header("content-type", "application/json");
                Body::from(v.to_string())
            }
            None => Body::empty(),
        };
        let resp = self
            .app
            .clone()
            .oneshot(req.body(body).unwrap())
            .await
            .unwrap();
        let status = resp.status();
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    async fn get(&self, who: &U, path: &str) -> (StatusCode, Value) {
        self.call(Some(who), Method::GET, path, None).await
    }
    async fn post(&self, who: &U, path: &str, body: Value) -> (StatusCode, Value) {
        self.call(Some(who), Method::POST, path, Some(body)).await
    }
    async fn patch(&self, who: &U, path: &str, body: Value) -> (StatusCode, Value) {
        self.call(Some(who), Method::PATCH, path, Some(body)).await
    }
    async fn delete(&self, who: &U, path: &str) -> (StatusCode, Value) {
        self.call(Some(who), Method::DELETE, path, None).await
    }

    /// Enroll an executor through the REST API. Returns its id and its key.
    async fn enroll(&self, admin: &U, name: &str, seed: u8) -> (String, SigningKey) {
        let (st, v) = self
            .post(admin, "/executors/enrollments", json!({"name": name}))
            .await;
        assert_eq!(st, StatusCode::OK, "{v}");
        let token = v["token"].as_str().unwrap().to_owned();
        let key = SigningKey::from_bytes(&[seed; 32]);
        let (st, v) = self
            .call(
                None,
                Method::POST,
                "/executors/enroll",
                Some(json!({
                    "token": token,
                    "public_key": B64.encode(key.verifying_key().to_bytes()),
                    "capabilities": caps("linux", "x86_64", name),
                })),
            )
            .await;
        assert_eq!(st, StatusCode::OK, "{v}");
        assert_eq!(v["name"], name);
        (v["executor_id"].as_str().unwrap().to_owned(), key)
    }

    async fn client_ws(&self, who: &U) -> Ws {
        let mut req = format!("ws://{}/api/v1/ws", self.addr)
            .into_client_request()
            .unwrap();
        req.headers_mut()
            .insert("x-test-user", who.id.parse().unwrap());
        let (stream, _) = tokio_tungstenite::connect_async(req).await.unwrap();
        Ws(stream)
    }

    /// The pool does this for each `exec_start` request.
    async fn run_start(&self, ws: WorkspaceId, body: RunnerRequest) -> RunnerResponse {
        let RunnerRequest::ExecStart { exec_id, .. } = &body else {
            panic!("not an exec_start");
        };
        let exec_id = exec_id.clone();
        self.handler.request_begin(ws, &body);
        let response = self.handler.handle(ws, body).await;
        self.handler.exec_responded(ws, &exec_id);
        response
    }

    async fn runner_messages(&self, n: usize) -> Vec<ServerToRunner> {
        eventually("runner messages", || self.runner.exec_messages().len() >= n).await;
        self.runner
            .exec_messages()
            .into_iter()
            .map(|(_, m)| m)
            .collect()
    }
}

fn caps(os: &str, arch: &str, host: &str) -> Value {
    json!({"os": os, "arch": arch, "hostname": host, "docker": false, "mise": false})
}

fn capabilities(os: &str, arch: &str, host: &str) -> ExecutorCapabilities {
    serde_json::from_value(caps(os, arch, host)).unwrap()
}

struct Ws(WebSocketStream<MaybeTlsStream<TcpStream>>);

impl Ws {
    async fn next(&mut self) -> ServerMsg {
        loop {
            let frame = tokio::time::timeout(Duration::from_secs(3), self.0.next())
                .await
                .expect("timeout waiting for a websocket message")
                .expect("websocket closed")
                .expect("websocket error");
            if let Message::Text(text) = frame {
                return serde_json::from_str(&text).unwrap();
            }
        }
    }

    async fn quiet(&mut self) -> bool {
        tokio::time::timeout(Duration::from_millis(250), self.0.next())
            .await
            .is_err()
    }

    async fn send(&mut self, msg: ClientMsg) {
        self.0
            .send(Message::Text(serde_json::to_string(&msg).unwrap().into()))
            .await
            .unwrap();
    }

    async fn ping(&mut self) {
        self.send(ClientMsg::Ping).await;
        assert!(matches!(self.next().await, ServerMsg::Pong));
    }
}

/// A fake executor: it signs the challenge, and it reads and writes the protocol messages.
struct FakeExecutor {
    ws: WebSocketStream<MaybeTlsStream<TcpStream>>,
    id: String,
}

impl FakeExecutor {
    /// Open the socket and read the challenge. Returns the nonce.
    async fn open(h: &H) -> (WebSocketStream<MaybeTlsStream<TcpStream>>, Vec<u8>) {
        let req = format!("ws://{}/executor/connect", h.addr)
            .into_client_request()
            .unwrap();
        let (mut ws, _) = tokio_tungstenite::connect_async(req).await.unwrap();
        let text = loop {
            if let Message::Text(t) = ws.next().await.unwrap().unwrap() {
                break t;
            }
        };
        let ServerToExecutor::Challenge { nonce } = serde_json::from_str(&text).unwrap() else {
            panic!("the first message is not a challenge");
        };
        (ws, B64.decode(nonce).unwrap())
    }

    /// The handshake with a signature of `key`. `Err` has the close reason, or `closed`.
    async fn handshake(
        h: &H,
        id: &str,
        key: &SigningKey,
        protocol: u32,
        host: &str,
    ) -> Result<Self, String> {
        let (mut ws, nonce) = Self::open(h).await;
        let payload = signing_payload(&nonce, &id.parse().unwrap());
        let hello = ExecutorToServer::Hello {
            executor_id: id.parse().unwrap(),
            signature: B64.encode(key.sign(&payload).to_bytes()),
            protocol,
            version: "0.1.0-test".to_owned(),
            capabilities: capabilities("linux", "x86_64", host),
        };
        ws.send(Message::Text(serde_json::to_string(&hello).unwrap().into()))
            .await
            .unwrap();
        loop {
            match tokio::time::timeout(Duration::from_secs(3), ws.next())
                .await
                .expect("timeout in the handshake")
            {
                Some(Ok(Message::Text(t))) => {
                    let msg: ServerToExecutor = serde_json::from_str(&t).unwrap();
                    assert!(
                        matches!(
                            msg,
                            ServerToExecutor::HelloAck { protocol: Some(p), .. }
                                if p == EXECUTOR_PROTOCOL_VERSION
                        ),
                        "{msg:?}"
                    );
                    return Ok(Self {
                        ws,
                        id: id.to_owned(),
                    });
                }
                Some(Ok(Message::Close(frame))) => {
                    return Err(frame.map(|f| f.reason.to_string()).unwrap_or_default());
                }
                Some(Ok(_)) => {}
                Some(Err(_)) | None => return Err("closed".to_owned()),
            }
        }
    }

    async fn connect(h: &H, id: &str, key: &SigningKey) -> Self {
        Self::handshake(h, id, key, EXECUTOR_PROTOCOL_VERSION, "host")
            .await
            .expect("the handshake works")
    }

    async fn recv(&mut self) -> ServerToExecutor {
        loop {
            let frame = tokio::time::timeout(Duration::from_secs(3), self.ws.next())
                .await
                .expect("timeout waiting for the server")
                .expect("the server closed the socket")
                .expect("websocket error");
            if let Message::Text(t) = frame {
                return serde_json::from_str(&t).unwrap();
            }
        }
    }

    /// Wait until the server closes the socket.
    async fn closed(&mut self) {
        loop {
            match tokio::time::timeout(Duration::from_secs(3), self.ws.next())
                .await
                .expect("the server did not close the socket")
            {
                None | Some(Err(_)) | Some(Ok(Message::Close(_))) => return,
                Some(Ok(_)) => {}
            }
        }
    }

    async fn send(&mut self, msg: ExecutorToServer) {
        self.ws
            .send(Message::Text(serde_json::to_string(&msg).unwrap().into()))
            .await
            .unwrap();
    }

    async fn quiet(&mut self) -> bool {
        tokio::time::timeout(Duration::from_millis(250), self.ws.next())
            .await
            .is_err()
    }

    fn eid(&self) -> ExecutorId {
        self.id.parse().unwrap()
    }
}

/// A workspace with an owner, a member and a session.
struct World {
    h: H,
    admin: U,
    owner: U,
    member: U,
    stranger: U,
    ws: String,
    session: String,
}

impl World {
    fn wid(&self) -> WorkspaceId {
        self.ws.parse().unwrap()
    }

    fn start(
        &self,
        exec_id: &str,
        target: &str,
        chunks: u32,
        command: Option<&str>,
    ) -> RunnerRequest {
        RunnerRequest::ExecStart {
            session_id: self.session.parse().unwrap(),
            exec_id: exec_id.to_owned(),
            target: target.to_owned(),
            snapshot: SNAPSHOT.to_owned(),
            base: None,
            bundle_chunks: chunks,
            forced_files: vec![],
            command: command.map(str::to_owned),
            timeout_s: 60,
            sync_back: false,
        }
    }
}

async fn world() -> World {
    let h = harness().await;
    let admin = h.user("admin", true).await;
    let owner = h.user("owner", false).await;
    let member = h.user("member", false).await;
    let stranger = h.user("stranger", false).await;
    let (st, v) = h
        .post(
            &owner,
            "/workspaces",
            json!({"slug": "team", "name": "team"}),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    let ws = v["id"].as_str().unwrap().to_owned();
    let (st, v) = h
        .post(
            &owner,
            &format!("/workspaces/{ws}/members"),
            json!({"user_id": member.id, "role": "viewer"}),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    let (st, v) = h
        .post(
            &owner,
            &format!("/workspaces/{ws}/projects"),
            json!({"slug": "app", "name": "app"}),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    let project = v["id"].as_str().unwrap().to_owned();
    let (st, v) = h
        .post(
            &owner,
            &format!("/projects/{project}/sessions"),
            json!({"mode": "worktree"}),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    let session = v["id"].as_str().unwrap().to_owned();
    World {
        h,
        admin,
        owner,
        member,
        stranger,
        ws,
        session,
    }
}

// ---- enrollment and the registry ----

#[tokio::test]
async fn enrollment_and_the_registry_rights() {
    let w = world().await;
    let h = &w.h;
    // Only an instance admin makes a token.
    let (st, _) = h
        .post(&w.owner, "/executors/enrollments", json!({"name": "mac"}))
        .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, v) = h
        .post(&w.admin, "/executors/enrollments", json!({"name": "a=b"}))
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{v}");

    let (st, v) = h
        .post(&w.admin, "/executors/enrollments", json!({"name": "mac"}))
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let token = v["token"].as_str().unwrap().to_owned();
    assert!(v["commands"]["linux"].as_str().unwrap().contains(&token));
    assert!(
        v["commands"]["macos"]
            .as_str()
            .unwrap()
            .contains("https://perry.example")
    );
    assert!(
        v["commands"]["windows"]
            .as_str()
            .unwrap()
            .contains("install-executor.ps1")
    );
    assert!(
        v["commands"]["docker"]
            .as_str()
            .unwrap()
            .contains("docker run")
    );
    let key = SigningKey::from_bytes(&[1; 32]);
    let enroll = |token: &str, public_key: String| json!({"token": token, "public_key": public_key, "capabilities": caps("macos", "aarch64", "m")});
    // A bad key and a bad token.
    let (st, _) = h
        .call(
            None,
            Method::POST,
            "/executors/enroll",
            Some(enroll(&token, B64.encode([1u8; 5]))),
        )
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let public = B64.encode(key.verifying_key().to_bytes());
    let (st, v) = h
        .call(
            None,
            Method::POST,
            "/executors/enroll",
            Some(enroll("nope", public.clone())),
        )
        .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED, "{v}");
    assert_eq!(v["code"], "invalid_token");
    // The token works once.
    let (st, v) = h
        .call(
            None,
            Method::POST,
            "/executors/enroll",
            Some(enroll(&token, public.clone())),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let id = v["executor_id"].as_str().unwrap().to_owned();
    let (st, _) = h
        .call(
            None,
            Method::POST,
            "/executors/enroll",
            Some(enroll(&token, public)),
        )
        .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);

    // The admin list has all fields. A member of the workspace does not see the executor
    // until the access list allows the workspace (the default is all workspaces).
    let (st, v) = h.get(&w.admin, "/executors").await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v["items"][0]["name"], "mac");
    assert_eq!(v["items"][0]["status"], "offline");
    assert_eq!(v["items"][0]["labels"]["os"], "macos");
    let (st, _) = h.get(&w.owner, "/executors").await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // PATCH: the name, user labels and the workspaces.
    let path = format!("/executors/{id}");
    let (st, v) = h
        .patch(&w.admin, &path, json!({"labels": {"os": "x"}}))
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{v}");
    let (st, v) = h
        .patch(
            &w.admin,
            &path,
            json!({"name": "mac-mini", "labels": {"team": "ios"}, "workspaces": [w.ws]}),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["name"], "mac-mini");
    assert_eq!(v["user_labels"]["team"], "ios");
    assert_eq!(v["labels"]["team"], "ios");
    assert_eq!(v["labels"]["os"], "macos");
    assert_eq!(v["workspaces"], json!([w.ws]));
    let (st, _) = h
        .patch(
            &w.admin,
            &path,
            json!({"workspaces": ["0190c7e0-0000-7000-8000-000000000000"]}),
        )
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = h.patch(&w.owner, &path, json!({"name": "x"})).await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // The workspace list: members see it without the admin fields. A stranger gets 404.
    let wpath = format!("/workspaces/{}/executors", w.ws);
    let (st, v) = h.get(&w.member, &wpath).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let item = &v["items"][0];
    assert_eq!(item["name"], "mac-mini");
    assert!(item.get("last_address").is_none());
    assert!(item.get("user_labels").is_none());
    assert!(item.get("workspaces").is_none());
    assert!(item.get("revoked_at").is_none());
    let (st, _) = h.get(&w.stranger, &wpath).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    // `workspaces: null` means all workspaces again.
    let (st, v) = h.patch(&w.admin, &path, json!({"workspaces": null})).await;
    assert_eq!(st, StatusCode::OK);
    assert!(v.get("workspaces").is_none());

    // Revoke: the list of the workspace drops it, the admin list keeps it with `revoked_at`.
    let (st, v) = h.delete(&w.admin, &path).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert!(v["revoked_at"].is_string());
    let (_, v) = h.get(&w.member, &wpath).await;
    assert_eq!(v["items"].as_array().unwrap().len(), 0);
    let (_, v) = h.get(&w.admin, "/executors").await;
    assert_eq!(v["items"].as_array().unwrap().len(), 1);
    let (st, _) = h.patch(&w.admin, &path, json!({"name": "again"})).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_revoked_runner_can_be_deleted_for_ever() {
    let w = world().await;
    let h = &w.h;
    let (id, _key) = h.enroll(&w.admin, "mac", 1).await;
    let path = format!("/executors/{id}");
    let del = format!("/executors/{id}/delete");

    // Not revoked: 409, and the runner stays.
    let (st, _) = h.post(&w.admin, &del, json!({})).await;
    assert_eq!(st, StatusCode::CONFLICT);
    // Not an admin: 403.
    h.delete(&w.admin, &path).await;
    let (st, _) = h.post(&w.member, &del, json!({})).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    // Unknown id: 404.
    let unknown = "/executors/0190c7e0-0000-7000-8000-000000000001/delete";
    let (st, _) = h.post(&w.admin, unknown, json!({})).await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // Revoked: 204, the row is gone, a second call gives 404, the name is free again.
    let (_, v) = h.get(&w.admin, "/executors").await;
    assert_eq!(v["items"].as_array().unwrap().len(), 1);
    let (st, _) = h.post(&w.admin, &del, json!({})).await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let (_, v) = h.get(&w.admin, "/executors").await;
    assert_eq!(v["items"].as_array().unwrap().len(), 0);
    let (st, _) = h.post(&w.admin, &del, json!({})).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    h.enroll(&w.admin, "mac", 2).await;
}

// ---- the connection ----

#[tokio::test]
async fn the_handshake_checks_the_signature_the_protocol_and_the_revoke() {
    let w = world().await;
    let h = &w.h;
    let (id, key) = h.enroll(&w.admin, "mac", 1).await;

    // A wrong key, an unknown id and a revoked executor all get the same reason.
    let other = SigningKey::from_bytes(&[9; 32]);
    let err = FakeExecutor::handshake(h, &id, &other, EXECUTOR_PROTOCOL_VERSION, "h")
        .await
        .err()
        .unwrap();
    assert_eq!(err, "authentication failed");
    let unknown = "0190c7e0-0000-7000-8000-000000000001";
    let err = FakeExecutor::handshake(h, unknown, &key, EXECUTOR_PROTOCOL_VERSION, "h")
        .await
        .err()
        .unwrap();
    assert_eq!(err, "authentication failed");
    let err = FakeExecutor::handshake(h, &id, &key, EXECUTOR_PROTOCOL_VERSION + 1, "h")
        .await
        .err()
        .unwrap();
    assert_eq!(err, "unsupported protocol version");
    let err = FakeExecutor::handshake(h, &id, &key, EXECUTOR_PROTOCOL_MIN - 1, "h")
        .await
        .err()
        .unwrap();
    assert_eq!(err, "unsupported protocol version");
    // Both ends of the range work.
    for version in [EXECUTOR_PROTOCOL_MIN, EXECUTOR_PROTOCOL_VERSION] {
        FakeExecutor::handshake(h, &id, &key, version, "h")
            .await
            .unwrap_or_else(|e| panic!("protocol {version}: {e}"));
    }
    // A signature for another nonce does not work (no replay).
    let (mut ws, _nonce) = FakeExecutor::open(h).await;
    let old = signing_payload(&[0; 32], &id.parse().unwrap());
    let hello = ExecutorToServer::Hello {
        executor_id: id.parse().unwrap(),
        signature: B64.encode(key.sign(&old).to_bytes()),
        protocol: EXECUTOR_PROTOCOL_VERSION,
        version: "1".into(),
        capabilities: capabilities("linux", "x86_64", "h"),
    };
    ws.send(Message::Text(serde_json::to_string(&hello).unwrap().into()))
        .await
        .unwrap();
    assert!(matches!(ws.next().await, Some(Ok(Message::Close(_)))));
    assert!(!h.state.executors.is_online(id.parse().unwrap()));

    // A good handshake: the row gets the version, the address and the reported labels.
    let mut ex = FakeExecutor::connect(h, &id, &key).await;
    assert!(h.state.executors.is_online(ex.eid()));
    let (_, v) = h.get(&w.admin, "/executors").await;
    assert_eq!(v["items"][0]["status"], "online");
    assert_eq!(v["items"][0]["version"], "0.1.0-test");
    assert_eq!(v["items"][0]["labels"]["hostname"], "host");
    assert!(v["items"][0]["last_seen_at"].is_string());

    // A revoke closes the socket and the executor can connect no more.
    let (st, _) = h.delete(&w.admin, &format!("/executors/{id}")).await;
    assert_eq!(st, StatusCode::OK);
    ex.closed().await;
    eventually("offline", || !h.state.executors.is_online(ex.eid())).await;
    let err = FakeExecutor::handshake(h, &id, &key, EXECUTOR_PROTOCOL_VERSION, "h")
        .await
        .err()
        .unwrap();
    assert_eq!(err, "authentication failed");
}

#[tokio::test]
async fn a_second_connection_replaces_the_first() {
    let w = world().await;
    let (id, key) = w.h.enroll(&w.admin, "mac", 1).await;
    let mut first = FakeExecutor::connect(&w.h, &id, &key).await;
    let mut second = FakeExecutor::connect(&w.h, &id, &key).await;
    first.closed().await;
    // The executor stays online: the end of the old connection is not an offline.
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(w.h.state.executors.is_online(second.eid()));
    assert!(second.quiet().await);
}

#[tokio::test]
async fn executor_status_events_go_to_admins_and_members() {
    let w = world().await;
    let h = &w.h;
    let (id, key) = h.enroll(&w.admin, "mac", 1).await;
    // Limit the executor to the workspace: a stranger and a user of no workspace see nothing.
    let (st, _) = h
        .patch(
            &w.admin,
            &format!("/executors/{id}"),
            json!({"workspaces": [w.ws]}),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let mut admin_ws = h.client_ws(&w.admin).await;
    let mut member_ws = h.client_ws(&w.member).await;
    let mut stranger_ws = h.client_ws(&w.stranger).await;
    admin_ws.ping().await;
    member_ws.ping().await;
    stranger_ws.ping().await;

    let ex = FakeExecutor::connect(h, &id, &key).await;
    for ws in [&mut admin_ws, &mut member_ws] {
        match ws.next().await {
            ServerMsg::ExecutorStatus {
                id: got,
                status,
                last_seen_at,
            } => {
                assert_eq!(got, ex.eid());
                assert_eq!(status, ExecutorStatus::Online);
                assert!(last_seen_at.is_some());
            }
            other => panic!("unexpected message: {other:?}"),
        }
    }
    assert!(stranger_ws.quiet().await);
    drop(ex);
    for ws in [&mut admin_ws, &mut member_ws] {
        match ws.next().await {
            ServerMsg::ExecutorStatus { status, .. } => assert_eq!(status, ExecutorStatus::Offline),
            other => panic!("unexpected message: {other:?}"),
        }
    }
    assert!(stranger_ws.quiet().await);
}

// ---- the relay ----

fn b64(bytes: &[u8]) -> String {
    B64.encode(bytes)
}

#[tokio::test]
async fn an_exec_relays_chunks_output_exit_and_the_result() {
    let w = world().await;
    let h = &w.h;
    let (id, key) = h.enroll(&w.admin, "mac", 1).await;
    let mut ex = FakeExecutor::connect(h, &id, &key).await;
    let ws = w.wid();
    // The environment settings go with the command: `{WORKSPACE}` is replaced, `${NAME}` stays.
    h.db.replace_env(
        Some(&w.ws),
        &[perry_server::db::EnvRow {
            name: "MY_DIR".into(),
            value: Some("${PERRY_CACHE_DIR}/{WORKSPACE}".into()),
            unset: false,
        }],
        0,
        "test",
    )
    .await
    .unwrap();

    // Two chunks arrive before the handler runs. The third arrives after the accept.
    let body = w.start("run-1", &format!("id:{id}"), 3, Some("echo hi"));
    h.handler.request_begin(ws, &body);
    h.handler.exec_chunk(ws, "run-1".into(), 0, b64(b"aa"));
    h.handler.exec_chunk(ws, "run-1".into(), 1, b64(b"bb"));
    let response = h.handler.handle(ws, body).await;
    let RunnerResponse::ExecAccepted { executor } = response else {
        panic!("{response:?}");
    };
    assert_eq!(executor.name, "mac");
    h.handler.exec_chunk(ws, "run-1".into(), 2, b64(b"cc"));

    let ServerToExecutor::ExecStart {
        id: req,
        bundle_chunks,
        snapshot,
        command,
        timeout_s,
        session_id,
        env,
        ..
    } = ex.recv().await
    else {
        panic!("no exec_start");
    };
    assert_eq!(
        env,
        std::collections::BTreeMap::from([
            (
                "XDG_CACHE_HOME".to_owned(),
                "${PERRY_CACHE_DIR}/xdg".to_owned()
            ),
            (
                "MY_DIR".to_owned(),
                format!("${{PERRY_CACHE_DIR}}/{}", w.ws)
            ),
        ])
    );
    assert_eq!(bundle_chunks, 3);
    assert_eq!(snapshot, SNAPSHOT);
    assert_eq!(command.as_deref(), Some("echo hi"));
    assert_eq!(timeout_s, 60);
    assert_eq!(session_id, w.session.parse().unwrap());
    for (i, data) in [b"aa", b"bb", b"cc"].iter().enumerate() {
        match ex.recv().await {
            ServerToExecutor::BundleChunk { id, index, data: d } => {
                assert_eq!((id, index), (req, i as u32));
                assert_eq!(B64.decode(d).unwrap(), data.to_vec());
            }
            other => panic!("unexpected message: {other:?}"),
        }
    }

    // Output that comes before the response is queued for the runner.
    ex.send(ExecutorToServer::ExecOutput {
        id: req,
        seq: 0,
        data: b64(b"hello\n"),
    })
    .await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(h.runner.exec_messages().is_empty());
    h.handler.exec_responded(ws, "run-1");
    ex.send(ExecutorToServer::ExecOutput {
        id: req,
        seq: 6,
        data: b64(b"more\n"),
    })
    .await;
    ex.send(ExecutorToServer::ExecExit {
        id: req,
        code: Some(0),
        duration_ms: 12,
        snapshot_applied: true,
        result_bundle_chunks: Some(2),
        result_commit: Some("bbbb".into()),
        error: None,
    })
    .await;
    ex.send(ExecutorToServer::ResultChunk {
        id: req,
        index: 0,
        data: b64(b"r0"),
    })
    .await;
    assert_eq!(h.state.executors.exec_count(), 1);
    ex.send(ExecutorToServer::ResultChunk {
        id: req,
        index: 1,
        data: b64(b"r1"),
    })
    .await;
    let msgs = h.runner_messages(5).await;
    assert_eq!(
        msgs,
        vec![
            ServerToRunner::ExecOutput {
                exec_id: "run-1".into(),
                seq: 0,
                data: b64(b"hello\n")
            },
            ServerToRunner::ExecOutput {
                exec_id: "run-1".into(),
                seq: 6,
                data: b64(b"more\n")
            },
            ServerToRunner::ExecExit {
                exec_id: "run-1".into(),
                code: Some(0),
                duration_ms: 12,
                snapshot_applied: true,
                result_commit: Some("bbbb".into()),
                result_chunks: Some(2),
                error: None,
            },
            ServerToRunner::ExecResultChunk {
                exec_id: "run-1".into(),
                index: 0,
                data: b64(b"r0")
            },
            ServerToRunner::ExecResultChunk {
                exec_id: "run-1".into(),
                index: 1,
                data: b64(b"r1")
            },
        ]
    );
    // The exec is complete after the last result chunk.
    eventually("exec forgotten", || h.state.executors.exec_count() == 0).await;
    assert_eq!(h.state.executors.pending_count(), 0);
}

#[tokio::test]
async fn cancel_reaches_the_executor_and_a_cancel_before_the_accept_fails_the_exec() {
    let w = world().await;
    let h = &w.h;
    let (id, key) = h.enroll(&w.admin, "mac", 1).await;
    let mut ex = FakeExecutor::connect(h, &id, &key).await;
    let ws = w.wid();

    let r = h
        .run_start(ws, w.start("run-1", "mac", 0, Some("sleep 9")))
        .await;
    assert!(matches!(r, RunnerResponse::ExecAccepted { .. }), "{r:?}");
    let ServerToExecutor::ExecStart { id: req, .. } = ex.recv().await else {
        panic!("no exec_start");
    };
    h.handler.exec_cancel(ws, "run-1".into());
    assert_eq!(ex.recv().await, ServerToExecutor::ExecCancel { id: req });
    // The exec still ends with the exit of the executor.
    ex.send(ExecutorToServer::ExecExit {
        id: req,
        code: None,
        duration_ms: 1,
        snapshot_applied: true,
        result_bundle_chunks: None,
        result_commit: None,
        error: Some("cancelled".into()),
    })
    .await;
    let msgs = h.runner_messages(1).await;
    assert!(
        matches!(&msgs[0], ServerToRunner::ExecExit { error: Some(e), .. } if e == "cancelled")
    );
    eventually("exec forgotten", || h.state.executors.exec_count() == 0).await;
    // A cancel after the end has no effect.
    h.handler.exec_cancel(ws, "run-1".into());
    assert!(ex.quiet().await);

    // A cancel between the request and its handler.
    let body = w.start("run-2", "mac", 0, Some("x"));
    h.handler.request_begin(ws, &body);
    h.handler.exec_cancel(ws, "run-2".into());
    let exec_id = "run-2";
    let r = h.handler.handle(ws, body).await;
    assert!(matches!(r, RunnerResponse::ExecAccepted { .. }));
    h.handler.exec_responded(ws, exec_id);
    let msgs = h.runner_messages(2).await;
    assert!(matches!(&msgs[1], ServerToRunner::ExecFailed { code, .. } if code == "cancelled"));
    assert!(
        ex.quiet().await,
        "the executor never got the cancelled exec"
    );
}

#[tokio::test]
async fn a_lost_executor_fails_its_execs_also_with_missing_result_chunks() {
    let w = world().await;
    let h = &w.h;
    let (id, key) = h.enroll(&w.admin, "mac", 1).await;
    let mut ex = FakeExecutor::connect(h, &id, &key).await;
    let ws = w.wid();
    for name in ["a", "b"] {
        let r = h.run_start(ws, w.start(name, "mac", 0, Some("x"))).await;
        assert!(matches!(r, RunnerResponse::ExecAccepted { .. }), "{r:?}");
    }
    let ServerToExecutor::ExecStart { id: a, .. } = ex.recv().await else {
        panic!()
    };
    let ServerToExecutor::ExecStart { id: _b, .. } = ex.recv().await else {
        panic!()
    };
    // `a` exits and promises a result bundle. The connection closes before the chunk.
    ex.send(ExecutorToServer::ExecExit {
        id: a,
        code: Some(0),
        duration_ms: 1,
        snapshot_applied: true,
        result_bundle_chunks: Some(1),
        result_commit: Some("c".into()),
        error: None,
    })
    .await;
    let _ = h.runner_messages(1).await;
    drop(ex);
    let msgs = h.runner_messages(3).await;
    let failed: Vec<_> = msgs
        .iter()
        .filter_map(|m| match m {
            ServerToRunner::ExecFailed { exec_id, code, .. } => {
                Some((exec_id.clone(), code.clone()))
            }
            _ => None,
        })
        .collect();
    assert_eq!(failed.len(), 2, "{msgs:?}");
    assert!(failed.iter().all(|(_, code)| code == "executor_lost"));
    eventually("execs forgotten", || h.state.executors.exec_count() == 0).await;
}

#[tokio::test]
async fn a_lost_home_runner_cancels_the_execs_at_the_executor() {
    let w = world().await;
    let h = &w.h;
    let (id, key) = h.enroll(&w.admin, "mac", 1).await;
    let mut ex = FakeExecutor::connect(h, &id, &key).await;
    let ws = w.wid();
    h.run_start(ws, w.start("a", "mac", 0, Some("x"))).await;
    let ServerToExecutor::ExecStart { id: a, .. } = ex.recv().await else {
        panic!()
    };
    h.handler.runner_disconnected(ws);
    assert_eq!(ex.recv().await, ServerToExecutor::ExecCancel { id: a });
    assert_eq!(h.state.executors.exec_count(), 0);
    // Late messages of the executor are ignored.
    ex.send(ExecutorToServer::ExecOutput {
        id: a,
        seq: 0,
        data: b64(b"x"),
    })
    .await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(h.runner.exec_messages().is_empty());
}

#[tokio::test]
async fn bad_bundles_and_bad_requests_are_refused() {
    let w = world().await;
    let h = &w.h;
    let (id, key) = h.enroll(&w.admin, "mac", 1).await;
    let mut ex = FakeExecutor::connect(h, &id, &key).await;
    let ws = w.wid();
    let code = |r: RunnerResponse| match r {
        RunnerResponse::Error { code, .. } => code,
        other => panic!("{other:?}"),
    };

    // A chunk with a gap before the accept: the request is invalid.
    let body = w.start("g", "mac", 3, Some("x"));
    h.handler.request_begin(ws, &body);
    h.handler.exec_chunk(ws, "g".into(), 1, b64(b"x"));
    assert_eq!(code(h.handler.handle(ws, body).await), "invalid_input");
    assert_eq!(h.state.executors.pending_count(), 0);

    // A chunk with a gap after the accept: the exec fails and the executor gets a cancel.
    let r = h.run_start(ws, w.start("g2", "mac", 3, Some("x"))).await;
    assert!(matches!(r, RunnerResponse::ExecAccepted { .. }));
    let ServerToExecutor::ExecStart { id: req, .. } = ex.recv().await else {
        panic!()
    };
    h.handler.exec_chunk(ws, "g2".into(), 0, b64(b"x"));
    h.handler.exec_chunk(ws, "g2".into(), 2, b64(b"x"));
    assert!(matches!(
        ex.recv().await,
        ServerToExecutor::BundleChunk { index: 0, .. }
    ));
    assert_eq!(ex.recv().await, ServerToExecutor::ExecCancel { id: req });
    let msgs = h.runner_messages(1).await;
    assert!(
        matches!(&msgs[0], ServerToRunner::ExecFailed { code, .. } if code == "bundle_incomplete")
    );

    // Bad input.
    let bad = |f: &dyn Fn(&mut RunnerRequest)| {
        let mut body = w.start("bad", "mac", 0, Some("x"));
        f(&mut body);
        body
    };
    let cases: Vec<RunnerRequest> = vec![
        bad(&|b| {
            if let RunnerRequest::ExecStart { snapshot, .. } = b {
                *snapshot = "--upload-pack=x".into()
            }
        }),
        bad(&|b| {
            if let RunnerRequest::ExecStart { bundle_chunks, .. } = b {
                *bundle_chunks = 1_000_000
            }
        }),
        bad(&|b| {
            if let RunnerRequest::ExecStart {
                command, sync_back, ..
            } = b
            {
                *command = None;
                *sync_back = true
            }
        }),
        bad(&|b| {
            if let RunnerRequest::ExecStart { forced_files, .. } = b {
                forced_files.push(perry_protocol::executor::ForcedFile {
                    path: "../x".into(),
                    data_base64: String::new(),
                })
            }
        }),
        bad(&|b| {
            if let RunnerRequest::ExecStart { session_id, .. } = b {
                *session_id = "0190c7e0-0000-7000-8000-000000000002".parse().unwrap()
            }
        }),
        bad(&|b| {
            if let RunnerRequest::ExecStart { exec_id, .. } = b {
                *exec_id = String::new()
            }
        }),
    ];
    for body in cases {
        assert_eq!(code(h.run_start(ws, body).await), "invalid_input");
    }
    // The runner connection ends between the request and its handler: the exec is refused.
    let body = w.start("late", "mac", 0, Some("x"));
    h.handler.request_begin(ws, &body);
    h.handler.runner_disconnected(ws);
    assert_eq!(code(h.handler.handle(ws, body).await), "invalid_input");
    assert!(ex.quiet().await, "the executor never got the exec");
    assert_eq!(h.state.executors.exec_count(), 0);
    // A repeated exec id.
    assert!(matches!(
        h.run_start(ws, w.start("dup", "mac", 0, Some("x"))).await,
        RunnerResponse::ExecAccepted { .. }
    ));
    assert_eq!(
        code(h.run_start(ws, w.start("dup", "mac", 0, Some("x"))).await),
        "invalid_input"
    );
}

// ---- targets and access ----

#[tokio::test]
async fn targets_follow_name_id_selector_access_and_online_state() {
    let w = world().await;
    let h = &w.h;
    let ws = w.wid();
    let (a_id, a_key) = h.enroll(&w.admin, "a-linux", 1).await;
    let (b_id, b_key) = h.enroll(&w.admin, "b-linux", 2).await;
    let (c_id, _c_key) = h.enroll(&w.admin, "c-linux", 3).await;
    let target = |t: &str| {
        let t = t.to_owned();
        let sid = w.session.parse().unwrap();
        let h = &w.h;
        async move {
            h.handler
                .handle(
                    ws,
                    RunnerRequest::ResolveExecutor {
                        session_id: sid,
                        target: t,
                    },
                )
                .await
        }
    };
    let name_of = |r: RunnerResponse| match r {
        RunnerResponse::Executor { executor } => executor.name,
        RunnerResponse::Error { code, .. } => format!("error:{code}"),
        other => panic!("{other:?}"),
    };

    // Everything is offline.
    assert_eq!(name_of(target("a-linux").await), "error:offline");
    assert_eq!(name_of(target("os=linux").await), "error:offline");
    assert_eq!(name_of(target("os=windows").await), "error:no_match");
    assert_eq!(name_of(target("nobody").await), "error:no_match");
    assert_eq!(name_of(target("id:not-an-id").await), "error:invalid_input");
    assert_eq!(name_of(target("=x").await), "error:invalid_input");

    // b is online: a selector picks the first online match by name.
    let _b = FakeExecutor::connect(h, &b_id, &b_key).await;
    assert_eq!(name_of(target("os=linux").await), "b-linux");
    assert_eq!(name_of(target("os=linux,arch=x86_64").await), "b-linux");
    assert_eq!(
        name_of(target("os=linux,arch=arm64").await),
        "error:no_match"
    );
    assert_eq!(name_of(target("b-linux").await), "b-linux");
    assert_eq!(name_of(target(&format!("id:{b_id}")).await), "b-linux");
    // a comes online: it sorts first.
    let _a = FakeExecutor::connect(h, &a_id, &a_key).await;
    assert_eq!(name_of(target("os=linux").await), "a-linux");
    // A user label is part of the selector.
    let (st, _) = h
        .patch(
            &w.admin,
            &format!("/executors/{b_id}"),
            json!({"labels": {"team": "ios"}}),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(name_of(target("team=ios").await), "b-linux");
    assert_eq!(name_of(target("team=ios,os=linux").await), "b-linux");

    // The access list: a workspace that is not in the list gets `forbidden` for an id or a
    // name, and `no_match` for a selector.
    let (st, _) = h
        .patch(
            &w.admin,
            &format!("/executors/{a_id}"),
            json!({"workspaces": []}),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(name_of(target("a-linux").await), "error:forbidden");
    assert_eq!(
        name_of(target(&format!("id:{a_id}")).await),
        "error:forbidden"
    );
    assert_eq!(name_of(target("os=linux").await), "b-linux");
    let (st, _) = h
        .patch(
            &w.admin,
            &format!("/executors/{a_id}"),
            json!({"workspaces": [w.ws]}),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(name_of(target("a-linux").await), "a-linux");

    // `list_executors` shows what the workspace can use, offline ones too, without admin fields.
    let r = h
        .handler
        .handle(
            ws,
            RunnerRequest::ListExecutors {
                session_id: w.session.parse().unwrap(),
            },
        )
        .await;
    let RunnerResponse::Executors { executors } = r else {
        panic!("{r:?}")
    };
    let names: Vec<_> = executors.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(names, ["a-linux", "b-linux", "c-linux"]);
    assert_eq!(executors[2].status, ExecutorStatus::Offline);
    assert!(
        executors.iter().all(|e| e.last_address.is_none()
            && e.user_labels.is_empty()
            && e.workspaces.is_none())
    );
    // A revoked executor is gone from the list and is no target.
    h.delete(&w.admin, &format!("/executors/{c_id}")).await;
    let r = h
        .handler
        .handle(
            ws,
            RunnerRequest::ListExecutors {
                session_id: w.session.parse().unwrap(),
            },
        )
        .await;
    let RunnerResponse::Executors { executors } = r else {
        panic!("{r:?}")
    };
    assert_eq!(executors.len(), 2);
    assert_eq!(name_of(target("c-linux").await), "error:no_match");

    // A session of another workspace is refused.
    let r = h
        .handler
        .handle(
            "0190c7e0-0000-7000-8000-000000000003".parse().unwrap(),
            RunnerRequest::ListExecutors {
                session_id: w.session.parse().unwrap(),
            },
        )
        .await;
    assert!(matches!(r, RunnerResponse::Error { code, .. } if code == "invalid_input"));
}

// ---- terminals ----

fn terminal_path(w: &World) -> String {
    format!("/sessions/{}/terminals", w.session)
}

#[tokio::test]
async fn a_terminal_on_an_executor_syncs_opens_relays_and_ends_with_the_connection() {
    let w = world().await;
    let h = &w.h;
    let (id, key) = h.enroll(&w.admin, "mac", 1).await;
    let mut ex = FakeExecutor::connect(h, &id, &key).await;
    let mut client = h.client_ws(&w.owner).await;

    // Offline executors, unknown ones and a closed access list give 409, 404 and 403.
    let body = json!({"cols": 80, "rows": 24, "executor": id});
    let unknown = "0190c7e0-0000-7000-8000-000000000009";
    let (st, v) = h
        .post(
            &w.owner,
            &terminal_path(&w),
            json!({"cols": 80, "rows": 24, "executor": unknown}),
        )
        .await;
    assert_eq!(
        (st, v["code"].as_str()),
        (StatusCode::NOT_FOUND, Some("not_found"))
    );
    h.patch(
        &w.admin,
        &format!("/executors/{id}"),
        json!({"workspaces": []}),
    )
    .await;
    let (st, v) = h.post(&w.owner, &terminal_path(&w), body.clone()).await;
    assert_eq!(
        (st, v["code"].as_str()),
        (StatusCode::FORBIDDEN, Some("forbidden"))
    );
    h.patch(
        &w.admin,
        &format!("/executors/{id}"),
        json!({"workspaces": null}),
    )
    .await;

    // Open: the server asks the home runner to sync, then opens the shell on the executor.
    let open = {
        let h2 = h.app.clone();
        let user = w.owner.id.clone();
        let path = format!("/api/v1{}", terminal_path(&w));
        let body = body.clone();
        tokio::spawn(async move {
            let req = Request::builder()
                .method(Method::POST)
                .uri(path)
                .header("x-test-user", user)
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap();
            let resp = h2.oneshot(req).await.unwrap();
            let status = resp.status();
            let bytes = resp.into_body().collect().await.unwrap().to_bytes();
            (status, serde_json::from_slice::<Value>(&bytes).unwrap())
        })
    };
    let ServerToExecutor::TerminalOpen {
        id: req,
        terminal_id,
        workspace_id,
        session_id,
        cols,
        rows,
        title,
        env,
        ..
    } = ex.recv().await
    else {
        panic!("no terminal_open");
    };
    assert_eq!(
        env.get("XDG_CACHE_HOME").map(String::as_str),
        Some("${PERRY_CACHE_DIR}/xdg")
    );
    assert!(
        h.runner.calls().iter().any(
            |c| matches!(c, Call::ExecutorSync { executor, .. } if executor.to_string() == id)
        )
    );
    assert_eq!((cols, rows), (80, 24));
    assert_eq!(title.as_deref(), Some("Terminal 1"));
    assert_eq!(workspace_id, w.wid());
    assert_eq!(session_id, w.session.parse().unwrap());
    ex.send(ExecutorToServer::Ack { id: req }).await;
    let (st, t) = open.await.unwrap();
    assert_eq!(st, StatusCode::OK, "{t}");
    assert_eq!(t["executor_id"], id);
    assert_eq!(t["executor_name"], "mac");
    assert_eq!(t["id"], terminal_id.to_string());
    // The home runner did not open a terminal.
    assert!(
        !h.runner
            .calls()
            .iter()
            .any(|c| matches!(c, Call::TerminalOpen { .. }))
    );

    // Subscribe: the replay comes from the executor, then the live output.
    client
        .send(ClientMsg::Subscribe {
            topics: vec![format!("terminal:{terminal_id}").parse().unwrap()],
        })
        .await;
    let ServerToExecutor::TerminalSubscribe {
        id: req,
        terminal_id: t2,
    } = ex.recv().await
    else {
        panic!("no terminal_subscribe");
    };
    assert_eq!(t2, terminal_id);
    ex.send(ExecutorToServer::TerminalReplay {
        id: req,
        terminal_id,
        offset: 0,
        data: encode(b"$ "),
        start_size: None,
        resizes: Vec::new(),
    })
    .await;
    match client.next().await {
        ServerMsg::TerminalReplay { seq, data, .. } => {
            assert_eq!((seq, decode(&data).unwrap()), (0, b"$ ".to_vec()));
        }
        other => panic!("unexpected message: {other:?}"),
    }
    ex.send(ExecutorToServer::TerminalOutput {
        terminal_id,
        offset: 2,
        data: encode(b"ls\r\n"),
    })
    .await;
    match client.next().await {
        ServerMsg::TerminalOutput { seq, data, .. } => {
            assert_eq!((seq, decode(&data).unwrap()), (2, b"ls\r\n".to_vec()));
        }
        other => panic!("unexpected message: {other:?}"),
    }

    // Input and resize go to the executor, not to the home runner.
    client
        .send(ClientMsg::TerminalInput {
            terminal_id,
            data: encode(b"x"),
        })
        .await;
    assert_eq!(
        ex.recv().await,
        ServerToExecutor::TerminalInput {
            terminal_id,
            data: encode(b"x")
        }
    );
    client
        .send(ClientMsg::TerminalResize {
            terminal_id,
            cols: 100,
            rows: 30,
        })
        .await;
    assert_eq!(
        ex.recv().await,
        ServerToExecutor::TerminalResize {
            terminal_id,
            cols: 100,
            rows: 30
        }
    );
    // This executor sends no sizes, so the server makes the resize message itself, at the end
    // of the output that it knows.
    match client.next().await {
        ServerMsg::TerminalResized {
            seq, cols, rows, ..
        } => assert_eq!((seq, cols, rows), (6, 100, 30)),
        other => panic!("unexpected message: {other:?}"),
    }
    // An executor that sends sizes: the server forwards them with their offsets.
    ex.send(ExecutorToServer::TerminalResized {
        terminal_id,
        offset: 6,
        cols: 90,
        rows: 20,
    })
    .await;
    match client.next().await {
        ServerMsg::TerminalResized {
            seq, cols, rows, ..
        } => assert_eq!((seq, cols, rows), (6, 90, 20)),
        other => panic!("unexpected message: {other:?}"),
    }
    assert!(
        !h.runner
            .calls()
            .iter()
            .any(|c| matches!(c, Call::TerminalInput { .. } | Call::TerminalResize { .. }))
    );

    // The list has the terminal. The close goes to the executor.
    let (_, v) = h.get(&w.owner, &terminal_path(&w)).await;
    assert_eq!(v["items"][0]["executor_name"], "mac");

    // The connection closes: the terminal ends with `executor_lost`.
    drop(ex);
    match client.next().await {
        ServerMsg::TerminalExited {
            terminal_id: got,
            code,
            reason,
        } => {
            assert_eq!(got, terminal_id);
            assert_eq!(code, None);
            assert_eq!(reason, TerminalExitReason::ExecutorLost);
        }
        other => panic!("unexpected message: {other:?}"),
    }
    let (_, v) = h.get(&w.owner, &terminal_path(&w)).await;
    assert_eq!(v["items"].as_array().unwrap().len(), 0);
}

#[tokio::test]
async fn a_terminal_on_an_executor_close_and_the_error_paths() {
    let w = world().await;
    let h = &w.h;
    let (id, key) = h.enroll(&w.admin, "mac", 1).await;
    let body = json!({"cols": 80, "rows": 24, "executor": id});

    // Offline: 409 executor_offline, and the home runner is not asked.
    let (st, v) = h.post(&w.owner, &terminal_path(&w), body.clone()).await;
    assert_eq!(
        (st, v["code"].as_str()),
        (StatusCode::CONFLICT, Some("executor_offline"))
    );
    assert!(
        !h.runner
            .calls()
            .iter()
            .any(|c| matches!(c, Call::ExecutorSync { .. }))
    );

    let mut ex = FakeExecutor::connect(h, &id, &key).await;
    // The sync times out, is refused or fails. Each gives the right code.
    let cases = [
        (
            RunnerError::Timeout,
            StatusCode::GATEWAY_TIMEOUT,
            "executor_sync_timeout",
        ),
        (
            RunnerError::Rejected {
                code: "executor_lost".into(),
                message: "m".into(),
            },
            StatusCode::CONFLICT,
            "executor_offline",
        ),
        (
            RunnerError::Rejected {
                code: "forbidden".into(),
                message: "m".into(),
            },
            StatusCode::FORBIDDEN,
            "forbidden",
        ),
        (
            RunnerError::Rejected {
                code: "unsupported".into(),
                message: "m".into(),
            },
            StatusCode::NOT_IMPLEMENTED,
            "not_implemented",
        ),
        (
            RunnerError::Rejected {
                code: "sync_failed".into(),
                message: "m".into(),
            },
            StatusCode::BAD_GATEWAY,
            "runner_error",
        ),
    ];
    for (err, status, code) in cases {
        h.runner.push_executor_sync_result(Err(err));
        let (st, v) = h.post(&w.owner, &terminal_path(&w), body.clone()).await;
        assert_eq!((st, v["code"].as_str()), (status, Some(code)), "{v}");
    }
    assert!(ex.quiet().await, "the executor never got a terminal_open");

    // The executor refuses the open (no checkout).
    let post = {
        let app = h.app.clone();
        let user = w.owner.id.clone();
        let path = format!("/api/v1{}", terminal_path(&w));
        let body = body.clone();
        tokio::spawn(async move {
            let req = Request::builder()
                .method(Method::POST)
                .uri(path)
                .header("x-test-user", user)
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap();
            let resp = app.oneshot(req).await.unwrap();
            let status = resp.status();
            let bytes = resp.into_body().collect().await.unwrap().to_bytes();
            (status, serde_json::from_slice::<Value>(&bytes).unwrap())
        })
    };
    let ServerToExecutor::TerminalOpen { id: req, .. } = ex.recv().await else {
        panic!()
    };
    ex.send(ExecutorToServer::Error {
        id: Some(req),
        code: "no_checkout".into(),
        message: "no checkout".into(),
    })
    .await;
    let (st, v) = post.await.unwrap();
    assert_eq!(
        (st, v["code"].as_str()),
        (StatusCode::CONFLICT, Some("executor_no_checkout"))
    );
    // The slot of the failed create is free again.
    let (_, v) = h.get(&w.owner, &terminal_path(&w)).await;
    assert_eq!(v["items"].as_array().unwrap().len(), 0);
}

// ---- the checkout clean-up ----

#[tokio::test]
async fn archiving_a_session_removes_its_checkouts_also_after_a_reconnect() {
    let w = world().await;
    let h = &w.h;
    let (id, key) = h.enroll(&w.admin, "mac", 1).await;
    let mut ex = FakeExecutor::connect(h, &id, &key).await;
    let ws = w.wid();
    // An exec notes the pair (session, executor).
    let r = h.run_start(ws, w.start("a", "mac", 0, None)).await;
    assert!(matches!(r, RunnerResponse::ExecAccepted { .. }), "{r:?}");
    let ServerToExecutor::ExecStart { .. } = ex.recv().await else {
        panic!()
    };

    // The executor goes offline. The archive marks the checkout due.
    drop(ex);
    eventually("offline", || {
        !h.state.executors.is_online(id.parse().unwrap())
    })
    .await;
    let (st, v) = h
        .call(
            Some(&w.owner),
            Method::PATCH,
            &format!("/sessions/{}", w.session),
            Some(json!({"archived": true})),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let due = h.db.due_checkouts(&id).await.unwrap();
    assert_eq!(due.len(), 1);

    // It connects again and gets the removal. The pair goes when the executor acks.
    let mut ex = FakeExecutor::connect(h, &id, &key).await;
    let ServerToExecutor::CheckoutRemove {
        id: req,
        workspace_id,
        session_id,
    } = ex.recv().await
    else {
        panic!("no checkout_remove");
    };
    assert_eq!(workspace_id, ws);
    assert_eq!(session_id, w.session.parse().unwrap());
    ex.send(ExecutorToServer::Ack { id: req }).await;
    for _ in 0..300 {
        if h.db.due_checkouts(&id).await.unwrap().is_empty() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the pair stays after the ack");
}

#[tokio::test]
async fn archiving_a_session_sends_checkout_remove_to_an_online_executor() {
    let w = world().await;
    let h = &w.h;
    let (id, key) = h.enroll(&w.admin, "mac", 1).await;
    let mut ex = FakeExecutor::connect(h, &id, &key).await;
    let r = h.run_start(w.wid(), w.start("a", "mac", 0, None)).await;
    assert!(matches!(r, RunnerResponse::ExecAccepted { .. }));
    let ServerToExecutor::ExecStart { .. } = ex.recv().await else {
        panic!()
    };
    let (st, _) = h
        .call(
            Some(&w.owner),
            Method::PATCH,
            &format!("/sessions/{}", w.session),
            Some(json!({"archived": true})),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let ServerToExecutor::CheckoutRemove { id: req, .. } = ex.recv().await else {
        panic!("no checkout_remove");
    };
    ex.send(ExecutorToServer::Ack { id: req }).await;
    // An executor that did not run anything for the session gets nothing.
    let (id2, key2) = h.enroll(&w.admin, "linux", 2).await;
    let mut ex2 = FakeExecutor::connect(h, &id2, &key2).await;
    assert!(ex2.quiet().await);
    let _ = (&w.member, &w.stranger);
}

// ---- the real executor ----

/// The real `perry-executor` library enrolls over HTTP, connects with its own signature and runs
/// a command in a checkout that it builds from a real git bundle.
#[tokio::test]
async fn the_real_executor_enrolls_connects_and_runs_a_command() {
    use perry_executor::config::{self, Config};
    use perry_executor::enroll::{EnrollOptions, enroll};
    use perry_executor::runtime::Runtime;
    use perry_executor::tls::TlsOptions;

    let w = world().await;
    let h = &w.h;
    let (st, v) = h
        .post(&w.admin, "/executors/enrollments", json!({"name": "real"}))
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let token = v["token"].as_str().unwrap().to_owned();

    // The public router lets the enroll call and the connect path pass without a session.
    let dir = tempfile::tempdir().unwrap();
    let cfg_dir = dir.path().join("cfg");
    let cfg: Config = enroll(
        &cfg_dir,
        &EnrollOptions {
            url: format!("http://{}", h.addr),
            token,
            name: None,
            root: Some(dir.path().join("root")),
            tls: TlsOptions::default(),
            shell: None,
        },
    )
    .await
    .expect("the enrollment works");
    assert_eq!(cfg.name, "real");
    let key = config::load_key(&cfg_dir).unwrap();
    let runtime = Runtime::new(cfg.clone(), key, TlsOptions::default());
    let task = {
        let runtime = runtime.clone();
        tokio::spawn(async move {
            let _ = runtime.connect_once().await;
        })
    };
    let eid = cfg.executor_id;
    eventually_within("online", REAL_EXECUTOR_LIMIT, || {
        h.state.executors.is_online(eid)
    })
    .await;
    let (_, v) = h.get(&w.admin, "/executors").await;
    assert_eq!(v["items"][0]["status"], "online");
    assert!(v["items"][0]["labels"]["os"].is_string());

    // A repository with one file and a bundle of it.
    let repo = dir.path().join("repo");
    std::fs::create_dir(&repo).unwrap();
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .args([
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .current_dir(&repo)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        out.stdout
    };
    git(&["init", "-q", "-b", "main"]);
    std::fs::write(repo.join("a.txt"), "hello from the bundle\n").unwrap();
    git(&["add", "."]);
    git(&["commit", "-q", "-m", "one"]);
    let sha = String::from_utf8(git(&["rev-parse", "HEAD"]))
        .unwrap()
        .trim()
        .to_owned();
    let bundle = git(&["bundle", "create", "-", "HEAD"]);
    let chunks: Vec<&[u8]> = perry_protocol::executor::split_chunks(&bundle).collect();

    let ws = w.wid();
    let body = RunnerRequest::ExecStart {
        session_id: w.session.parse().unwrap(),
        exec_id: "real-1".into(),
        target: format!("id:{eid}"),
        snapshot: sha,
        base: None,
        bundle_chunks: chunks.len() as u32,
        forced_files: vec![],
        command: Some("cat a.txt".into()),
        timeout_s: 60,
        sync_back: false,
    };
    h.handler.request_begin(ws, &body);
    for (i, c) in chunks.iter().enumerate() {
        h.handler.exec_chunk(ws, "real-1".into(), i as u32, b64(c));
    }
    let r = h.handler.handle(ws, body).await;
    assert!(matches!(r, RunnerResponse::ExecAccepted { .. }), "{r:?}");
    h.handler.exec_responded(ws, "real-1");
    eventually_within("exec exit", REAL_EXECUTOR_LIMIT, || {
        h.runner
            .exec_messages()
            .iter()
            .any(|(_, m)| matches!(m, ServerToRunner::ExecExit { .. }))
    })
    .await;
    let msgs = h.runner.exec_messages();
    let mut out = Vec::new();
    for (_, m) in &msgs {
        if let ServerToRunner::ExecOutput { data, .. } = m {
            out.extend(B64.decode(data).unwrap());
        }
    }
    assert_eq!(String::from_utf8_lossy(&out), "hello from the bundle\n");
    let Some((
        _,
        ServerToRunner::ExecExit {
            code,
            snapshot_applied,
            error,
            ..
        },
    )) = msgs
        .iter()
        .find(|(_, m)| matches!(m, ServerToRunner::ExecExit { .. }))
    else {
        panic!("no exit");
    };
    assert_eq!(
        (*code, *snapshot_applied, error.clone()),
        (Some(0), true, None)
    );
    task.abort();
}
