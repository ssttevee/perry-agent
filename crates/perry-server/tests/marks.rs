//! Tests of the session marks (WI-030, design v2 section 4.4): the REST endpoints, the
//! per-user WebSocket event and the `activity_rev` rules.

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
use perry_protocol::client_ws::{ClientMsg, ServerMsg};
use perry_protocol::{SessionId, SessionStatus, WorkspaceId};
use perry_server::api::fake::FakeRunner;
use perry_server::api::runner::RunnerEvent;
use perry_server::api::{ApiConfig, AppState, router};
use perry_server::db::{Db, OidcLogin, SecretsKey};
use perry_server::identity::{AuthMethod, AuthenticatedUser};
use serde_json::{Value, json};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};
use tower::ServiceExt;

async fn test_auth(mut req: Request, next: Next) -> Response {
    let user = req
        .headers()
        .get("x-test-user")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    if let Some(user_id) = user {
        req.extensions_mut().insert(AuthenticatedUser {
            user_id,
            is_admin: false,
            method: AuthMethod::Dev,
        });
    }
    next.run(req).await
}

struct H {
    db: Db,
    runner: Arc<FakeRunner>,
    app: Router,
    addr: SocketAddr,
}

async fn harness() -> H {
    let db = Db::open_memory(SecretsKey::from_slice(&[7u8; 32]).unwrap())
        .await
        .unwrap();
    db.migrate().await.unwrap();
    let runner = Arc::new(FakeRunner::new());
    let state = AppState::new(db.clone(), runner.clone(), &ApiConfig::default());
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
    }
}

impl H {
    async fn user(&self, name: &str) -> String {
        self.db
            .upsert_user_from_oidc(OidcLogin {
                issuer: "test".to_owned(),
                sub: name.to_owned(),
                email: Some(format!("{name}@example.test")),
                display_name: Some(name.to_owned()),
                is_admin: false,
            })
            .await
            .unwrap()
            .id
    }

