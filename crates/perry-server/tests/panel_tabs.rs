//! The shared panel tabs of a session (WI-097): REST, the event and the terminal rules.

#![allow(dead_code)]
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

use perry_protocol::{TerminalExitReason, TerminalId, WorkspaceId};
use perry_server::api::fake::{Call, FakeRunner};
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

#[derive(Clone)]
struct U {
    id: String,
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
    async fn user(&self, name: &str) -> U {
        let row = self
            .db
            .upsert_user_from_oidc(OidcLogin {
                issuer: "test".to_owned(),
                sub: name.to_owned(),
                email: Some(format!("{name}@example.test")),
                display_name: Some(name.to_owned()),
                is_admin: false,
            })
            .await
            .unwrap();
        U { id: row.id }
    }

    async fn call(
        &self,
        who: &U,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let mut req = Request::builder()
            .method(method)
            .uri(format!("/api/v1{path}"))
            .header("x-test-user", &who.id);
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

    async fn get(&self, who: &U, path: &str) -> (StatusCode, Value) {
        self.call(who, Method::GET, path, None).await
    }
    async fn post(&self, who: &U, path: &str, body: Value) -> (StatusCode, Value) {
        self.call(who, Method::POST, path, Some(body)).await
    }
    async fn patch(&self, who: &U, path: &str, body: Value) -> (StatusCode, Value) {
        self.call(who, Method::PATCH, path, Some(body)).await
    }
    async fn delete(&self, who: &U, path: &str) -> (StatusCode, Value) {
        self.call(who, Method::DELETE, path, None).await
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

    async fn quiet(&mut self) -> bool {
        tokio::time::timeout(Duration::from_millis(250), self.0.next())
            .await
            .is_err()
    }

    /// Send a message and wait until the server has handled it (a pong comes after).
    async fn sync(&mut self, msg: ClientMsg) {
        self.send(msg).await;
        self.send(ClientMsg::Ping).await;
        match self.next().await {
            ServerMsg::Pong => {}
            other => panic!("unexpected message: {other:?}"),
        }
    }

    async fn subscribe(&mut self, id: &str) {
        self.sync(ClientMsg::Subscribe {
            topics: vec![format!("terminal:{id}").parse().unwrap()],
        })
        .await;
    }

    async fn unsubscribe(&mut self, id: &str) {
        self.sync(ClientMsg::Unsubscribe {
            topics: vec![format!("terminal:{id}").parse().unwrap()],
        })
        .await;
    }
}

/// A workspace with an owner, an editor and a viewer, and one session.
struct World {
    h: H,
    owner: U,
    editor: U,
    viewer: U,
    stranger: U,
    ws: String,
    session: String,
    cwd: String,
}

async fn world() -> World {
    let h = harness().await;
    let owner = h.user("owner").await;
    let editor = h.user("editor").await;
    let viewer = h.user("viewer").await;
    let stranger = h.user("stranger").await;
    let (st, v) = h
        .post(
            &owner,
            "/workspaces",
            json!({"slug": "team", "name": "team"}),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    let ws = v["id"].as_str().unwrap().to_owned();
    for (who, role) in [(&editor, "editor"), (&viewer, "viewer")] {
        let (st, v) = h
            .post(
                &owner,
                &format!("/workspaces/{ws}/members"),
                json!({"user_id": who.id, "role": role}),
            )
            .await;
        assert_eq!(st, StatusCode::CREATED, "{v}");
    }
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
    let cwd = v["cwd"].as_str().unwrap().to_owned();
    World {
        h,
        owner,
        editor,
        viewer,
        stranger,
        ws,
        session,
        cwd,
    }
}

impl World {
    async fn terminal(&self) -> String {
        let (st, v) = self
            .h
            .post(
                &self.editor,
                &format!("/sessions/{}/terminals", self.session),
                json!({"cols": 80, "rows": 24}),
            )
            .await;
        assert_eq!(st, StatusCode::OK, "{v}");
        v["id"].as_str().unwrap().to_owned()
    }

    fn wid(&self) -> WorkspaceId {
        self.ws.parse().unwrap()
    }

    #[allow(dead_code)]
    fn output(&self, id: &str, offset: u64, data: &[u8]) {
        self.h.runner.emit(RunnerEvent::TerminalOutput {
            workspace_id: self.wid(),
            terminal_id: id.parse().unwrap(),
            offset,
            data: data.to_vec(),
        });
    }

    #[allow(dead_code)]
    fn count(&self, pred: impl Fn(&Call) -> bool) -> usize {
        self.h.runner.calls().iter().filter(|c| pred(c)).count()
    }
}

fn tid(s: &str) -> TerminalId {
    s.parse().unwrap()
}

fn put_body(tabs: Value, rev: u64) -> Value {
    json!({"tabs": tabs, "rev": rev})
}

impl World {
    fn path(&self) -> String {
        format!("/sessions/{}/panel-tabs", self.session)
    }

    async fn put_tabs(&self, who: &U, tabs: Value, rev: u64) -> (StatusCode, Value) {
        self.h
            .call(who, Method::PUT, &self.path(), Some(put_body(tabs, rev)))
            .await
    }

    async fn ws_on_session(&self, who: &U) -> Ws {
        let mut ws = self.h.ws(who).await;
        ws.sync(ClientMsg::Subscribe {
            topics: vec![
                format!("workspace:{}", self.ws).parse().unwrap(),
                format!("session:{}", self.session).parse().unwrap(),
            ],
        })
        .await;
        ws
    }

    /// Wait until the stored list has the revision `rev`.
    async fn until_rev(&self, rev: u64) -> Value {
        for _ in 0..40 {
            let (_, v) = self.h.get(&self.owner, &self.path()).await;
            if v["rev"] == rev {
                return v;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("the list did not reach revision {rev}");
    }

    fn exit(&self, id: &str, reason: TerminalExitReason) {
        self.h.runner.emit(RunnerEvent::TerminalExited {
            workspace_id: self.wid(),
            terminal_id: tid(id),
            code: Some(0),
            reason,
        });
    }
}

#[tokio::test]
async fn get_put_and_conflict() {
    let w = world().await;
    let (st, v) = w.h.get(&w.viewer, &w.path()).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v, json!({"tabs": [], "rev": 0}));

    let tabs = json!([{"kind": "files"}, {"kind": "file", "id": "a.rs"}]);
    let (st, v) = w.put_tabs(&w.editor, tabs.clone(), 0).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v, json!({"tabs": tabs, "rev": 1}));
    // A viewer can change the list too: a helper sees and edits the same tabs.
    let more = json!([{"kind": "files"}]);
    let (st, v) = w.put_tabs(&w.viewer, more.clone(), 1).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["rev"], 2);

    // A write with an old revision gets 409 and the current list.
    let (st, v) = w.put_tabs(&w.editor, tabs.clone(), 1).await;
    assert_eq!(st, StatusCode::CONFLICT);
    assert_eq!(v, json!({"tabs": more, "rev": 2}));
    // A write of the same list changes nothing.
    let (st, v) = w.put_tabs(&w.editor, more.clone(), 2).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v["rev"], 2);
    // A copy of a tab is dropped.
    let (_, v) = w
        .put_tabs(
            &w.editor,
            json!([{"kind": "files"}, {"kind": "file", "id": "b"}, {"kind": "file", "id": "b"}]),
            2,
        )
        .await;
    assert_eq!(v["tabs"].as_array().unwrap().len(), 2);
    // A bad body is refused.
    let (st, _) = w
        .put_tabs(&w.editor, json!([{"kind": "file", "id": ""}]), 3)
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = w.put_tabs(&w.editor, json!([{"kind": "nope"}]), 3).await;
    assert!(st.is_client_error());
}

#[tokio::test]
async fn a_stranger_has_no_access() {
    let w = world().await;
    let (st, _) = w.h.get(&w.stranger, &w.path()).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = w.put_tabs(&w.stranger, json!([]), 0).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn the_event_goes_to_all_members_and_to_no_other_user() {
    let w = world().await;
    let mut owner = w.ws_on_session(&w.owner).await;
    let mut viewer = w.ws_on_session(&w.viewer).await;
    let mut stranger = w.h.ws(&w.stranger).await;
    stranger
        .send(ClientMsg::Subscribe {
            topics: vec![format!("session:{}", w.session).parse().unwrap()],
        })
        .await;
    assert!(matches!(
        stranger.next().await,
        ServerMsg::Error { ref code, .. } if code == "not_found"
    ));
    // A client that is not subscribed gets nothing.
    let mut idle = w.h.ws(&w.editor).await;
    idle.sync(ClientMsg::Ping).await;

    let tabs = json!([{"kind": "files"}]);
    let (st, _) = w.put_tabs(&w.editor, tabs.clone(), 0).await;
    assert_eq!(st, StatusCode::OK);
    for client in [&mut owner, &mut viewer] {
        match client.next().await {
            ServerMsg::PanelTabs {
                session_id,
                tabs: got,
                rev,
            } => {
                assert_eq!(session_id.to_string(), w.session);
                assert_eq!(serde_json::to_value(&got).unwrap(), tabs);
                assert_eq!(rev, 1);
            }
            other => panic!("{other:?}"),
        }
    }
    assert!(stranger.quiet().await);
    // A write that changes nothing sends no event, and neither does a conflict.
    w.put_tabs(&w.editor, tabs.clone(), 1).await;
    w.put_tabs(&w.editor, json!([]), 0).await;
    assert!(owner.quiet().await);
}

#[tokio::test]
async fn an_exit_or_a_close_removes_the_terminal_tab_once() {
    let w = world().await;
    let (a, b) = (w.terminal().await, w.terminal().await);
    let tabs = json!([
        {"kind": "files"},
        {"kind": "terminal", "id": a},
        {"kind": "terminal", "id": b}
    ]);
    let (st, v) = w.put_tabs(&w.editor, tabs, 0).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["tabs"].as_array().unwrap().len(), 3);
    let mut owner = w.ws_on_session(&w.owner).await;

    // The shell exits.
    w.exit(&a, TerminalExitReason::Exited);
    match owner.next().await {
        ServerMsg::PanelTabs { tabs, rev, .. } => {
            assert_eq!(rev, 2);
            assert_eq!(tabs.len(), 2);
        }
        other => panic!("{other:?}"),
    }
    // The same exit again, and a close of a terminal that is gone, change nothing.
    w.exit(&a, TerminalExitReason::Exited);
    assert!(owner.quiet().await);

    // A close on a client ends the terminal and removes its tab.
    let (st, _) = w.h.delete(&w.editor, &format!("/terminals/{b}")).await;
    assert_eq!(st, StatusCode::OK);
    match owner.next().await {
        ServerMsg::PanelTabs { tabs, rev, .. } => {
            assert_eq!(rev, 3);
            assert_eq!(
                serde_json::to_value(&tabs).unwrap(),
                json!([{"kind": "files"}])
            );
        }
        other => panic!("{other:?}"),
    }
    assert!(owner.quiet().await);
    assert_eq!(w.until_rev(3).await["tabs"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn another_exit_reason_keeps_the_tab_and_a_dead_terminal_cannot_be_added() {
    let w = world().await;
    let a = w.terminal().await;
    let (st, _) = w
        .put_tabs(&w.editor, json!([{"kind": "terminal", "id": a}]), 0)
        .await;
    assert_eq!(st, StatusCode::OK);
    // A timeout keeps the tab, so that the clients can show the reason.
    w.exit(&a, TerminalExitReason::Timeout);
    tokio::time::sleep(Duration::from_millis(300)).await;
    let (_, v) = w.h.get(&w.owner, &w.path()).await;
    assert_eq!(v["tabs"].as_array().unwrap().len(), 1);
    assert_eq!(v["rev"], 1);
    // A tab of a terminal that is not open is not added. A terminal of the list stays.
    let ghost = "018f6b2e-7c41-7000-8000-0000000000aa";
    let (st, v) = w
        .put_tabs(
            &w.editor,
            json!([{"kind": "terminal", "id": a}, {"kind": "terminal", "id": ghost}, {"kind": "files"}]),
            1,
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["tabs"].as_array().unwrap().len(), 2);
    assert_eq!(v["rev"], 2);
}

#[tokio::test]
async fn the_list_goes_with_the_session() {
    let w = world().await;
    w.put_tabs(&w.editor, json!([{"kind": "files"}]), 0).await;
    let (st, v) =
        w.h.patch(
            &w.owner,
            &format!("/sessions/{}", w.session),
            json!({"archived": true}),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let (st, v) =
        w.h.delete(&w.owner, &format!("/sessions/{}", w.session))
            .await;
    assert!(st.is_success(), "{st} {v}");
    let left = w.h.db.get_panel_tabs(&w.session).await.unwrap();
    assert_eq!((left.tabs.as_str(), left.rev), ("[]", 0));
}
