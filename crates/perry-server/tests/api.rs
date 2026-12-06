//! Integration tests of the REST API and the client WebSocket.
//!
//! The tests use an in-memory database, the fake runner and a test-only auth layer that reads
//! the headers `x-test-user` (a user ID) and `x-test-admin`. The WebSocket tests use a real
//! listener on 127.0.0.1.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::Request;
use axum::http::{Method, StatusCode};
use axum::middleware::{Next, from_fn};
use axum::response::Response;
use futures_util::{SinkExt, StreamExt};
use http_body_util::BodyExt;
use perry_protocol::client_ws::{ClientMsg, ResyncStatus, ServerMsg};
use perry_protocol::{SessionId, SessionStatus, WorkspaceId};
use perry_server::api::fake::{Call, FakeRunner};
use perry_server::api::runner::{ReplayedEvent, ResyncOutcome, RunnerError, RunnerEvent};
use perry_server::api::{ApiConfig, AppState, WorkspaceHooks, router};
use perry_server::db::{Db, OidcLogin, SecretsKey};
use perry_server::identity::{AuthMethod, AuthenticatedUser};
use serde_json::{Value, json};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};
use tower::ServiceExt;

/// The test-only auth layer.
async fn test_auth(mut req: Request, next: Next) -> Response {
    let user = req
        .headers()
        .get("x-test-user")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    if let Some(user_id) = user {
        let is_admin = req.headers().contains_key("x-test-admin");
        req.extensions_mut().insert(AuthenticatedUser {
            user_id,
            is_admin,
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
    app: Router,
    addr: SocketAddr,
    users: Vec<U>,
}

#[derive(Default)]
struct RecordingHooks {
    events: std::sync::Mutex<Vec<String>>,
    fail_delete: std::sync::atomic::AtomicBool,
    fail_recreate: std::sync::atomic::AtomicBool,
}

#[async_trait::async_trait]
impl WorkspaceHooks for RecordingHooks {
    async fn created(&self, w: &perry_server::db::Workspace) -> Result<(), String> {
        self.events
            .lock()
            .unwrap()
            .push(format!("created {}", w.slug));
        Ok(())
    }
    async fn archived(&self, w: &perry_server::db::Workspace) -> Result<(), String> {
        self.events
            .lock()
            .unwrap()
            .push(format!("archived {}", w.slug));
        Ok(())
    }
    async fn restored(&self, w: &perry_server::db::Workspace) -> Result<(), String> {
        self.events
            .lock()
            .unwrap()
            .push(format!("restored {}", w.slug));
        Ok(())
    }
    async fn recreate(&self, w: &perry_server::db::Workspace) -> Result<(), String> {
        if self.fail_recreate.load(std::sync::atomic::Ordering::SeqCst) {
            return Err("docker is down".to_owned());
        }
        self.events
            .lock()
            .unwrap()
            .push(format!("recreate {}", w.slug));
        Ok(())
    }
    async fn deleted(&self, w: &perry_server::db::Workspace) -> Result<(), String> {
        if self.fail_delete.load(std::sync::atomic::Ordering::SeqCst) {
            return Err("docker is down".to_owned());
        }
        self.events
            .lock()
            .unwrap()
            .push(format!("deleted {}", w.slug));
        Ok(())
    }
    /// An image with `missing` in its name cannot be had.
    async fn check_image(&self, image: &str, pull: bool) -> Result<(), String> {
        self.events
            .lock()
            .unwrap()
            .push(format!("check_image {image} pull={pull}"));
        if image.contains("missing") {
            return Err("pull access denied".to_owned());
        }
        Ok(())
    }
}

async fn harness_with(config: ApiConfig) -> H {
    harness_hooks(config, Arc::new(perry_server::api::NoopHooks)).await
}

async fn harness_hooks(config: ApiConfig, hooks: Arc<dyn WorkspaceHooks>) -> H {
    let db = Db::open_memory(SecretsKey::from_slice(&[7u8; 32]).unwrap())
        .await
        .unwrap();
    db.migrate().await.unwrap();
    let runner = Arc::new(FakeRunner::new());
    let state = AppState::with_hooks(db.clone(), runner.clone(), hooks, &config);
    let app = router(state).layer(from_fn(test_auth));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let serve = app.clone();
    tokio::spawn(async move { axum::serve(listener, serve).await.unwrap() });
    H {
        db,
        runner,
        app,
        addr,
        users: Vec::new(),
    }
}

async fn harness() -> H {
    harness_with(ApiConfig::default()).await
}

impl H {
    async fn user(&mut self, name: &str, admin: bool) -> U {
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
        let u = U { id: row.id, admin };
        self.users.push(u.clone());
        u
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
        if let Some(u) = who {
            req = req.header("x-test-user", &u.id);
            if u.admin {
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
        let value = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes).unwrap_or(Value::Null)
        };
        (status, value)
    }

    /// Upload a file (raw body).
    async fn upload(&self, who: &U, ws: &str, query: &str, bytes: Vec<u8>) -> (StatusCode, Value) {
        let req = Request::builder()
            .method(Method::POST)
            .uri(format!("/api/v1/workspaces/{ws}/attachments?{query}"))
            .header("x-test-user", &who.id)
            .header("content-type", "application/octet-stream")
            .body(Body::from(bytes))
            .unwrap();
        let resp = self.app.clone().oneshot(req).await.unwrap();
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

    async fn workspace(&self, owner: &U, slug: &str) -> String {
        let (st, v) = self
            .post(owner, "/workspaces", json!({"slug": slug, "name": slug}))
            .await;
        assert_eq!(st, StatusCode::CREATED, "{v}");
        v["id"].as_str().unwrap().to_owned()
    }

    async fn member(&self, owner: &U, ws: &str, who: &U, role: &str) {
        let (st, v) = self
            .post(
                owner,
                &format!("/workspaces/{ws}/members"),
                json!({"user_id": who.id, "role": role}),
            )
            .await;
        assert_eq!(st, StatusCode::CREATED, "{v}");
    }

    async fn project(&self, who: &U, ws: &str, slug: &str) -> String {
        let (st, v) = self
            .post(
                who,
                &format!("/workspaces/{ws}/projects"),
                json!({"slug": slug, "name": slug}),
            )
            .await;
        assert_eq!(st, StatusCode::CREATED, "{v}");
        v["id"].as_str().unwrap().to_owned()
    }

    async fn session(&self, who: &U, project: &str, body: Value) -> Value {
        let (st, v) = self
            .post(who, &format!("/projects/{project}/sessions"), body)
            .await;
        assert_eq!(st, StatusCode::CREATED, "{v}");
        v
    }

    async fn ws(&self, who: &U) -> Ws {
        let mut req = format!("ws://{}/api/v1/ws", self.addr)
            .into_client_request()
            .unwrap();
        req.headers_mut()
            .insert("x-test-user", who.id.parse().unwrap());
        let (stream, _) = tokio_tungstenite::connect_async(req).await.unwrap();
        Ws(stream)
    }
}

struct Ws(WebSocketStream<MaybeTlsStream<TcpStream>>);

impl Ws {
    async fn send(&mut self, msg: ClientMsg) {
        self.0
            .send(Message::Text(serde_json::to_string(&msg).unwrap().into()))
            .await
            .unwrap();
    }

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

    /// True when no message arrives soon.
    async fn quiet(&mut self) -> bool {
        tokio::time::timeout(Duration::from_millis(250), self.0.next())
            .await
            .is_err()
    }

    /// Subscribe and wait until the server has handled it (a ping answer comes after).
    async fn subscribe(&mut self, topics: &[&str]) {
        self.send(ClientMsg::Subscribe {
            topics: topics.iter().map(|t| t.parse().unwrap()).collect(),
        })
        .await;
        self.send(ClientMsg::Ping).await;
        match self.next().await {
            ServerMsg::Pong => {}
            other => panic!("unexpected message while subscribing: {other:?}"),
        }
    }
}

fn wid(s: &str) -> WorkspaceId {
    s.parse().unwrap()
}
fn sid(s: &str) -> SessionId {
    s.parse().unwrap()
}

#[tokio::test]
async fn version_is_public() {
    let h = harness().await;
    let (st, v) = h.call(None, Method::GET, "/version", None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v["service"], "perry");
    assert_eq!(v["protocol"], perry_protocol::PROTOCOL_VERSION);
}

#[tokio::test]
async fn unauthenticated_and_bad_requests_get_the_error_body() {
    let mut h = harness().await;
    let alice = h.user("alice", false).await;
    let (st, v) = h.call(None, Method::GET, "/workspaces", None).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    assert_eq!(v["code"], "unauthorized");

    let (st, v) = h.get(&alice, "/workspaces/not-an-id").await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(v["code"], "invalid_request");

    let (st, v) = h
        .post(
            &alice,
            "/workspaces",
            json!({"slug": "Bad Slug", "name": "x"}),
        )
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(v["code"], "invalid_request");

    let (st, v) = h.post(&alice, "/workspaces", json!({"nope": 1})).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(v["code"], "invalid_request");
    assert!(v["message"].is_string());
}

#[tokio::test]
async fn acceptance_flow_with_websocket() {
    let mut h = harness().await;
    let alice = h.user("alice", false).await;
    let bob = h.user("bob", false).await;
    let carol = h.user("carol", false).await;

    let ws = h.workspace(&alice, "team").await;
    h.member(&alice, &ws, &bob, "editor").await;
    h.member(&alice, &ws, &carol, "viewer").await;
    let (st, members) = h.get(&bob, &format!("/workspaces/{ws}/members")).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(members["items"].as_array().unwrap().len(), 3);

    let (st, v) = h.get(&bob, &format!("/workspaces/{ws}")).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v["my_role"], "editor");

    let project = h.project(&bob, &ws, "app").await;
    let session = h
        .session(
            &bob,
            &project,
            json!({"mode": "worktree", "title": "Fix", "prompt": "Fix the test"}),
        )
        .await;
    let s = session["id"].as_str().unwrap().to_owned();
    assert!(
        session["worktree"]["branch"]
            .as_str()
            .unwrap()
            .starts_with("perry/s-")
    );
    assert_eq!(session["created_by"], bob.id);
    assert!(session["pi_session_id"].is_string());

    // The runner got: init, worktree add, start session, prompt.
    let calls = h.runner.calls();
    assert!(matches!(calls[0], Call::Git { .. }));
    assert!(calls.iter().any(|c| matches!(c, Call::StartSession { .. })));
    assert!(calls.iter().any(|c| matches!(c, Call::Rpc { command, .. } if command["type"] == "prompt" && command["message"] == "Fix the test")));

    // Carol (viewer) listens. Bob (editor) works.
    let mut carol_ws = h.ws(&carol).await;
    carol_ws
        .subscribe(&[&format!("workspace:{ws}"), &format!("session:{s}")])
        .await;

    // A live event reaches the subscriber.
    h.runner.emit(RunnerEvent::SessionEvent {
        epoch: None,
        workspace_id: wid(&ws),
        session_id: sid(&s),
        seq: 1,
        event: json!({"type": "agent_start"}),
    });
    assert_eq!(
        carol_ws.next().await,
        ServerMsg::SessionEvent {
            epoch: None,
            session_id: sid(&s),
            seq: 1,
            event: json!({"type": "agent_start"})
        }
    );

    // A prompt from bob. The audit row has bob as the sender.
    let (st, _) = h
        .post(
            &bob,
            &format!("/sessions/{s}/prompt"),
            json!({"text": "more", "behavior": "follow_up"}),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let prompts = h.db.list_session_prompts(&s).await.unwrap();
    assert_eq!(prompts.len(), 2);
    assert_eq!(prompts[1].user_id, bob.id);
    assert!(h.runner.calls().iter().any(
        |c| matches!(c, Call::Rpc { command, .. } if command["streamingBehavior"] == "followUp")
    ));
    // The prompt changes the activity, so carol sees session_updated.
    assert!(matches!(
        carol_ws.next().await,
        ServerMsg::SessionUpdated { .. }
    ));
    // A prompt with a large image (4 MB of base64) is more than the default body limit of 2 MB.
    let big = "A".repeat(4 * 1024 * 1024);
    let (st, _) = h
        .post(
            &bob,
            &format!("/sessions/{s}/prompt"),
            json!({"text": "", "behavior": "follow_up",
                   "images": [{"mime_type": "image/png", "data": big}]}),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert!(
        h.runner
            .calls()
            .iter()
            .any(|c| matches!(c, Call::Rpc { command, .. }
        if command["images"][0]["mimeType"] == "image/png"
            && command["images"][0]["data"].as_str().is_some_and(|d| d.len() == 4 * 1024 * 1024)))
    );
    assert!(matches!(
        carol_ws.next().await,
        ServerMsg::SessionUpdated { .. }
    ));

    // The viewer cannot prompt.
    let (st, v) = h
        .post(
            &carol,
            &format!("/sessions/{s}/prompt"),
            json!({"text": "x", "behavior": "prompt"}),
        )
        .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    assert_eq!(v["code"], "forbidden");

    // A UI request goes to the subscriber. The status changes to waiting_ui.
    let request = json!({"type": "extension_ui_request", "id": "r1", "method": "confirm"});
    h.runner.emit(RunnerEvent::UiRequest {
        workspace_id: wid(&ws),
        session_id: sid(&s),
        request: request.clone(),
    });
    assert_eq!(
        carol_ws.next().await,
        ServerMsg::UiRequest {
            session_id: sid(&s),
            request
        }
    );
    match carol_ws.next().await {
        ServerMsg::SessionUpdated { session } => {
            assert_eq!(session.status, SessionStatus::WaitingUi)
        }
        other => panic!("{other:?}"),
    }

    // The viewer cannot answer. The editor answers. The second answer loses.
    let (st, _) = h
        .post(
            &carol,
            &format!("/sessions/{s}/ui-response"),
            json!({"request_id": "r1", "confirmed": true}),
        )
        .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, v) = h
        .post(
            &bob,
            &format!("/sessions/{s}/ui-response"),
            json!({"request_id": "r1", "confirmed": true}),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(
        carol_ws.next().await,
        ServerMsg::UiResolved {
            session_id: sid(&s),
            request_id: "r1".to_owned()
        }
    );
    let (st, v) = h
        .post(
            &alice,
            &format!("/sessions/{s}/ui-response"),
            json!({"request_id": "r1", "confirmed": false}),
        )
        .await;
    assert_eq!(st, StatusCode::CONFLICT);
    assert_eq!(v["code"], "ui_not_pending");
    assert!(
        h.runner
            .calls()
            .iter()
            .filter(|c| matches!(c, Call::UiResponse { .. }))
            .count()
            == 1
    );

    // The status goes back to running.
    match carol_ws.next().await {
        ServerMsg::SessionUpdated { session } => assert_eq!(session.status, SessionStatus::Running),
        other => panic!("{other:?}"),
    }
    let (_, v) = h.get(&carol, &format!("/sessions/{s}")).await;
    assert_eq!(v["status"], "running");

    // The session list shows the session.
    let (_, v) = h
        .get(
            &carol,
            &format!("/workspaces/{ws}/sessions?project={project}"),
        )
        .await;
    assert_eq!(v["items"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn role_checks_and_hidden_workspaces() {
    let mut h = harness().await;
    let alice = h.user("alice", false).await;
    let bob = h.user("bob", false).await;
    let viewer = h.user("viewer", false).await;
    let stranger = h.user("stranger", false).await;
    let admin = h.user("root", true).await;
    let ws = h.workspace(&alice, "team").await;
    h.member(&alice, &ws, &bob, "editor").await;
    h.member(&alice, &ws, &viewer, "viewer").await;
    let project = h.project(&alice, &ws, "app").await;

    // A stranger gets 404 everywhere, never 403.
    for path in [
        format!("/workspaces/{ws}"),
        format!("/workspaces/{ws}/members"),
        format!("/workspaces/{ws}/projects"),
        format!("/projects/{project}"),
        format!("/workspaces/{ws}/sessions"),
    ] {
        let (st, v) = h.get(&stranger, &path).await;
        assert_eq!(st, StatusCode::NOT_FOUND, "{path}");
        assert_eq!(v["code"], "not_found");
    }
    let (st, _) = h
        .post(
            &stranger,
            &format!("/projects/{project}/sessions"),
            json!({"mode": "checkout"}),
        )
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // The viewer can read, not write.
    let (st, _) = h.get(&viewer, &format!("/workspaces/{ws}/projects")).await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = h
        .post(
            &viewer,
            &format!("/workspaces/{ws}/projects"),
            json!({"slug": "x", "name": "x"}),
        )
        .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = h
        .post(
            &viewer,
            &format!("/projects/{project}/sessions"),
            json!({"mode": "checkout"}),
        )
        .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = h
        .post(
            &viewer,
            &format!("/workspaces/{ws}/schedules"),
            schedule_body(&project),
        )
        .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = h
        .patch(
            &viewer,
            &format!("/projects/{project}"),
            json!({"name": "n"}),
        )
        .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // The editor manages projects and schedules, not members and not the workspace.
    let (st, _) = h
        .post(
            &bob,
            &format!("/workspaces/{ws}/schedules"),
            schedule_body(&project),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED);
    let (st, _) = h
        .post(
            &bob,
            &format!("/workspaces/{ws}/members"),
            json!({"user_id": stranger.id, "role": "viewer"}),
        )
        .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = h
        .patch(&bob, &format!("/workspaces/{ws}"), json!({"name": "new"}))
        .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = h.delete(&bob, &format!("/workspaces/{ws}")).await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // An instance admin who is not a member can do everything. my_role is missing.
    let (st, v) = h.get(&admin, &format!("/workspaces/{ws}")).await;
    assert_eq!(st, StatusCode::OK);
    assert!(v.get("my_role").is_none());
    let (st, _) = h
        .post(
            &admin,
            &format!("/workspaces/{ws}/projects"),
            json!({"slug": "adm", "name": "adm"}),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED);
    let (_, v) = h.get(&admin, "/workspaces").await;
    assert_eq!(v["items"].as_array().unwrap().len(), 1);
    let (_, v) = h.get(&stranger, "/workspaces").await;
    assert!(v["items"].as_array().unwrap().is_empty());

    // Only an admin creates a workspace for another user.
    let (st, _) = h
        .post(
            &alice,
            "/workspaces",
            json!({"slug": "w2", "name": "w2", "owner_id": bob.id}),
        )
        .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, v) = h
        .post(
            &admin,
            "/workspaces",
            json!({"slug": "w2", "name": "w2", "owner_id": bob.id}),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED);
    assert_eq!(v["owner_id"], bob.id);

    // An archived workspace refuses writes.
    let (st, _) = h
        .patch(
            &alice,
            &format!("/workspaces/{ws}"),
            json!({"archived": true}),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let (st, v) = h
        .post(
            &alice,
            &format!("/workspaces/{ws}/projects"),
            json!({"slug": "late", "name": "late"}),
        )
        .await;
    assert_eq!(st, StatusCode::CONFLICT, "{v}");
    let (st, v) = h
        .patch(
            &alice,
            &format!("/workspaces/{ws}"),
            json!({"archived": false}),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert!(v["archived_at"].is_null());
}

fn schedule_body(project: &str) -> Value {
    json!({"name": "Nightly", "project_id": project, "cron": "0 3 * * *", "timezone": "Europe/Berlin", "prompt": "Run tests",
           "worktree_mode": "fresh_worktree", "overlap": "skip", "catch_up": "run_once"})
}

#[tokio::test]
async fn ids_of_other_workspaces_are_not_reachable() {
    let mut h = harness().await;
    let alice = h.user("alice", false).await;
    let dave = h.user("dave", false).await;
    let ws1 = h.workspace(&alice, "one").await;
    let ws2 = h.workspace(&dave, "two").await;
    let p1 = h.project(&alice, &ws1, "app").await;
    let p2 = h.project(&dave, &ws2, "app").await;
    let s2 = h.session(&dave, &p2, json!({"mode": "checkout"})).await["id"]
        .as_str()
        .unwrap()
        .to_owned();

    // Alice cannot reach the project or the session of dave, with any path.
    for (method, path) in [
        (Method::GET, format!("/projects/{p2}")),
        (Method::GET, format!("/sessions/{s2}")),
        (Method::GET, format!("/sessions/{s2}/entries")),
        (Method::DELETE, format!("/sessions/{s2}")),
    ] {
        let (st, _) = h.call(Some(&alice), method, &path, None).await;
        assert_eq!(st, StatusCode::NOT_FOUND, "{path}");
    }
    let (st, _) = h
        .post(
            &alice,
            &format!("/sessions/{s2}/prompt"),
            json!({"text": "x", "behavior": "prompt"}),
        )
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    assert!(
        !h.runner
            .calls()
            .iter()
            .any(|c| matches!(c, Call::Rpc { .. }))
    );

    // A project filter of another workspace gives nothing. A schedule cannot use it.
    let (st, v) = h
        .get(&alice, &format!("/workspaces/{ws1}/sessions?project={p2}"))
        .await;
    assert_eq!(st, StatusCode::OK);
    assert!(v["items"].as_array().unwrap().is_empty());
    let mut body = schedule_body(&p1);
    body["project_id"] = json!(p2);
    let (st, _) = h
        .post(&alice, &format!("/workspaces/{ws1}/schedules"), body)
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // A session of workspace one cannot subscribe to a session of workspace two over the WebSocket.
    let mut ws = h.ws(&alice).await;
    ws.send(ClientMsg::Subscribe {
        topics: vec![format!("session:{s2}").parse().unwrap()],
    })
    .await;
    match ws.next().await {
        ServerMsg::Error { code, .. } => assert_eq!(code, "not_found"),
        other => panic!("{other:?}"),
    }
    let _ = p1;
}

#[tokio::test]
async fn last_owner_is_protected() {
    let mut h = harness().await;
    let alice = h.user("alice", false).await;
    let bob = h.user("bob", false).await;
    let ws = h.workspace(&alice, "team").await;
    let (st, v) = h
        .patch(
            &alice,
            &format!("/workspaces/{ws}/members/{}", alice.id),
            json!({"role": "viewer"}),
        )
        .await;
    assert_eq!(st, StatusCode::CONFLICT, "{v}");
    let (st, _) = h
        .delete(&alice, &format!("/workspaces/{ws}/members/{}", alice.id))
        .await;
    assert_eq!(st, StatusCode::CONFLICT);

    // With a second owner, the first can leave. A member can always leave.
    h.member(&alice, &ws, &bob, "owner").await;
    let (st, _) = h
        .delete(&alice, &format!("/workspaces/{ws}/members/{}", alice.id))
        .await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = h.get(&alice, &format!("/workspaces/{ws}")).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = h
        .post(
            &bob,
            &format!("/workspaces/{ws}/members"),
            json!({"user_id": alice.id, "role": "viewer"}),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED);
    let (st, _) = h
        .post(
            &bob,
            &format!("/workspaces/{ws}/members"),
            json!({"user_id": alice.id, "role": "viewer"}),
        )
        .await;
    assert_eq!(st, StatusCode::CONFLICT);
}

#[tokio::test]
async fn runner_failures_leave_no_rows() {
    let mut h = harness().await;
    let alice = h.user("alice", false).await;
    let ws = h.workspace(&alice, "team").await;

    h.runner.set_unavailable(true);
    let (st, v) = h
        .post(
            &alice,
            &format!("/workspaces/{ws}/projects"),
            json!({"slug": "app", "name": "app"}),
        )
        .await;
    assert_eq!(st, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(v["code"], "runner_unavailable");
    let (_, v) = h.get(&alice, &format!("/workspaces/{ws}/projects")).await;
    assert!(v["items"].as_array().unwrap().is_empty());

    h.runner.set_unavailable(false);
    let project = h.project(&alice, &ws, "app").await;

    // start_session fails: the session row and the worktree are rolled back.
    h.runner.fail_next_start(RunnerError::Rejected {
        code: "spawn_failed".to_owned(),
        message: "no pi".to_owned(),
    });
    let (st, v) = h
        .post(
            &alice,
            &format!("/projects/{project}/sessions"),
            json!({"mode": "worktree"}),
        )
        .await;
    assert_eq!(st, StatusCode::BAD_GATEWAY);
    assert_eq!(v["code"], "runner_error");
    let (_, v) = h.get(&alice, &format!("/workspaces/{ws}/sessions")).await;
    assert!(v["items"].as_array().unwrap().is_empty());
    assert!(h.runner.calls().iter().any(|c| matches!(
        c,
        Call::Git {
            op: perry_protocol::runner::GitOp::WorktreeRemove { .. },
            ..
        }
    )));

    // A timeout gives 504.
    h.runner.fail_next_git(RunnerError::Timeout);
    let (st, v) = h
        .post(
            &alice,
            &format!("/projects/{project}/sessions"),
            json!({"mode": "worktree"}),
        )
        .await;
    assert_eq!(st, StatusCode::GATEWAY_TIMEOUT);
    assert_eq!(v["code"], "runner_timeout");

    // A base without a commit is a conflict that the user can fix, not 502.
    h.runner.fail_next_git(RunnerError::Rejected {
        code: "base_not_commit".to_owned(),
        message: "base \"main\" does not name a commit".to_owned(),
    });
    let (st, v) = h
        .post(
            &alice,
            &format!("/projects/{project}/sessions"),
            json!({"mode": "worktree"}),
        )
        .await;
    assert_eq!(st, StatusCode::CONFLICT);
    assert_eq!(v["code"], "base_not_commit");
    assert!(v["message"].as_str().unwrap().contains("does not name"));
    let (_, v) = h.get(&alice, &format!("/workspaces/{ws}/sessions")).await;
    assert!(v["items"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn initial_commit_repairs_a_project() {
    let mut h = harness().await;
    let alice = h.user("alice", false).await;
    let bob = h.user("bob", false).await;
    let viewer = h.user("viewer", false).await;
    let stranger = h.user("stranger", false).await;
    let ws = h.workspace(&alice, "team").await;
    h.member(&alice, &ws, &bob, "editor").await;
    h.member(&alice, &ws, &viewer, "viewer").await;
    let project = h.project(&alice, &ws, "app").await;
    let path = format!("/projects/{project}/initial-commit");

    // The owner and the editor can repair. The runner gets the stored path.
    let (st, v) = h.post(&alice, &path, json!({})).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v, json!({"created": true}));
    let (st, _) = h.post(&bob, &path, json!({})).await;
    assert_eq!(st, StatusCode::OK);
    let repo_paths: Vec<String> = h
        .runner
        .calls()
        .iter()
        .filter_map(|c| match c {
            Call::Git {
                op: perry_protocol::runner::GitOp::InitialCommit { repo_path },
                ..
            } => Some(repo_path.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(repo_paths.len(), 2);
    assert!(repo_paths[0].ends_with("/projects/app"), "{repo_paths:?}");

    // A project with a commit gives created = false.
    h.runner.set_initial_commit_exists(true);
    let (st, v) = h.post(&alice, &path, json!({})).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v, json!({"created": false}));

    // A viewer gets 403. A stranger and an unknown project get 404.
    let (st, _) = h.post(&viewer, &path, json!({})).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = h.post(&stranger, &path, json!({})).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let unknown = format!(
        "/projects/{}/initial-commit",
        perry_protocol::ProjectId::new()
    );
    let (st, _) = h.post(&alice, &unknown, json!({})).await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // Runner failures keep the usual status codes.
    h.runner.fail_next_git(RunnerError::Timeout);
    let (st, v) = h.post(&alice, &path, json!({})).await;
    assert_eq!(st, StatusCode::GATEWAY_TIMEOUT);
    assert_eq!(v["code"], "runner_timeout");
    h.runner.fail_next_git(RunnerError::Rejected {
        code: "git_failed".to_owned(),
        message: "boom".to_owned(),
    });
    let (st, _) = h.post(&alice, &path, json!({})).await;
    assert_eq!(st, StatusCode::BAD_GATEWAY);
}

#[tokio::test]
async fn session_operations() {
    let mut h = harness().await;
    let alice = h.user("alice", false).await;
    let ws = h.workspace(&alice, "team").await;
    let project = h.project(&alice, &ws, "app").await;
    let session = h
        .session(&alice, &project, json!({"mode": "worktree"}))
        .await;
    let s = session["id"].as_str().unwrap().to_owned();

    // abort and model
    let (st, _) = h
        .post(&alice, &format!("/sessions/{s}/abort"), json!({}))
        .await;
    assert_eq!(st, StatusCode::OK);
    let (st, v) = h
        .post(
            &alice,
            &format!("/sessions/{s}/model"),
            json!({"provider": "anthropic", "model_id": "m1", "thinking": "high"}),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["model"], "m1");
    let calls = h.runner.calls();
    assert!(
        calls
            .iter()
            .any(|c| matches!(c, Call::Rpc { command, .. } if command["type"] == "abort"))
    );
    assert!(calls.iter().any(|c| matches!(c, Call::Rpc { command, .. } if command["type"] == "set_model" && command["modelId"] == "m1")));
    assert!(calls.iter().any(
        |c| matches!(c, Call::Rpc { command, .. } if command["type"] == "set_thinking_level")
    ));

    // The agent can refuse a command.
    h.runner.set_rpc_reply(
        "abort",
        json!({"type": "response", "success": false, "error": "not running"}),
    );
    let (st, v) = h
        .post(&alice, &format!("/sessions/{s}/abort"), json!({}))
        .await;
    assert_eq!(st, StatusCode::CONFLICT);
    assert_eq!(v["code"], "agent_rejected");

    // entries
    h.runner.set_rpc_reply(
        "get_entries",
        json!({"success": true, "data": {"entries": [{"a": 1}], "cursor": "c2"}}),
    );
    let (st, v) = h
        .get(&alice, &format!("/sessions/{s}/entries?since=c1"))
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v["entries"], json!([{"a": 1}]));
    assert_eq!(v["cursor"], "c2");
    assert!(h.runner.calls().iter().any(|c| matches!(c, Call::Rpc { command, .. } if command["type"] == "get_entries" && command["since"] == "c1")));

    // ui-response needs exactly one field.
    let (st, _) = h
        .post(
            &alice,
            &format!("/sessions/{s}/ui-response"),
            json!({"request_id": "r", "confirmed": true, "cancelled": true}),
        )
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // rename, archive (removes the worktree), refuse a restore, delete.
    let (st, v) = h
        .patch(&alice, &format!("/sessions/{s}"), json!({"title": "New"}))
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v["title"], "New");
    let (st, _) = h.delete(&alice, &format!("/sessions/{s}")).await;
    assert_eq!(st, StatusCode::CONFLICT);
    let (st, v) = h
        .patch(&alice, &format!("/sessions/{s}"), json!({"archived": true}))
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert!(v["archived_at"].is_string());
    assert!(v["worktree"]["removed_at"].is_string());
    let calls = h.runner.calls();
    assert!(
        calls
            .iter()
            .any(|c| matches!(c, Call::RemoveSession { .. }))
    );
    assert!(calls.iter().any(|c| matches!(
        c,
        Call::Git {
            op: perry_protocol::runner::GitOp::WorktreeRemove { .. },
            ..
        }
    )));
    let (st, _) = h
        .post(
            &alice,
            &format!("/sessions/{s}/prompt"),
            json!({"text": "x", "behavior": "prompt"}),
        )
        .await;
    assert_eq!(st, StatusCode::CONFLICT);
    // An archive is final.
    let (st, v) = h
        .patch(
            &alice,
            &format!("/sessions/{s}"),
            json!({"archived": false}),
        )
        .await;
    assert_eq!(st, StatusCode::CONFLICT, "{v}");
    assert_eq!(v["code"], "archived_final", "{v}");
    let (_, v) = h.get(&alice, &format!("/sessions/{s}")).await;
    assert!(v["archived_at"].is_string());
    assert!(v["worktree"]["removed_at"].is_string());
    let (st, _) = h
        .patch(&alice, &format!("/sessions/{s}"), json!({"archived": true}))
        .await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = h.delete(&alice, &format!("/sessions/{s}")).await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = h.get(&alice, &format!("/sessions/{s}")).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn stopped_session_restarts_on_prompt() {
    let mut h = harness().await;
    let alice = h.user("alice", false).await;
    let ws = h.workspace(&alice, "team").await;
    let project = h.project(&alice, &ws, "app").await;
    let s = h
        .session(&alice, &project, json!({"mode": "checkout"}))
        .await["id"]
        .as_str()
        .unwrap()
        .to_owned();
    h.runner.emit(RunnerEvent::SessionState {
        workspace_id: wid(&ws),
        session_id: sid(&s),
        status: SessionStatus::Stopped,
        process_alive: false,
        last_seq: 0,
    });
    // Wait until the event pump has saved the status.
    for _ in 0..50 {
        let (_, v) = h.get(&alice, &format!("/sessions/{s}")).await;
        if v["status"] == "stopped" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let (st, _) = h
        .post(
            &alice,
            &format!("/sessions/{s}/prompt"),
            json!({"text": "again", "behavior": "prompt"}),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let starts = h
        .runner
        .calls()
        .iter()
        .filter(|c| matches!(c, Call::StartSession { .. }))
        .count();
    assert_eq!(starts, 2);
    let resumed = h
        .runner
        .calls()
        .into_iter()
        .filter_map(|c| match c {
            Call::StartSession { request, .. } => Some(request),
            _ => None,
        })
        .next_back()
        .unwrap();
    assert!(resumed.pi_session_file.is_some());
}

#[tokio::test]
async fn project_and_schedule_crud() {
    let mut h = harness().await;
    let alice = h.user("alice", false).await;
    let ws = h.workspace(&alice, "team").await;

    // clone with a URL, init without. A URL that looks like an option is refused.
    let (st, v) = h
        .post(
            &alice,
            &format!("/workspaces/{ws}/projects"),
            json!({"slug": "c", "name": "c", "git_url": "https://example.test/r.git"}),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    assert_eq!(v["default_branch"], "main");
    assert_eq!(v["path"], "/ws/projects/c");
    let (st, _) = h
        .post(
            &alice,
            &format!("/workspaces/{ws}/projects"),
            json!({"slug": "d", "name": "d", "git_url": "--upload-pack=x"}),
        )
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = h
        .post(
            &alice,
            &format!("/workspaces/{ws}/projects"),
            json!({"slug": "c", "name": "again"}),
        )
        .await;
    assert_eq!(st, StatusCode::CONFLICT);
    let id = v["id"].as_str().unwrap();
    let (st, v) = h
        .patch(
            &alice,
            &format!("/projects/{id}"),
            json!({"name": "renamed", "archived": true}),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert!(v["archived_at"].is_string());
    let (_, v) = h.get(&alice, &format!("/workspaces/{ws}/projects")).await;
    assert!(v["items"].as_array().unwrap().is_empty());
    let (st, v) = h
        .patch(
            &alice,
            &format!("/projects/{id}"),
            json!({"archived": false}),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["name"], "renamed");

    // schedules
    let (st, v) = h
        .post(
            &alice,
            &format!("/workspaces/{ws}/schedules"),
            schedule_body(id),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    assert!(v["next_run_at"].is_string());
    let sched = v["id"].as_str().unwrap().to_owned();
    // A schedule must have a project: create without it, and PATCH with null, give 400.
    let mut bad = schedule_body(id);
    bad.as_object_mut().unwrap().remove("project_id");
    let (st, v) = h
        .post(&alice, &format!("/workspaces/{ws}/schedules"), bad)
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{v}");
    let (st, v) = h
        .patch(
            &alice,
            &format!("/schedules/{sched}"),
            json!({"project_id": null}),
        )
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{v}");
    let mut bad = schedule_body(id);
    bad["cron"] = json!("not a cron");
    let (st, v) = h
        .post(&alice, &format!("/workspaces/{ws}/schedules"), bad)
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{v}");
    let mut bad = schedule_body(id);
    bad["timezone"] = json!("Mars/Base");
    let (st, _) = h
        .post(&alice, &format!("/workspaces/{ws}/schedules"), bad)
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, v) = h
        .patch(
            &alice,
            &format!("/schedules/{sched}"),
            json!({"enabled": false, "cron": "*/5 * * * *"}),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert!(v["next_run_at"].is_null());
    let (st, v) = h
        .patch(
            &alice,
            &format!("/schedules/{sched}"),
            json!({"enabled": true}),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert!(v["next_run_at"].is_string());
    let (st, _) = h
        .post(&alice, &format!("/schedules/{sched}/run"), json!({}))
        .await;
    // The run starts. The scheduler tests cover the run life cycle.
    assert_eq!(st, StatusCode::OK);
    let (st, v) = h.get(&alice, &format!("/schedules/{sched}/runs")).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v["items"].as_array().unwrap().len(), 1);
    let (st, _) = h.delete(&alice, &format!("/schedules/{sched}")).await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = h.get(&alice, &format!("/schedules/{sched}")).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
}

// ---- WebSocket ----

#[tokio::test]
async fn websocket_requires_auth_and_authorizes_topics() {
    let mut h = harness().await;
    let alice = h.user("alice", false).await;
    let eve = h.user("eve", false).await;
    let ws = h.workspace(&alice, "team").await;

    // No identity: the upgrade is refused with 401.
    let req = format!("ws://{}/api/v1/ws", h.addr)
        .into_client_request()
        .unwrap();
    match tokio_tungstenite::connect_async(req).await {
        Err(tokio_tungstenite::tungstenite::Error::Http(resp)) => assert_eq!(resp.status(), 401),
        other => panic!("expected 401, got {other:?}"),
    }

    // A stranger cannot subscribe. A bad message gets an error, not a close.
    let mut e = h.ws(&eve).await;
    e.send(ClientMsg::Subscribe {
        topics: vec![format!("workspace:{ws}").parse().unwrap()],
    })
    .await;
    assert!(matches!(e.next().await, ServerMsg::Error { code, .. } if code == "not_found"));
    e.0.send(Message::Text("{\"type\":\"nope\"}".into()))
        .await
        .unwrap();
    assert!(matches!(e.next().await, ServerMsg::Error { code, .. } if code == "invalid_request"));
    e.send(ClientMsg::Ping).await;
    assert_eq!(e.next().await, ServerMsg::Pong);
}

#[tokio::test]
async fn workspace_updates_carry_the_role_of_each_subscriber() {
    let mut h = harness().await;
    let alice = h.user("alice", false).await;
    let bob = h.user("bob", false).await;
    let ws = h.workspace(&alice, "team").await;
    h.member(&alice, &ws, &bob, "viewer").await;
    let mut a = h.ws(&alice).await;
    let mut b = h.ws(&bob).await;
    a.subscribe(&[&format!("workspace:{ws}")]).await;
    b.subscribe(&[&format!("workspace:{ws}")]).await;
    let (st, _) = h
        .patch(
            &alice,
            &format!("/workspaces/{ws}"),
            json!({"name": "Renamed"}),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    match a.next().await {
        ServerMsg::WorkspaceUpdated { workspace } => {
            assert_eq!(workspace.name, "Renamed");
            assert_eq!(workspace.my_role, Some(perry_protocol::Role::Owner));
        }
        other => panic!("{other:?}"),
    }
    match b.next().await {
        ServerMsg::WorkspaceUpdated { workspace } => {
            assert_eq!(workspace.my_role, Some(perry_protocol::Role::Viewer));
        }
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn a_change_of_the_workspace_links_sends_workspace_links_changed_to_both_workspaces() {
    let mut h = harness().await;
    let alice = h.user("alice", false).await;
    let bob = h.user("bob", false).await;
    let a = h.workspace(&alice, "perry").await;
    let b = h.workspace(&alice, "fabrum").await;
    h.member(&alice, &a, &bob, "viewer").await;
    h.member(&alice, &b, &bob, "viewer").await;
    let mut in_a = h.ws(&bob).await;
    let mut in_b = h.ws(&alice).await;
    in_a.subscribe(&[&format!("workspace:{a}")]).await;
    in_b.subscribe(&[&format!("workspace:{b}")]).await;
    let (st, link) = h
        .post(
            &alice,
            &format!("/workspaces/{a}/links"),
            json!({"workspace_id": b}),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "{link}");
    for ws in [&mut in_a, &mut in_b] {
        assert!(matches!(
            ws.next().await,
            ServerMsg::WorkspaceLinksChanged { .. }
        ));
    }
    let id = link["id"].as_str().unwrap();
    let (st, _) = h
        .delete(&alice, &format!("/workspaces/{b}/links/{id}"))
        .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    for ws in [&mut in_a, &mut in_b] {
        assert!(matches!(
            ws.next().await,
            ServerMsg::WorkspaceLinksChanged { .. }
        ));
    }
}

#[tokio::test]
async fn a_change_of_the_environment_settings_sends_env_settings_changed() {
    let mut h = harness().await;
    let admin = h.user("admin", true).await;
    let alice = h.user("alice", false).await;
    let stranger = h.user("stranger", false).await;
    let a = h.workspace(&alice, "perry").await;
    let other = h.workspace(&stranger, "other").await;
    let mut member = h.ws(&alice).await;
    let mut outsider = h.ws(&stranger).await;
    member.subscribe(&[&format!("workspace:{a}")]).await;
    outsider.subscribe(&[&format!("workspace:{other}")]).await;

    // A workspace change goes to the watchers of that workspace only.
    let r = h
        .call(
            Some(&alice),
            Method::PUT,
            &format!("/workspaces/{a}/env"),
            Some(json!({"items": [{"name": "A", "value": "1"}], "revision": 0})),
        )
        .await;
    assert_eq!(r.0, StatusCode::OK, "{}", r.1);
    match member.next().await {
        ServerMsg::EnvSettingsChanged { workspace_id } => {
            assert_eq!(workspace_id.map(|w| w.to_string()), Some(a.clone()));
        }
        other => panic!("unexpected message: {other:?}"),
    }
    assert!(outsider.quiet().await);

    // An instance change goes to all connections, with no workspace.
    let r = h
        .call(
            Some(&admin),
            Method::PUT,
            "/config/global/env",
            Some(json!({"items": [], "revision": 0})),
        )
        .await;
    assert_eq!(r.0, StatusCode::OK, "{}", r.1);
    for ws in [&mut member, &mut outsider] {
        assert!(matches!(
            ws.next().await,
            ServerMsg::EnvSettingsChanged { workspace_id: None }
        ));
    }
}

#[tokio::test]
async fn removed_member_stops_getting_events() {
    let mut h = harness().await;
    let alice = h.user("alice", false).await;
    let bob = h.user("bob", false).await;
    let ws = h.workspace(&alice, "team").await;
    h.member(&alice, &ws, &bob, "editor").await;
    let project = h.project(&alice, &ws, "app").await;
    let s = h
        .session(&alice, &project, json!({"mode": "checkout"}))
        .await["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let mut b = h.ws(&bob).await;
    b.subscribe(&[&format!("session:{s}")]).await;
    let event = |seq| RunnerEvent::SessionEvent {
        epoch: None,
        workspace_id: wid(&ws),
        session_id: sid(&s),
        seq,
        event: json!({}),
    };
    h.runner.emit(event(1));
    assert!(matches!(
        b.next().await,
        ServerMsg::SessionEvent { seq: 1, .. }
    ));

    let (st, _) = h
        .delete(&alice, &format!("/workspaces/{ws}/members/{}", bob.id))
        .await;
    assert_eq!(st, StatusCode::OK);
    h.runner.emit(event(2));
    assert!(b.quiet().await);
    // And a new subscription is refused.
    b.send(ClientMsg::Subscribe {
        topics: vec![format!("session:{s}").parse().unwrap()],
    })
    .await;
    assert!(matches!(b.next().await, ServerMsg::Error { .. }));
}

#[tokio::test]
async fn events_of_a_wrong_workspace_are_not_delivered() {
    let mut h = harness().await;
    let alice = h.user("alice", false).await;
    let dave = h.user("dave", false).await;
    let ws1 = h.workspace(&alice, "one").await;
    let ws2 = h.workspace(&dave, "two").await;
    let p1 = h.project(&alice, &ws1, "app").await;
    let s1 = h.session(&alice, &p1, json!({"mode": "checkout"})).await["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let mut a = h.ws(&alice).await;
    a.subscribe(&[&format!("session:{s1}")]).await;
    // The runner of workspace two claims an event and a UI request for a session of workspace one.
    h.runner.emit(RunnerEvent::SessionEvent {
        epoch: None,
        workspace_id: wid(&ws2),
        session_id: sid(&s1),
        seq: 1,
        event: json!({}),
    });
    h.runner.emit(RunnerEvent::UiRequest {
        workspace_id: wid(&ws2),
        session_id: sid(&s1),
        request: json!({"id": "x"}),
    });
    h.runner.emit(RunnerEvent::SessionState {
        workspace_id: wid(&ws2),
        session_id: sid(&s1),
        status: SessionStatus::Error,
        process_alive: false,
        last_seq: 0,
    });
    assert!(a.quiet().await);
    let (_, v) = h.get(&alice, &format!("/sessions/{s1}")).await;
    assert_eq!(v["status"], "idle");
}

#[tokio::test]
async fn resync_orders_replay_before_live_events() {
    let mut h = harness().await;
    let alice = h.user("alice", false).await;
    let ws = h.workspace(&alice, "team").await;
    let project = h.project(&alice, &ws, "app").await;
    let s = h
        .session(&alice, &project, json!({"mode": "checkout"}))
        .await["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let mut a = h.ws(&alice).await;
    a.subscribe(&[&format!("session:{s}")]).await;

    h.runner.set_resync(ResyncOutcome {
        epoch: None,
        events: (2..=4)
            .map(|seq| ReplayedEvent {
                seq,
                event: json!({"n": seq}),
            })
            .collect(),
        status: ResyncStatus::Replayed,
        last_seq: 4,
    });
    h.runner.set_resync_delay(Duration::from_millis(300));
    a.send(ClientMsg::Resync {
        epoch: None,
        session_id: sid(&s),
        last_seq: 1,
    })
    .await;
    // Wait until the runner call is in flight. Then live events arrive: 4 is a duplicate of the replay.
    for _ in 0..50 {
        if h.runner
            .calls()
            .iter()
            .any(|c| matches!(c, Call::Resync { .. }))
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let live = |seq| RunnerEvent::SessionEvent {
        epoch: None,
        workspace_id: wid(&ws),
        session_id: sid(&s),
        seq,
        event: json!({"n": seq}),
    };
    h.runner.emit(live(4));
    h.runner.emit(live(5));
    h.runner.emit(live(6));

    let mut seen = Vec::new();
    loop {
        match a.next().await {
            ServerMsg::SessionEvent { seq, .. } => seen.push(format!("e{seq}")),
            ServerMsg::ResyncResult {
                status, last_seq, ..
            } => {
                assert_eq!(status, ResyncStatus::Replayed);
                assert_eq!(last_seq, 4);
                seen.push("result".to_owned());
            }
            other => panic!("{other:?}"),
        }
        if seen.len() == 6 {
            break;
        }
    }
    assert_eq!(seen, ["e2", "e3", "e4", "result", "e5", "e6"]);
    assert!(a.quiet().await);

    // Live events after the resync flow at once.
    h.runner.emit(live(7));
    assert!(matches!(
        a.next().await,
        ServerMsg::SessionEvent { seq: 7, .. }
    ));
}

#[tokio::test]
async fn resync_gap_and_runner_error() {
    let mut h = harness().await;
    let alice = h.user("alice", false).await;
    let ws = h.workspace(&alice, "team").await;
    let project = h.project(&alice, &ws, "app").await;
    let s = h
        .session(&alice, &project, json!({"mode": "checkout"}))
        .await["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let mut a = h.ws(&alice).await;
    h.runner.set_resync(ResyncOutcome {
        epoch: None,
        events: vec![],
        status: ResyncStatus::Gap,
        last_seq: 900,
    });
    a.send(ClientMsg::Resync {
        epoch: None,
        session_id: sid(&s),
        last_seq: 3,
    })
    .await;
    assert_eq!(
        a.next().await,
        ServerMsg::ResyncResult {
            epoch: None,
            session_id: sid(&s),
            status: ResyncStatus::Gap,
            last_seq: 900
        }
    );

    h.runner.set_unavailable(true);
    a.send(ClientMsg::Resync {
        epoch: None,
        session_id: sid(&s),
        last_seq: 3,
    })
    .await;
    assert!(
        matches!(a.next().await, ServerMsg::Error { code, .. } if code == "runner_unavailable")
    );
}

/// The runner restarted and does not know the session. The client gets a gap result, so it
/// loads the entries again and does not wait for a replay (WI-118).
#[tokio::test]
async fn resync_of_an_unknown_session_answers_with_a_gap() {
    let mut h = harness().await;
    let alice = h.user("alice", false).await;
    let ws = h.workspace(&alice, "team").await;
    let project = h.project(&alice, &ws, "app").await;
    let s = h
        .session(&alice, &project, json!({"mode": "checkout"}))
        .await["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let mut a = h.ws(&alice).await;
    h.runner.fail_next_resync(RunnerError::Rejected {
        code: "unknown_session".to_owned(),
        message: "no such session".to_owned(),
    });
    a.send(ClientMsg::Resync {
        epoch: Some("old".to_owned()),
        session_id: sid(&s),
        last_seq: 3,
    })
    .await;
    assert_eq!(
        a.next().await,
        ServerMsg::ResyncResult {
            epoch: None,
            session_id: sid(&s),
            status: ResyncStatus::Gap,
            last_seq: 0
        }
    );
}

#[tokio::test]
async fn ui_response_forward_failure_keeps_the_request_open() {
    let mut h = harness().await;
    let alice = h.user("alice", false).await;
    let ws = h.workspace(&alice, "team").await;
    let project = h.project(&alice, &ws, "app").await;
    let s = h
        .session(&alice, &project, json!({"mode": "checkout"}))
        .await["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let mut a = h.ws(&alice).await;
    a.subscribe(&[&format!("session:{s}")]).await;
    h.runner.emit(RunnerEvent::UiRequest {
        workspace_id: wid(&ws),
        session_id: sid(&s),
        request: json!({"id": "r9"}),
    });
    assert!(matches!(a.next().await, ServerMsg::UiRequest { .. }));
    assert!(matches!(a.next().await, ServerMsg::SessionUpdated { .. }));

    h.runner
        .fail_next_ui_response(RunnerError::Unavailable("down".to_owned()));
    let body = json!({"request_id": "r9", "value": "yes"});
    let (st, _) = h
        .post(&alice, &format!("/sessions/{s}/ui-response"), body.clone())
        .await;
    assert_eq!(st, StatusCode::SERVICE_UNAVAILABLE);
    // The request is still open, so a retry works.
    let (st, _) = h
        .post(&alice, &format!("/sessions/{s}/ui-response"), body)
        .await;
    assert_eq!(st, StatusCode::OK);

    // The runner ends the wait for another request: the server sends ui_resolved.
    h.runner.emit(RunnerEvent::UiRequest {
        workspace_id: wid(&ws),
        session_id: sid(&s),
        request: json!({"id": "r10"}),
    });
    // The failed forward sent r9 again to the subscribers (a client that subscribed during
    // the forward must see it). Skip that copy and the ui_resolved of r9.
    let mut saw_restore = false;
    loop {
        match a.next().await {
            ServerMsg::UiRequest { request, .. } if request["id"] == "r9" => saw_restore = true,
            ServerMsg::UiRequest { request, .. } if request["id"] == "r10" => break,
            _ => {}
        }
    }
    assert!(
        saw_restore,
        "the restored request must go to the subscribers"
    );
    h.runner.emit(RunnerEvent::SessionState {
        workspace_id: wid(&ws),
        session_id: sid(&s),
        status: SessionStatus::Stopped,
        process_alive: false,
        last_seq: 5,
    });
    loop {
        if let ServerMsg::UiResolved { request_id, .. } = a.next().await {
            assert_eq!(request_id, "r10");
            break;
        }
    }
}

#[tokio::test]
async fn slow_client_gets_a_gap_instead_of_a_flood() {
    let mut h = harness_with(ApiConfig {
        ws_queue: 3,
        ws_resync_buffer: 10,
        ..ApiConfig::default()
    })
    .await;
    let alice = h.user("alice", false).await;
    let ws = h.workspace(&alice, "team").await;
    let project = h.project(&alice, &ws, "app").await;
    let s = h
        .session(&alice, &project, json!({"mode": "checkout"}))
        .await["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let mut a = h.ws(&alice).await;
    a.subscribe(&[&format!("session:{s}")]).await;
    let event = |seq: u64| RunnerEvent::SessionEvent {
        epoch: Some("e1".to_owned()),
        workspace_id: wid(&ws),
        session_id: sid(&s),
        seq,
        event: json!({"pad": "x".repeat(2000)}),
    };
    // Flood faster than the socket can drain. The server must not grow without limit.
    for seq in 1..=2000u64 {
        h.runner.emit(event(seq));
    }
    // The client gets some events, then one `gap`, and then no more events of the session.
    let mut events = 0;
    loop {
        match a.next().await {
            ServerMsg::SessionEvent { .. } => events += 1,
            ServerMsg::Gap { session_id } => {
                assert_eq!(session_id, sid(&s));
                break;
            }
            other => panic!("unexpected {other:?}"),
        }
    }
    assert!(events < 2000, "got {events} events");
    assert!(
        a.quiet().await,
        "the server must not send more events before a resync"
    );
    // The client resyncs. The stream opens again.
    h.runner.set_resync(ResyncOutcome {
        epoch: Some("e1".to_owned()),
        events: Vec::new(),
        status: ResyncStatus::Replayed,
        last_seq: 2000,
    });
    a.send(ClientMsg::Resync {
        epoch: Some("e1".to_owned()),
        session_id: sid(&s),
        last_seq: events,
    })
    .await;
    loop {
        if let ServerMsg::ResyncResult { epoch, .. } = a.next().await {
            assert_eq!(epoch.as_deref(), Some("e1"));
            break;
        }
    }
    h.runner.emit(event(2001));
    assert!(matches!(
        a.next().await,
        ServerMsg::SessionEvent { seq: 2001, .. }
    ));
}

#[tokio::test]
async fn a_runner_gap_goes_to_the_subscribers_of_the_session() {
    let mut h = harness().await;
    let alice = h.user("alice", false).await;
    let ws = h.workspace(&alice, "team").await;
    let project = h.project(&alice, &ws, "app").await;
    let s = h
        .session(&alice, &project, json!({"mode": "checkout"}))
        .await["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let mut a = h.ws(&alice).await;
    a.subscribe(&[&format!("session:{s}")]).await;
    let mut other = h.ws(&alice).await;
    other.subscribe(&[&format!("workspace:{ws}")]).await;
    h.runner.emit(RunnerEvent::Gap {
        workspace_id: wid(&ws),
        session_id: sid(&s),
    });
    assert!(matches!(a.next().await, ServerMsg::Gap { session_id } if session_id == sid(&s)));
    assert!(other.quiet().await);
}

#[tokio::test]
async fn events_and_resync_carry_the_epoch() {
    let mut h = harness().await;
    let alice = h.user("alice", false).await;
    let ws = h.workspace(&alice, "team").await;
    let project = h.project(&alice, &ws, "app").await;
    let s = h
        .session(&alice, &project, json!({"mode": "checkout"}))
        .await["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let mut a = h.ws(&alice).await;
    a.subscribe(&[&format!("session:{s}")]).await;
    h.runner.emit(RunnerEvent::SessionEvent {
        epoch: Some("e2".to_owned()),
        workspace_id: wid(&ws),
        session_id: sid(&s),
        seq: 1,
        event: json!({}),
    });
    assert!(matches!(
        a.next().await,
        ServerMsg::SessionEvent { epoch: Some(e), seq: 1, .. } if e == "e2"
    ));
    // The resync request passes its epoch to the runner.
    a.send(ClientMsg::Resync {
        epoch: Some("e1".to_owned()),
        session_id: sid(&s),
        last_seq: 7,
    })
    .await;
    assert!(matches!(a.next().await, ServerMsg::ResyncResult { .. }));
    assert!(h.runner.calls().iter().any(|c| matches!(
        c,
        Call::Resync { since_seq: 7, epoch: Some(e), .. } if e == "e1"
    )));
}

#[tokio::test]
async fn entries_carry_the_epoch_and_the_watermark() {
    let mut h = harness().await;
    let alice = h.user("alice", false).await;
    let ws = h.workspace(&alice, "team").await;
    let project = h.project(&alice, &ws, "app").await;
    let s = h
        .session(&alice, &project, json!({"mode": "checkout"}))
        .await["id"]
        .as_str()
        .unwrap()
        .to_owned();
    h.runner.set_watermark(Some("e1"), Some(12));
    let (st, v) = h.get(&alice, &format!("/sessions/{s}/entries")).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["epoch"], "e1");
    assert_eq!(v["last_seq"], 12);
    // Without a queue from the runner the field is missing ("unknown").
    assert!(v.get("queue").is_none(), "{v}");

    // The pi queue at the watermark goes to the client (bug 8: a reload shows it).
    h.runner.set_queue(Some(perry_protocol::QueuedPrompts {
        steering: vec!["s".into()],
        follow_up: vec!["a".into(), "b".into()],
    }));
    let (st, v) = h.get(&alice, &format!("/sessions/{s}/entries")).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(
        v["queue"],
        json!({"steering": ["s"], "follow_up": ["a", "b"]})
    );
}

#[tokio::test]
async fn a_new_subscription_gets_the_open_ui_requests_once() {
    let mut h = harness().await;
    let alice = h.user("alice", false).await;
    let ws = h.workspace(&alice, "team").await;
    let project = h.project(&alice, &ws, "app").await;
    let s = h
        .session(&alice, &project, json!({"mode": "checkout"}))
        .await["id"]
        .as_str()
        .unwrap()
        .to_owned();
    // A request arrives while nobody watches.
    h.runner.emit(RunnerEvent::UiRequest {
        workspace_id: wid(&ws),
        session_id: sid(&s),
        request: json!({"id": "r1", "method": "confirm", "title": "ok?"}),
    });
    // The pump needs a moment to record it.
    tokio::time::sleep(Duration::from_millis(200)).await;
    let mut a = h.ws(&alice).await;
    a.send(ClientMsg::Subscribe {
        topics: vec![format!("session:{s}").parse().unwrap()],
    })
    .await;
    match a.next().await {
        ServerMsg::UiRequest {
            session_id,
            request,
        } => {
            assert_eq!(session_id, sid(&s));
            assert_eq!(request["id"], "r1");
            assert_eq!(request["title"], "ok?");
        }
        other => panic!("unexpected {other:?}"),
    }
    assert!(a.quiet().await);
    // A subscriber of another workspace topic gets nothing, and a resolved request is gone.
    let (st, _) = h
        .post(
            &alice,
            &format!("/sessions/{s}/ui-response"),
            json!({"request_id": "r1", "confirmed": true}),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let mut b = h.ws(&alice).await;
    b.send(ClientMsg::Subscribe {
        topics: vec![format!("session:{s}").parse().unwrap()],
    })
    .await;
    assert!(b.quiet().await);
}

#[tokio::test]
async fn delete_removes_the_session_in_the_runner_too() {
    let mut h = harness().await;
    let alice = h.user("alice", false).await;
    let ws = h.workspace(&alice, "team").await;
    let project = h.project(&alice, &ws, "app").await;
    let s = h
        .session(&alice, &project, json!({"mode": "checkout"}))
        .await["id"]
        .as_str()
        .unwrap()
        .to_owned();
    // The runner is down at the archive. The archive goes on.
    h.runner
        .fail_next_remove(RunnerError::Unavailable("down".into()));
    let (st, v) = h
        .patch(&alice, &format!("/sessions/{s}"), json!({"archived": true}))
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let (st, _) = h.delete(&alice, &format!("/sessions/{s}")).await;
    assert_eq!(st, StatusCode::OK);
    let removes = h
        .runner
        .calls()
        .iter()
        .filter(|c| matches!(c, Call::RemoveSession { .. }))
        .count();
    assert_eq!(removes, 2, "archive and delete both ask the runner");
}

#[tokio::test]
async fn workspace_hooks_run_and_delete_removes_everything() {
    let hooks = Arc::new(RecordingHooks::default());
    let mut h = harness_hooks(ApiConfig::default(), hooks.clone()).await;
    let alice = h.user("alice", false).await;
    let bob = h.user("bob", false).await;
    let ws = h.workspace(&alice, "team").await;
    h.member(&alice, &ws, &bob, "editor").await;
    let project = h.project(&alice, &ws, "app").await;
    let (st, _) = h
        .patch(
            &alice,
            &format!("/workspaces/{ws}"),
            json!({"archived": true}),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    // A second archive does not call the hook again.
    h.patch(
        &alice,
        &format!("/workspaces/{ws}"),
        json!({"archived": true}),
    )
    .await;
    h.patch(
        &alice,
        &format!("/workspaces/{ws}"),
        json!({"archived": false}),
    )
    .await;

    // The editor cannot delete. A failing hook keeps the workspace.
    let (st, _) = h.delete(&bob, &format!("/workspaces/{ws}")).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    hooks
        .fail_delete
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let (st, v) = h.delete(&alice, &format!("/workspaces/{ws}")).await;
    assert_eq!(st, StatusCode::BAD_GATEWAY);
    assert_eq!(v["code"], "workspace_cleanup_failed");
    let (st, _) = h.get(&alice, &format!("/workspaces/{ws}")).await;
    assert_eq!(st, StatusCode::OK);

    hooks
        .fail_delete
        .store(false, std::sync::atomic::Ordering::SeqCst);
    let (st, _) = h.delete(&alice, &format!("/workspaces/{ws}")).await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = h.get(&alice, &format!("/workspaces/{ws}")).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = h.get(&alice, &format!("/projects/{project}")).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    assert_eq!(
        *hooks.events.lock().unwrap(),
        [
            "created team",
            "archived team",
            "restored team",
            "deleted team"
        ]
    );
}

#[tokio::test]
async fn recreate_is_for_instance_admins() {
    let hooks = Arc::new(RecordingHooks::default());
    let mut h = harness_hooks(ApiConfig::default(), hooks.clone()).await;
    let alice = h.user("alice", false).await;
    let root = h.user("root", true).await;
    let ws = h.workspace(&alice, "team").await;
    let path = format!("/workspaces/{ws}/recreate");
    // The workspace owner is not enough.
    let (st, _) = h.post(&alice, &path, json!({})).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, v) = h.post(&root, &path, json!({})).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["slug"], "team");
    // A failing hook gives 502.
    hooks
        .fail_recreate
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let (st, v) = h.post(&root, &path, json!({})).await;
    assert_eq!(st, StatusCode::BAD_GATEWAY);
    assert_eq!(v["code"], "workspace_recreate_failed");
    // Unknown and archived workspaces.
    let (st, _) = h
        .post(
            &root,
            &format!(
                "/workspaces/{}/recreate",
                "01900000-0000-7000-8000-000000000000"
            ),
            json!({}),
        )
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    h.patch(
        &alice,
        &format!("/workspaces/{ws}"),
        json!({"archived": true}),
    )
    .await;
    let (st, _) = h.post(&root, &path, json!({})).await;
    assert_eq!(st, StatusCode::CONFLICT);
    let recreated = hooks
        .events
        .lock()
        .unwrap()
        .iter()
        .filter(|e| e.starts_with("recreate"))
        .count();
    assert_eq!(recreated, 1);
}

#[tokio::test]
async fn archive_stops_when_the_process_cannot_be_stopped() {
    let mut h = harness().await;
    let alice = h.user("alice", false).await;
    let ws = h.workspace(&alice, "team").await;
    let project = h.project(&alice, &ws, "app").await;
    let s = h
        .session(&alice, &project, json!({"mode": "worktree"}))
        .await["id"]
        .as_str()
        .unwrap()
        .to_owned();
    h.runner.fail_next_remove(RunnerError::Timeout);
    let (st, v) = h
        .patch(&alice, &format!("/sessions/{s}"), json!({"archived": true}))
        .await;
    assert_eq!(st, StatusCode::GATEWAY_TIMEOUT, "{v}");
    let (_, v) = h.get(&alice, &format!("/sessions/{s}")).await;
    assert!(v["archived_at"].is_null());
    assert!(v["worktree"]["removed_at"].is_null());
    assert!(!h.runner.calls().iter().any(|c| matches!(
        c,
        Call::Git {
            op: perry_protocol::runner::GitOp::WorktreeRemove { .. },
            ..
        }
    )));
    // The retry works.
    let (st, _) = h
        .patch(&alice, &format!("/sessions/{s}"), json!({"archived": true}))
        .await;
    assert_eq!(st, StatusCode::OK);
}

#[tokio::test]
async fn second_resync_is_refused_and_a_revoked_resync_delivers_nothing() {
    let mut h = harness().await;
    let alice = h.user("alice", false).await;
    let bob = h.user("bob", false).await;
    let ws = h.workspace(&alice, "team").await;
    h.member(&alice, &ws, &bob, "editor").await;
    let project = h.project(&alice, &ws, "app").await;
    let s = h
        .session(&alice, &project, json!({"mode": "checkout"}))
        .await["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let mut b = h.ws(&bob).await;
    h.runner.set_resync(ResyncOutcome {
        epoch: None,
        events: vec![ReplayedEvent {
            seq: 1,
            event: json!({"secret": true}),
        }],
        status: ResyncStatus::Replayed,
        last_seq: 1,
    });
    h.runner.set_resync_delay(Duration::from_millis(400));
    b.send(ClientMsg::Resync {
        epoch: None,
        session_id: sid(&s),
        last_seq: 0,
    })
    .await;
    b.send(ClientMsg::Resync {
        epoch: None,
        session_id: sid(&s),
        last_seq: 0,
    })
    .await;
    assert!(
        matches!(b.next().await, ServerMsg::Error { code, .. } if code == "resync_in_progress")
    );
    // Bob loses access while the runner call is pending.
    let (st, _) = h
        .delete(&alice, &format!("/workspaces/{ws}/members/{}", bob.id))
        .await;
    assert_eq!(st, StatusCode::OK);
    assert!(b.quiet().await);
    let _ = project;
}

fn rpc_count(h: &H, ty: &str) -> usize {
    h.runner
        .calls()
        .iter()
        .filter(|c| matches!(c, Call::Rpc { command, .. } if command["type"] == ty))
        .count()
}

#[tokio::test]
async fn create_with_client_request_id_is_idempotent() {
    let mut h = harness().await;
    let alice = h.user("alice", false).await;
    let bob = h.user("bob", false).await;
    let ws = h.workspace(&alice, "team").await;
    h.member(&alice, &ws, &bob, "editor").await;
    let project = h.project(&alice, &ws, "app").await;
    let body = json!({"mode": "worktree", "prompt": "Fix it", "thinking": "high",
                      "client_request_id": "req-1"});
    let first = h.session(&alice, &project, body.clone()).await;
    assert!(first.get("prompt_error").is_none(), "{first}");
    // The thinking level is set before the prompt. The prompt goes once.
    let calls = h.runner.calls();
    let thinking = calls
        .iter()
        .position(|c| matches!(c, Call::Rpc { command, .. } if command["type"] == "set_thinking_level" && command["level"] == "high"))
        .expect("thinking level");
    let prompt = calls
        .iter()
        .position(|c| matches!(c, Call::Rpc { command, .. } if command["type"] == "prompt"))
        .expect("prompt");
    assert!(thinking < prompt);

    // A repeat returns the same session (200) and does nothing more.
    let before = h.runner.calls().len();
    let (st, again) = h
        .post(
            &alice,
            &format!("/projects/{project}/sessions"),
            body.clone(),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{again}");
    assert_eq!(again["id"], first["id"]);
    assert_eq!(h.runner.calls().len(), before);
    assert_eq!(rpc_count(&h, "prompt"), 1);
    let (_, list) = h.get(&alice, &format!("/workspaces/{ws}/sessions")).await;
    assert_eq!(list["items"].as_array().unwrap().len(), 1);

    // The id is per user: bob makes another session with the same id.
    let other = h.session(&bob, &project, body).await;
    assert_ne!(other["id"], first["id"]);
}

#[tokio::test]
async fn parallel_creates_with_the_same_id_make_one_session() {
    let mut h = harness().await;
    let alice = h.user("alice", false).await;
    let ws = h.workspace(&alice, "team").await;
    let project = h.project(&alice, &ws, "app").await;
    let body = json!({"mode": "checkout", "client_request_id": "req-p"});
    let path = format!("/projects/{project}/sessions");
    let (a, b) = tokio::join!(
        h.post(&alice, &path, body.clone()),
        h.post(&alice, &path, body.clone())
    );
    assert!(a.0.is_success() && b.0.is_success(), "{a:?} {b:?}");
    assert_eq!(a.1["id"], b.1["id"]);
    let (_, list) = h.get(&alice, &format!("/workspaces/{ws}/sessions")).await;
    assert_eq!(list["items"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn failed_first_prompt_gives_prompt_error() {
    let mut h = harness().await;
    let alice = h.user("alice", false).await;
    let ws = h.workspace(&alice, "team").await;
    let project = h.project(&alice, &ws, "app").await;
    h.runner.set_rpc_reply(
        "prompt",
        json!({"type": "response", "success": false, "error": "no api key"}),
    );
    let v = h
        .session(
            &alice,
            &project,
            json!({"mode": "checkout", "prompt": "hi", "client_request_id": "req-e"}),
        )
        .await;
    assert!(
        v["prompt_error"].as_str().is_some_and(|e| !e.is_empty()),
        "{v}"
    );
    assert!(v["id"].is_string());
    // The session stays. A retry with the same id returns it, without a second prompt.
    let (st, again) = h
        .post(
            &alice,
            &format!("/projects/{project}/sessions"),
            json!({"mode": "checkout", "prompt": "hi", "client_request_id": "req-e"}),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(again["id"], v["id"]);
    // The retry still tells that the first prompt failed.
    assert_eq!(again["prompt_error"], v["prompt_error"]);
    assert_eq!(rpc_count(&h, "prompt"), 1);
}

#[tokio::test]
async fn client_request_id_must_not_be_empty() {
    let mut h = harness().await;
    let alice = h.user("alice", false).await;
    let ws = h.workspace(&alice, "team").await;
    let project = h.project(&alice, &ws, "app").await;
    let (st, _) = h
        .post(
            &alice,
            &format!("/projects/{project}/sessions"),
            json!({"mode": "checkout", "client_request_id": ""}),
        )
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn worktree_status_has_the_counts_and_follows_the_access_rules() {
    let mut h = harness().await;
    let alice = h.user("alice", false).await;
    let carol = h.user("carol", false).await;
    let ws = h.workspace(&alice, "team").await;
    let project = h.project(&alice, &ws, "app").await;
    let s = h
        .session(&alice, &project, json!({"mode": "worktree"}))
        .await["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let path = format!("/sessions/{s}/worktree-status");
    h.runner
        .set_git_status(perry_protocol::runner::WorktreeStatus {
            branch: "perry/x".to_owned(),
            ahead: 2,
            behind: 1,
            changed_files: 3,
        });
    let (st, v) = h.get(&alice, &path).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(
        v["status"],
        json!({"branch": "perry/x", "ahead": 2, "behind": 1, "changed_files": 3})
    );
    // The runner got the path and the base branch of the worktree.
    assert!(h.runner.calls().iter().any(|c| matches!(
        c,
        Call::Git { op: perry_protocol::runner::GitOp::Status { base_branch, .. }, .. }
            if base_branch == "main"
    )));
    // A stranger has no access.
    let (st, _) = h.get(&carol, &path).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    // A git failure (for example a missing base branch) is a conflict that the UI can show.
    h.runner.fail_next_git(RunnerError::Rejected {
        code: "git_failed".to_owned(),
        message: "unknown revision".to_owned(),
    });
    let (st, v) = h.get(&alice, &path).await;
    assert_eq!(st, StatusCode::CONFLICT, "{v}");
    assert_eq!(v["code"], "status_unavailable");
    // A checkout session has no worktree: the status is null.
    let c = h
        .session(&alice, &project, json!({"mode": "checkout"}))
        .await["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let (st, v) = h
        .get(&alice, &format!("/sessions/{c}/worktree-status"))
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert!(v["status"].is_null());
    // An archived session has no worktree anymore.
    h.patch(&alice, &format!("/sessions/{s}"), json!({"archived": true}))
        .await;
    let (st, v) = h.get(&alice, &path).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert!(v["status"].is_null());
}

#[tokio::test]
async fn the_branch_list_filters_and_follows_the_access_rules() {
    let mut h = harness().await;
    let alice = h.user("alice", false).await;
    let carol = h.user("carol", false).await;
    let ws = h.workspace(&alice, "team").await;
    let project = h.project(&alice, &ws, "app").await;
    h.runner
        .set_branches(&["main", "feature/a", "feature/b", "origin/release"]);
    let (st, v) = h
        .get(&alice, &format!("/projects/{project}/branches"))
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["items"].as_array().unwrap().len(), 4);
    let (_, v) = h
        .get(
            &alice,
            &format!("/projects/{project}/branches?q=FEAT&limit=1"),
        )
        .await;
    assert_eq!(v["items"], json!([{"name": "feature/a", "remote": false}]));
    let (_, v) = h
        .get(&alice, &format!("/projects/{project}/branches?q=rel"))
        .await;
    assert_eq!(
        v["items"],
        json!([{"name": "origin/release", "remote": true}])
    );
    // The runner gets the limit (at most 50) and the text.
    let (_, _) = h
        .get(
            &alice,
            &format!("/projects/{project}/branches?q=x&limit=999"),
        )
        .await;
    let last = h.runner.calls().into_iter().rev().find_map(|c| match c {
        Call::Git {
            op: perry_protocol::runner::GitOp::ListBranches { query, limit, .. },
            ..
        } => Some((query, limit)),
        _ => None,
    });
    assert_eq!(last, Some((Some("x".to_owned()), 50)));
    // A stranger has no access.
    let (st, _) = h
        .get(&carol, &format!("/projects/{project}/branches"))
        .await;
    assert!(
        st == StatusCode::FORBIDDEN || st == StatusCode::NOT_FOUND,
        "{st}"
    );
}

/// The bytes that the runner got for an upload, joined in order.
fn uploaded_bytes(h: &H, id: &str) -> Vec<u8> {
    use base64::Engine;
    let mut out = Vec::new();
    for c in h.runner.calls() {
        if let Call::Attachment {
            op:
                perry_protocol::runner::AttachmentOp::Put {
                    attachment_id,
                    offset,
                    data,
                    ..
                },
            ..
        } = c
            && attachment_id == id
        {
            assert_eq!(offset as usize, out.len(), "the chunks are in order");
            out.extend(
                base64::engine::general_purpose::STANDARD
                    .decode(data)
                    .unwrap(),
            );
        }
    }
    out
}

#[tokio::test]
async fn an_upload_goes_to_the_runner_in_chunks_and_a_prompt_names_it() {
    let mut h = harness().await;
    let alice = h.user("alice", false).await;
    let ws = h.workspace(&alice, "team").await;
    let project = h.project(&alice, &ws, "app").await;
    let s = h
        .session(&alice, &project, json!({"mode": "checkout"}))
        .await["id"]
        .as_str()
        .unwrap()
        .to_owned();

    // 9 MiB: three chunks of the runner.
    let data: Vec<u8> = (0..9 * 1024 * 1024u32).map(|i| (i % 251) as u8).collect();
    let (st, v) = h
        .upload(
            &alice,
            &ws,
            "name=..%2Fnotes%20v1.txt&mime=Text/Plain;%20charset=utf-8",
            data.clone(),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    assert_eq!(v["name"], "notes v1.txt");
    assert_eq!(v["mime"], "text/plain");
    assert_eq!(v["size"], data.len());
    let id = v["id"].as_str().unwrap().to_owned();
    assert_eq!(
        v["path"],
        format!("/ws/.perry/attachments/{id}/notes v1.txt")
    );
    assert_eq!(uploaded_bytes(&h, &id), data);

    // The prompt: pi gets the text and the block. The record has the same text and the file.
    let (st, v) = h
        .post(
            &alice,
            &format!("/sessions/{s}/prompt"),
            json!({"text": "read it", "behavior": "prompt", "attachments": [id, id]}),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let message = h
        .runner
        .calls()
        .into_iter()
        .rev()
        .find_map(|c| match c {
            Call::Rpc { command, .. } if command["type"] == "prompt" => {
                command["message"].as_str().map(str::to_owned)
            }
            _ => None,
        })
        .unwrap();
    assert_eq!(
        message,
        format!(
            "read it\n\nAttached files:\n- /ws/.perry/attachments/{id}/notes v1.txt (name: notes v1.txt, {} bytes, text/plain)",
            data.len()
        )
    );
    let (_, v) = h.get(&alice, &format!("/sessions/{s}/prompts")).await;
    let item = &v["items"][0];
    assert_eq!(item["text"], message);
    assert_eq!(item["attachments"][0]["id"], id);
    assert_eq!(item["attachments"][0]["name"], "notes v1.txt");
    assert_eq!(item["attachments"].as_array().unwrap().len(), 1);

    // A prompt with only a file has the block only.
    let (st, _) = h
        .post(
            &alice,
            &format!("/sessions/{s}/prompt"),
            json!({"text": "", "behavior": "prompt", "attachments": [id]}),
        )
        .await;
    assert_eq!(st, StatusCode::OK);

    // The first prompt of a new session takes files too, and the file stays after an archive.
    let (st, v) = h
        .post(
            &alice,
            &format!("/projects/{project}/sessions"),
            json!({"mode": "checkout", "prompt": "first", "attachments": [id]}),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    let s2 = v["id"].as_str().unwrap().to_owned();
    let (_, v) = h.get(&alice, &format!("/sessions/{s2}/prompts")).await;
    assert_eq!(v["items"][0]["attachments"][0]["id"], id);
    h.patch(
        &alice,
        &format!("/sessions/{s2}"),
        json!({"archived": true}),
    )
    .await;
    let (_, v) = h.get(&alice, &format!("/sessions/{s}/prompts")).await;
    assert_eq!(v["items"][0]["attachments"][0]["id"], id);
    assert!(!h.runner.calls().iter().any(|c| matches!(
        c,
        Call::Attachment {
            op: perry_protocol::runner::AttachmentOp::Remove { .. },
            ..
        }
    )));
}

#[tokio::test]
async fn upload_and_attachment_ids_are_checked() {
    let mut h = harness().await;
    let alice = h.user("alice", false).await;
    let bob = h.user("bob", false).await;
    let viewer = h.user("viewer", false).await;
    let ws = h.workspace(&alice, "team").await;
    let other_ws = h.workspace(&bob, "other").await;
    h.member(&alice, &ws, &viewer, "viewer").await;
    let project = h.project(&alice, &ws, "app").await;
    let s = h
        .session(&alice, &project, json!({"mode": "checkout"}))
        .await["id"]
        .as_str()
        .unwrap()
        .to_owned();

    // The rights: a viewer and a stranger cannot upload.
    let (st, _) = h.upload(&viewer, &ws, "name=a.txt", b"x".to_vec()).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = h.upload(&bob, &ws, "name=a.txt", b"x".to_vec()).await;
    assert!(
        st == StatusCode::FORBIDDEN || st == StatusCode::NOT_FOUND,
        "{st}"
    );
    // Bad names, bad types, no name.
    for q in ["name=", "name=..", "name=a&mime=nope", "mime=text/plain"] {
        let (st, _) = h.upload(&alice, &ws, q, b"x".to_vec()).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{q}");
    }
    // The default type, an empty file.
    let (st, v) = h.upload(&alice, &ws, "name=empty", Vec::new()).await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    assert_eq!(v["mime"], "application/octet-stream");
    assert_eq!(v["size"], 0);

    // A failed runner write removes the partial file and stores nothing.
    h.runner
        .fail_next_attachment(RunnerError::Unavailable("down".into()));
    let (st, _) = h.upload(&alice, &ws, "name=a.txt", b"x".to_vec()).await;
    assert_eq!(st, StatusCode::SERVICE_UNAVAILABLE);
    assert!(h.runner.calls().iter().any(|c| matches!(
        c,
        Call::Attachment {
            op: perry_protocol::runner::AttachmentOp::Remove { .. },
            ..
        }
    )));

    // An id from another workspace, an unknown id and too many ids.
    let (st, v) = h.upload(&bob, &other_ws, "name=b.txt", b"b".to_vec()).await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    let foreign = v["id"].as_str().unwrap().to_owned();
    let prompts_before = h.runner.calls().len();
    for attachments in [
        json!([foreign]),
        json!(["0190f4c0-7a6b-7c3d-8e2f-123456789abc"]),
        json!(["x"]),
    ] {
        let (st, v) = h
            .post(
                &alice,
                &format!("/sessions/{s}/prompt"),
                json!({"text": "t", "behavior": "prompt", "attachments": attachments}),
            )
            .await;
        assert_eq!(st, StatusCode::NOT_FOUND, "{v}");
    }
    let too_many: Vec<String> = (0..11).map(|i| format!("id{i}")).collect();
    let (st, _) = h
        .post(
            &alice,
            &format!("/sessions/{s}/prompt"),
            json!({"text": "t", "behavior": "prompt", "attachments": too_many}),
        )
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    // No prompt reached pi. A create request checks the ids before it makes anything.
    assert!(
        !h.runner.calls()[prompts_before..]
            .iter()
            .any(|c| matches!(c, Call::Rpc { .. }))
    );
    let (st, _) = h
        .post(
            &alice,
            &format!("/projects/{project}/sessions"),
            json!({"mode": "checkout", "prompt": "p", "attachments": [foreign]}),
        )
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_file_over_the_size_setting_gets_413() {
    let config = ApiConfig {
        max_attachment_bytes: 1000,
        ..ApiConfig::default()
    };
    let mut h = harness_with(config).await;
    let alice = h.user("alice", false).await;
    let ws = h.workspace(&alice, "team").await;
    let (st, v) = h.upload(&alice, &ws, "name=a", vec![1; 1000]).await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    let (st, _) = h.upload(&alice, &ws, "name=a", vec![1; 1001]).await;
    assert_eq!(st, StatusCode::PAYLOAD_TOO_LARGE);
    assert!(
        !h.runner
            .calls()
            .iter()
            .any(|c| matches!(c, Call::Attachment { op: perry_protocol::runner::AttachmentOp::Put { data, .. }, .. } if data.len() > 1400))
    );
}

#[tokio::test]
async fn a_process_that_exits_while_busy_is_continued_once() {
    let mut h = harness().await;
    let alice = h.user("alice", false).await;
    let ws = h.workspace(&alice, "team").await;
    let project = h.project(&alice, &ws, "app").await;
    let s = h
        .session(&alice, &project, json!({"mode": "checkout"}))
        .await["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let state = |status, alive| RunnerEvent::SessionState {
        workspace_id: wid(&ws),
        session_id: sid(&s),
        status,
        process_alive: alive,
        last_seq: 0,
    };
    h.runner.emit(state(SessionStatus::Running, true));
    for _ in 0..50 {
        let (_, v) = h.get(&alice, &format!("/sessions/{s}")).await;
        if v["status"] == "running" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    // The process exits (a crash): the runner reports `error` with no process.
    h.runner.emit(state(SessionStatus::Error, false));
    let mut prompts = Vec::new();
    for _ in 0..100 {
        prompts = h
            .runner
            .calls()
            .into_iter()
            .filter_map(|c| match c {
                Call::Rpc { command, .. } if command["type"] == "prompt" => {
                    command["message"].as_str().map(str::to_owned)
                }
                _ => None,
            })
            .collect();
        if !prompts.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(prompts.len(), 1, "{prompts:?}");
    assert!(
        prompts[0].contains("the agent process exited"),
        "{prompts:?}"
    );
    // The runner started the session again (the continue is a prompt to a stopped session).
    let starts = h
        .runner
        .calls()
        .iter()
        .filter(|c| matches!(c, Call::StartSession { .. }))
        .count();
    assert_eq!(starts, 2);
    // The record of the loss is in the prompts: the sender is the system user.
    let (_, v) = h.get(&alice, &format!("/sessions/{s}/prompts")).await;
    assert_eq!(v["items"][0]["display_name"], "Perry");
}

#[tokio::test]
async fn a_continue_that_pi_refuses_keeps_the_record_for_the_button() {
    let mut h = harness().await;
    let alice = h.user("alice", false).await;
    let ws = h.workspace(&alice, "team").await;
    let project = h.project(&alice, &ws, "app").await;
    let s = h
        .session(&alice, &project, json!({"mode": "checkout"}))
        .await["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let state = |status, alive| RunnerEvent::SessionState {
        workspace_id: wid(&ws),
        session_id: sid(&s),
        status,
        process_alive: alive,
        last_seq: 0,
    };
    h.runner.emit(state(SessionStatus::Running, true));
    for _ in 0..50 {
        let (_, v) = h.get(&alice, &format!("/sessions/{s}")).await;
        if v["status"] == "running" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    // The process starts again, but pi refuses the prompt.
    h.runner.set_rpc_reply(
        "prompt",
        json!({"type": "response", "command": "prompt", "success": false, "error": "refused"}),
    );
    h.runner.emit(state(SessionStatus::Error, false));
    let mut view = Value::Null;
    for _ in 0..100 {
        let (_, v) = h.get(&alice, &format!("/sessions/{s}")).await;
        if v["interruption"]["continue_state"] == "manual" {
            view = v;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(view["interruption"]["continue_state"], "manual", "{view}");
    // The runner state event of the new process must not erase the record.
    h.runner.emit(state(SessionStatus::Idle, true));
    tokio::time::sleep(Duration::from_millis(150)).await;
    let (_, v) = h.get(&alice, &format!("/sessions/{s}")).await;
    assert_eq!(v["interruption"]["continue_state"], "manual", "{v}");
}

#[tokio::test]
async fn the_image_and_the_limits_are_for_an_instance_admin() {
    let mut h = harness().await;
    let alice = h.user("alice", false).await;
    let root = h.user("root", true).await;
    let ws = h.workspace(&alice, "team").await;
    let path = format!("/workspaces/{ws}");
    // A workspace owner is not enough.
    for body in [
        json!({"image_override": "perry-workspace-dev:dev"}),
        json!({"cpus_override": "2"}),
        json!({"memory_override": "4g"}),
        json!({"name": "New", "memory_override": "4g"}),
    ] {
        let (st, v) = h.patch(&alice, &path, body).await;
        assert_eq!(st, StatusCode::FORBIDDEN, "{v}");
    }
    let (_, v) = h.get(&alice, &path).await;
    assert_eq!(v["name"], "team");
    assert!(v.get("memory_override").is_none(), "{v}");
    // An instance admin sets them.
    let (st, v) = h
        .patch(
            &root,
            &path,
            json!({"image_override": "perry-workspace-dev:dev", "cpus_override": "3.5", "memory_override": "12g"}),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["image_override"], "perry-workspace-dev:dev");
    assert_eq!(v["cpus_override"], "3.5");
    assert_eq!(v["memory_override"], "12g");
    // A field that is not in the body stays. An empty string clears the field.
    let (st, v) = h.patch(&root, &path, json!({"cpus_override": ""})).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert!(v.get("cpus_override").is_none(), "{v}");
    assert_eq!(v["memory_override"], "12g");
    assert_eq!(v["image_override"], "perry-workspace-dev:dev");
    // The owner still reads the values.
    let (_, v) = h.get(&alice, &path).await;
    assert_eq!(v["memory_override"], "12g");
}

/// WI-169: a new image must be on the host (or be pulled) before the change is saved.
#[tokio::test]
async fn an_image_that_cannot_be_had_is_refused_and_nothing_changes() {
    let hooks = Arc::new(RecordingHooks::default());
    let mut h = harness_hooks(ApiConfig::default(), hooks.clone()).await;
    let alice = h.user("alice", false).await;
    let root = h.user("root", true).await;
    let ws = h.workspace(&alice, "team").await;
    let path = format!("/workspaces/{ws}");
    let (st, v) = h
        .patch(
            &root,
            &path,
            json!({"image_override": "registry/good:1", "cpus_override": "2"}),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let (st, v) = h
        .patch(
            &root,
            &path,
            json!({"name": "Other", "image_override": "registry/missing:1", "cpus_override": "3"}),
        )
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{v}");
    assert_eq!(v["code"], "image_unavailable", "{v}");
    let msg = v["message"].as_str().unwrap_or_default();
    assert!(
        msg.contains("registry/missing:1") && msg.contains("pull access denied"),
        "{v}"
    );
    let (_, v) = h.get(&root, &path).await;
    assert_eq!(v["name"], "team");
    assert_eq!(v["image_override"], "registry/good:1");
    assert_eq!(v["cpus_override"], "2");
    // The same image again, or a clear, needs no check.
    let checks = |hooks: &RecordingHooks| {
        hooks
            .events
            .lock()
            .unwrap()
            .iter()
            .filter(|e| e.starts_with("check_image"))
            .count()
    };
    let before = checks(&hooks);
    for body in [
        json!({"image_override": "registry/good:1"}),
        json!({"image_override": ""}),
    ] {
        let (st, v) = h.patch(&root, &path, body).await;
        assert_eq!(st, StatusCode::OK, "{v}");
    }
    assert_eq!(checks(&hooks), before);
    // An owner sets `runner_image`: the image must be on the host, and it is not pulled.
    let (st, v) = h
        .patch(&alice, &path, json!({"runner_image": "registry/missing:2"}))
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{v}");
    let (st, v) = h
        .patch(&alice, &path, json!({"runner_image": " registry/good:2 "}))
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    // The saved value is the checked value.
    assert_eq!(v["runner_image"], "registry/good:2", "{v}");
    // Only spaces clear the value.
    let (st, v) = h.patch(&alice, &path, json!({"runner_image": "  "})).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert!(v.get("runner_image").is_none_or(Value::is_null), "{v}");
    let events = hooks.events.lock().unwrap().clone();
    assert!(
        events.contains(&"check_image registry/missing:2 pull=false".to_owned())
            && events.contains(&"check_image registry/missing:1 pull=true".to_owned()),
        "{events:?}"
    );
}

#[tokio::test]
async fn bad_limits_and_images_are_refused() {
    let mut h = harness().await;
    let alice = h.user("alice", false).await;
    let root = h.user("root", true).await;
    let ws = h.workspace(&alice, "team").await;
    let path = format!("/workspaces/{ws}");
    for body in [
        json!({"cpus_override": "0"}),
        json!({"cpus_override": "-1"}),
        json!({"cpus_override": "many"}),
        json!({"cpus_override": "NaN"}),
        json!({"memory_override": "lots"}),
        json!({"memory_override": "1m"}),
        json!({"image_override": "a b"}),
    ] {
        let (st, v) = h.patch(&root, &path, body.clone()).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{body}: {v}");
    }
    let (_, v) = h.get(&root, &path).await;
    assert!(v.get("cpus_override").is_none() && v.get("memory_override").is_none());
}

/// The entries are read in pages (WI-136): the server asks the runner for a page, passes
/// `before`, and tells the client whether the answer is a page.
#[tokio::test]
async fn entries_are_read_in_pages_and_an_old_runner_still_works() {
    let mut h = harness().await;
    let alice = h.user("alice", false).await;
    let ws = h.workspace(&alice, "team").await;
    let project = h.project(&alice, &ws, "app").await;
    let s = h
        .session(&alice, &project, json!({"mode": "checkout"}))
        .await["id"]
        .as_str()
        .unwrap()
        .to_owned();
    // A runner that pages.
    h.runner.set_rpc_reply(
        "get_entries",
        json!({"success": true, "data": {"entries": [{"id": "e5"}, {"id": "e6"}],
            "cursor": null, "paged": true, "next_before": "e5"}}),
    );
    // A request without `paged` is the old one: all entries, no page keys.
    let (st, _) = h.get(&alice, &format!("/sessions/{s}/entries")).await;
    assert_eq!(st, StatusCode::OK);
    assert!(
        h.runner
            .calls()
            .iter()
            .all(|c| !matches!(c, Call::Rpc { command, .. }
            if command.get("perry_page_bytes").is_some()))
    );
    let (st, v) = h
        .get(&alice, &format!("/sessions/{s}/entries?paged=true"))
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["paged"], true);
    assert_eq!(v["next_before"], "e5");
    let (st, v) = h
        .get(&alice, &format!("/sessions/{s}/entries?before=e5"))
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let calls = h.runner.calls();
    let commands: Vec<_> = calls
        .iter()
        .filter_map(|c| match c {
            Call::Rpc { command, .. } if command["type"] == "get_entries" => Some(command),
            _ => None,
        })
        .collect();
    assert_eq!(commands.len(), 3);
    assert_eq!(commands[1]["perry_page_bytes"], 4 * 1024 * 1024);
    assert!(commands[1].get("before").is_none());
    assert_eq!(commands[2]["before"], "e5");
    // `since` is the old way and asks for no page.
    let (st, _) = h
        .get(&alice, &format!("/sessions/{s}/entries?since=e6"))
        .await;
    assert_eq!(st, StatusCode::OK);
    let calls = h.runner.calls();
    let last = calls
        .iter()
        .rev()
        .find_map(|c| match c {
            Call::Rpc { command, .. } if command["type"] == "get_entries" => Some(command),
            _ => None,
        })
        .unwrap();
    assert!(last.get("perry_page_bytes").is_none());

    // A runner from before the paging ignores the keys and sends all entries. The answer has
    // no `paged` flag, so the client knows that it is complete.
    h.runner.set_rpc_reply(
        "get_entries",
        json!({"success": true, "data": {"entries": [{"id": "e1"}], "cursor": "c"}}),
    );
    let (st, v) = h
        .get(&alice, &format!("/sessions/{s}/entries?paged=true"))
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert!(v.get("paged").is_none(), "{v}");
    assert!(v.get("next_before").is_none(), "{v}");
}

/// A lost link is not a timeout (WI-136).
#[tokio::test]
async fn a_lost_runner_link_gives_its_own_error() {
    let mut h = harness().await;
    let alice = h.user("alice", false).await;
    let ws = h.workspace(&alice, "team").await;
    let project = h.project(&alice, &ws, "app").await;
    let s = h
        .session(&alice, &project, json!({"mode": "checkout"}))
        .await["id"]
        .as_str()
        .unwrap()
        .to_owned();
    h.runner.fail_next_rpc(RunnerError::Disconnected);
    let (st, v) = h.get(&alice, &format!("/sessions/{s}/entries")).await;
    assert_eq!(st, StatusCode::BAD_GATEWAY, "{v}");
    assert_eq!(v["code"], "runner_disconnected");
    h.runner.fail_next_rpc(RunnerError::Timeout);
    let (st, v) = h.get(&alice, &format!("/sessions/{s}/entries")).await;
    assert_eq!(st, StatusCode::GATEWAY_TIMEOUT, "{v}");
    assert_eq!(v["code"], "runner_timeout");
}