    async fn call(
        &self,
        who: Option<&str>,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let mut req = Request::builder()
            .method(method)
            .uri(format!("/api/v1{path}"));
        if let Some(id) = who {
            req = req.header("x-test-user", id);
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
        let value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (status, value)
    }

    async fn get(&self, who: &str, path: &str) -> (StatusCode, Value) {
        self.call(Some(who), Method::GET, path, None).await
    }
    async fn post(&self, who: &str, path: &str, body: Value) -> (StatusCode, Value) {
        self.call(Some(who), Method::POST, path, Some(body)).await
    }
    async fn put(&self, who: &str, path: &str, body: Value) -> (StatusCode, Value) {
        self.call(Some(who), Method::PUT, path, Some(body)).await
    }

    /// A workspace with an owner, a project and one session.
    async fn setup(&self, owner: &str) -> (String, String) {
        let (st, v) = self
            .post(
                owner,
                "/workspaces",
                json!({"slug": "team", "name": "team"}),
            )
            .await;
        assert_eq!(st, StatusCode::CREATED, "{v}");
        let ws = v["id"].as_str().unwrap().to_owned();
        let (st, v) = self
            .post(
                owner,
                &format!("/workspaces/{ws}/projects"),
                json!({"slug": "app", "name": "app"}),
            )
            .await;
        assert_eq!(st, StatusCode::CREATED, "{v}");
        let project = v["id"].as_str().unwrap().to_owned();
        let (st, v) = self
            .post(
                owner,
                &format!("/projects/{project}/sessions"),
                json!({"mode": "checkout"}),
            )
            .await;
        assert_eq!(st, StatusCode::CREATED, "{v}");
        (ws, v["id"].as_str().unwrap().to_owned())
    }

    async fn add_member(&self, owner: &str, ws: &str, who: &str, role: &str) {
        let (st, v) = self
            .post(
                owner,
                &format!("/workspaces/{ws}/members"),
                json!({"user_id": who, "role": role}),
            )
            .await;
        assert_eq!(st, StatusCode::CREATED, "{v}");
    }

    async fn rev(&self, owner: &str, s: &str) -> u64 {
        let (st, v) = self.get(owner, &format!("/sessions/{s}")).await;
        assert_eq!(st, StatusCode::OK, "{v}");
        v["activity_rev"].as_u64().unwrap()
    }

    async fn ws(&self, who: &str) -> Ws {
        let mut req = format!("ws://{}/api/v1/ws", self.addr)
            .into_client_request()
            .unwrap();
        req.headers_mut()
            .insert("x-test-user", who.parse().unwrap());
        let (stream, _) = tokio_tungstenite::connect_async(req).await.unwrap();
        Ws(stream)
    }

    /// Emit a runner event and wait until the server pump has handled it.
    async fn emit(&self, event: RunnerEvent) {
        self.runner.emit(event);
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
}

struct Ws(WebSocketStream<MaybeTlsStream<TcpStream>>);

impl Ws {
    async fn subscribe(&mut self, topic: &str) {
        let msg = ClientMsg::Subscribe {
            topics: vec![topic.parse().unwrap()],
        };
        self.0
            .send(Message::Text(serde_json::to_string(&msg).unwrap().into()))
            .await
            .unwrap();
        let ping = serde_json::to_string(&ClientMsg::Ping).unwrap();
        self.0.send(Message::Text(ping.into())).await.unwrap();
        assert!(matches!(self.next().await, ServerMsg::Pong));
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

    async fn quiet(&mut self) -> bool {
        tokio::time::timeout(Duration::from_millis(250), self.0.next())
            .await
            .is_err()
    }
}

fn wid(s: &str) -> WorkspaceId {
    s.parse().unwrap()
}
fn sid(s: &str) -> SessionId {
    s.parse().unwrap()
}

#[tokio::test]
async fn marks_need_the_view_right_and_stay_per_user() {
    let h = harness().await;
    let alice = h.user("alice").await;
    let bob = h.user("bob").await;
    let carol = h.user("carol").await;
    let (ws, s) = h.setup(&alice).await;
    h.add_member(&alice, &ws, &bob, "viewer").await;

    // No login: 401. A stranger: 404 for both calls.
    let (st, _) = h
        .call(
            None,
            Method::GET,
            &format!("/workspaces/{ws}/session-marks"),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    let (st, _) = h
        .get(&carol, &format!("/workspaces/{ws}/session-marks"))
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = h
        .put(
            &carol,
            &format!("/sessions/{s}/marks"),
            json!({"seen": true}),
        )
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // Nothing yet.
    let (st, v) = h
        .get(&alice, &format!("/workspaces/{ws}/session-marks"))
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v, json!({"items": []}));

    // Alice settles. A viewer can change the marks too.
    let (st, v) = h
        .put(
            &alice,
            &format!("/sessions/{s}/marks"),
            json!({"settled": true}),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["session_id"], s);
    assert_eq!(v["settled_rev"], 0);
    assert!(v["settled_at"].is_string());
    let (st, v) = h
        .put(&bob, &format!("/sessions/{s}/marks"), json!({"seen": true}))
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");

    // Bob does not see the settle of Alice, and Alice does not see the seen of Bob.
    let (_, a) = h
        .get(&alice, &format!("/workspaces/{ws}/session-marks"))
        .await;
    let (_, b) = h
        .get(&bob, &format!("/workspaces/{ws}/session-marks"))
        .await;
    assert_eq!(a["items"].as_array().unwrap().len(), 1);
    assert_eq!(a["items"][0]["settled_rev"], 0);
    assert!(a["items"][0].get("seen_rev").is_none());
    assert_eq!(b["items"].as_array().unwrap().len(), 1);
    assert!(b["items"][0].get("settled_rev").is_none());
    assert_eq!(b["items"][0]["seen_rev"], 0);

    // Unsettle clears the settle and sets `unsettled_at`. Other fields stay.
    let (st, v) = h
        .put(
            &alice,
            &format!("/sessions/{s}/marks"),
            json!({"settled": false}),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert!(v.get("settled_rev").is_none() && v.get("settled_at").is_none());
    assert!(v["unsettled_at"].is_string());
    // `seen: false` clears the seen state.
    h.put(
        &alice,
        &format!("/sessions/{s}/marks"),
        json!({"seen": true}),
    )
    .await;
    let (_, v) = h
        .put(
            &alice,
            &format!("/sessions/{s}/marks"),
            json!({"seen": false}),
        )
        .await;
    assert!(v.get("seen_rev").is_none());
    assert!(v["unsettled_at"].is_string());
    // An unknown session is 404.
    let (st, _) = h
        .put(
            &alice,
            "/sessions/00000000-0000-7000-8000-000000000000/marks",
            json!({"seen": true}),
        )
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn the_marks_event_goes_only_to_the_same_user() {
    let h = harness().await;
    let alice = h.user("alice").await;
    let bob = h.user("bob").await;
    let (ws, s) = h.setup(&alice).await;
    h.add_member(&alice, &ws, &bob, "editor").await;
    let topic = format!("workspace:{ws}");
    let mut a1 = h.ws(&alice).await;
    let mut a2 = h.ws(&alice).await;
    let mut b = h.ws(&bob).await;
    for w in [&mut a1, &mut a2, &mut b] {
        w.subscribe(&topic).await;
    }
    let (st, _) = h
        .put(
            &alice,
            &format!("/sessions/{s}/marks"),
            json!({"settled": true}),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    for w in [&mut a1, &mut a2] {
        match w.next().await {
            ServerMsg::SessionMarks { marks } => {
                assert_eq!(marks.session_id, sid(&s));
                assert_eq!(marks.settled_rev, Some(0));
            }
            other => panic!("unexpected {other:?}"),
        }
    }
    assert!(b.quiet().await);
}

#[tokio::test]
async fn activity_rev_changes_only_for_meaningful_activity() {
    let h = harness().await;
    let alice = h.user("alice").await;
    let (ws, s) = h.setup(&alice).await;
    assert_eq!(h.rev(&alice, &s).await, 0);

    // A recorded prompt.
    let (st, v) = h
        .post(
            &alice,
            &format!("/sessions/{s}/prompt"),
            json!({"text": "hello", "behavior": "prompt"}),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(h.rev(&alice, &s).await, 1);
    let (_, v) = h.get(&alice, &format!("/sessions/{s}")).await;
    assert!(v["last_prompt_at"].is_string());

    // Not: a tool event, an idle stop, a run start and usage.
    h.emit(RunnerEvent::SessionEvent {
        workspace_id: wid(&ws),
        session_id: sid(&s),
        epoch: None,
        seq: 1,
        event: json!({"type": "tool_execution_start"}),
    })
    .await;
    for status in [
        SessionStatus::Running,
        SessionStatus::Idle,
        SessionStatus::Stopped,
    ] {
        h.emit(RunnerEvent::SessionState {
            workspace_id: wid(&ws),
            session_id: sid(&s),
            status,
            process_alive: true,
            last_seq: 1,
        })
        .await;
    }
    h.db.add_session_usage(&s, 0.1, 10, 10).await.unwrap();
    assert_eq!(h.rev(&alice, &s).await, 1);

    // The end of a run.
    h.emit(RunnerEvent::SessionEvent {
        workspace_id: wid(&ws),
        session_id: sid(&s),
        epoch: None,
        seq: 2,
        event: json!({"type": "agent_end"}),
    })
    .await;
    assert_eq!(h.rev(&alice, &s).await, 2);
    let (_, v) = h.get(&alice, &format!("/sessions/{s}")).await;
    assert!(v["last_run_ended_at"].is_string());

    // The start of a UI request. The same request again does not count.
    let request = json!({"id": "r1", "method": "confirm", "title": "ok?"});
    for _ in 0..2 {
        h.emit(RunnerEvent::UiRequest {
            workspace_id: wid(&ws),
            session_id: sid(&s),
            request: request.clone(),
        })
        .await;
    }
    assert_eq!(h.rev(&alice, &s).await, 3);

    // The change to `error`, once. A second `error` is no change. The session is idle first: a
    // busy session whose process ends is stopped and continued (WI-112), not `error`.
    h.emit(RunnerEvent::SessionState {
        workspace_id: wid(&ws),
        session_id: sid(&s),
        status: SessionStatus::Idle,
        process_alive: true,
        last_seq: 2,
    })
    .await;
    for _ in 0..2 {
        h.emit(RunnerEvent::SessionState {
            workspace_id: wid(&ws),
            session_id: sid(&s),
            status: SessionStatus::Error,
            process_alive: false,
            last_seq: 2,
        })
        .await;
    }
    assert_eq!(h.rev(&alice, &s).await, 4);
}

#[tokio::test]
async fn a_settle_during_a_run_does_not_hold_when_the_run_ends() {
    let h = harness().await;
    let alice = h.user("alice").await;
    let (ws, s) = h.setup(&alice).await;
    h.emit(RunnerEvent::SessionState {
        workspace_id: wid(&ws),
        session_id: sid(&s),
        status: SessionStatus::Running,
        process_alive: true,
        last_seq: 1,
    })
    .await;
    let (_, marks) = h
        .put(
            &alice,
            &format!("/sessions/{s}/marks"),
            json!({"settled": true}),
        )
        .await;
    assert_eq!(marks["settled_rev"], 0);
    h.emit(RunnerEvent::SessionEvent {
        workspace_id: wid(&ws),
        session_id: sid(&s),
        epoch: None,
        seq: 2,
        event: json!({"type": "agent_end"}),
    })
    .await;
    // `settled_rev` (0) is now below `activity_rev` (1): the session is not settled.
    let rev = h.rev(&alice, &s).await;
    let (_, v) = h
        .get(&alice, &format!("/workspaces/{ws}/session-marks"))
        .await;
    assert!(rev > v["items"][0]["settled_rev"].as_u64().unwrap());
}

#[tokio::test]
async fn a_recorded_prompt_reaches_the_subscribers() {
    let h = harness().await;
    let alice = h.user("alice").await;
    let (ws, s) = h.setup(&alice).await;
    let mut a = h.ws(&alice).await;
    a.subscribe(&format!("workspace:{ws}")).await;
    let (st, _) = h
        .post(
            &alice,
            &format!("/sessions/{s}/prompt"),
            json!({"text": "hi", "behavior": "prompt"}),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    match a.next().await {
        ServerMsg::SessionUpdated { session } => assert_eq!(session.activity_rev, 1),
        other => panic!("unexpected {other:?}"),
    }
}

#[tokio::test]
async fn a_runner_event_cannot_change_a_session_of_another_workspace() {
    let h = harness().await;
    let alice = h.user("alice").await;
    let (_ws, s) = h.setup(&alice).await;
    let (st, v) = h
        .post(
            &alice,
            "/workspaces",
            json!({"slug": "other", "name": "other"}),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    let other = v["id"].as_str().unwrap().to_owned();
    h.emit(RunnerEvent::SessionEvent {
        workspace_id: wid(&other),
        session_id: sid(&s),
        epoch: None,
        seq: 1,
        event: json!({"type": "agent_end"}),
    })
    .await;
    assert_eq!(h.rev(&alice, &s).await, 0);
}

#[tokio::test]
async fn the_marks_version_rises_with_each_change_for_each_user() {
    let h = harness().await;
    let alice = h.user("alice").await;
    let bob = h.user("bob").await;
    let (ws, s) = h.setup(&alice).await;
    h.add_member(&alice, &ws, &bob, "viewer").await;
    let path = format!("/sessions/{s}/marks");

    let (_, v) = h.put(&alice, &path, json!({"settled": true})).await;
    assert_eq!(v["version"], 1, "{v}");
    let (_, v) = h.put(&alice, &path, json!({"seen": true})).await;
    assert_eq!(v["version"], 2, "{v}");
    let (_, v) = h.put(&alice, &path, json!({"settled": false})).await;
    assert_eq!(v["version"], 3, "{v}");
    // Bob has his own counter.
    let (_, v) = h.put(&bob, &path, json!({"seen": true})).await;
    assert_eq!(v["version"], 1, "{v}");
    // The list has the version too.
    let (_, list) = h
        .get(&alice, &format!("/workspaces/{ws}/session-marks"))
        .await;
    assert_eq!(list["items"][0]["version"], 3, "{list}");

    // Parallel changes get different versions: no value is used twice.
    let (a, b) = tokio::join!(
        h.put(&alice, &path, json!({"seen": false})),
        h.put(&alice, &path, json!({"seen": true})),
    );
    let mut versions = [a.1["version"].as_u64(), b.1["version"].as_u64()];
    versions.sort();
    assert_eq!(versions, [Some(4), Some(5)]);
}

#[tokio::test]
async fn stats_event_records_usage_of_the_session() {
    let h = harness().await;
    let alice = h.user("alice").await;
    let (ws, s) = h.setup(&alice).await;
    let stats = |input: u64, output: u64, cost: f64| {
        json!({"type": "stats", "tokens": {"input": input, "output": output,
            "cache_read": 100, "cache_write": 10, "total": input + output + 110}, "cost": cost})
    };
    let send = |workspace: WorkspaceId, seq: u64, event: Value| RunnerEvent::SessionEvent {
        workspace_id: workspace,
        session_id: sid(&s),
        epoch: None,
        seq,
        event,
    };
    let activity = h.rev(&alice, &s).await;
    h.emit(send(wid(&ws), 1, stats(2, 20, 0.5))).await;
    let (_, v) = h.get(&alice, &format!("/sessions/{s}")).await;
    assert_eq!(v["tokens_in"], 112);
    assert_eq!(v["tokens_out"], 20);
    assert_eq!(v["cost_usd"], 0.5);
    assert_eq!(h.rev(&alice, &s).await, activity);
    let rev = v["rev"].as_u64().unwrap();

    // A replay of the same totals changes nothing.
    h.emit(send(wid(&ws), 2, stats(2, 20, 0.5))).await;
    let (_, v) = h.get(&alice, &format!("/sessions/{s}")).await;
    assert_eq!(v["tokens_in"], 112);
    assert_eq!(v["rev"].as_u64().unwrap(), rev);

    // A later turn sets the new totals. A snapshot of zeros does not erase them.
    h.emit(send(wid(&ws), 3, stats(5, 30, 0.75))).await;
    h.emit(send(wid(&ws), 4, json!({"type": "stats", "cost": 0.0})))
        .await;
    let (_, v) = h.get(&alice, &format!("/sessions/{s}")).await;
    assert_eq!(v["tokens_in"], 115);
    assert_eq!(v["tokens_out"], 30);
    assert_eq!(v["cost_usd"], 0.75);

    // The list shows the same values.
    let (_, list) = h.get(&alice, &format!("/workspaces/{ws}/sessions")).await;
    let row = list["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["id"] == s.as_str())
        .unwrap();
    assert_eq!(row["tokens_out"], 30);

    // An event of the runner of another workspace is ignored.
    h.emit(send(
        wid(&uuid::Uuid::now_v7().to_string()),
        5,
        stats(900, 900, 9.0),
    ))
    .await;
    let (_, v) = h.get(&alice, &format!("/sessions/{s}")).await;
    assert_eq!(v["tokens_out"], 30);
}
