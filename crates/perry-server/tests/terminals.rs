//! Terminal REST endpoints and the client WebSocket relay, with the fake runner.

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
use perry_protocol::terminal::{decode, encode};
use perry_protocol::{TerminalExitReason, TerminalId, WorkspaceId};
use perry_server::api::fake::{Call, FakeRunner};
use perry_server::api::runner::{RunnerError, RunnerEvent};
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
        Ws(stream, Vec::new())
    }
}

struct Ws(WebSocketStream<MaybeTlsStream<TcpStream>>, Vec<ServerMsg>);

impl Ws {
    async fn send(&mut self, msg: ClientMsg) {
        self.0
            .send(Message::Text(serde_json::to_string(&msg).unwrap().into()))
            .await
            .unwrap();
    }

    async fn next(&mut self) -> ServerMsg {
        if !self.1.is_empty() {
            return self.1.remove(0);
        }
        self.next_raw().await
    }

    async fn next_raw(&mut self) -> ServerMsg {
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
        // A replay, a size or an exit message can come before the pong. Keep it for `next`.
        let mut kept = Vec::new();
        loop {
            match self.next_raw().await {
                ServerMsg::Pong => break,
                m @ (ServerMsg::TerminalReplay { .. }
                | ServerMsg::TerminalResized { .. }
                | ServerMsg::TerminalExited { .. }) => kept.push(m),
                other => panic!("unexpected message: {other:?}"),
            }
        }
        self.1.extend(kept);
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

    fn output(&self, id: &str, offset: u64, data: &[u8]) {
        self.h.runner.emit(RunnerEvent::TerminalOutput {
            workspace_id: self.wid(),
            terminal_id: id.parse().unwrap(),
            offset,
            data: data.to_vec(),
        });
    }

    fn count(&self, pred: impl Fn(&Call) -> bool) -> usize {
        self.h.runner.calls().iter().filter(|c| pred(c)).count()
    }
}

fn tid(s: &str) -> TerminalId {
    s.parse().unwrap()
}

#[tokio::test]
async fn rest_rights_limits_and_lifecycle() {
    let w = world().await;
    let path = format!("/sessions/{}/terminals", w.session);

    // An editor makes a terminal in the session cwd.
    let (st, t) =
        w.h.post(&w.editor, &path, json!({"cols": 100, "rows": 30}))
            .await;
    assert_eq!(st, StatusCode::OK, "{t}");
    assert_eq!(t["title"], "Terminal 1");
    assert_eq!(t["exited"], false);
    assert_eq!(t["created_by"], w.editor.id);
    assert_eq!(t["session_id"], w.session);
    let id = t["id"].as_str().unwrap().to_owned();
    let opened = w.h.runner.calls().into_iter().find_map(|c| match c {
        Call::TerminalOpen { workspace, request } if request.terminal_id == tid(&id) => {
            Some((workspace, request))
        }
        _ => None,
    });
    let (workspace, request) = opened.expect("the runner got terminal_open");
    assert_eq!(workspace, w.wid());
    assert_eq!(request.session_id, w.session.parse().unwrap());
    assert_eq!(request.cwd, w.cwd);
    assert_eq!((request.cols, request.rows), (100, 30));
    // The runner keeps the data for `terminal_list`.
    assert_eq!(request.title.as_deref(), Some("Terminal 1"));
    assert_eq!(request.created_by, Some(w.editor.id.parse().unwrap()));
    assert_eq!(request.created_at.as_deref(), t["created_at"].as_str());
    let (_, t2) =
        w.h.post(&w.owner, &path, json!({"cols": 80, "rows": 24}))
            .await;
    assert_eq!(t2["title"], "Terminal 2");

    // The limits.
    for body in [
        json!({"cols": 1, "rows": 24}),
        json!({"cols": 501, "rows": 24}),
        json!({"cols": 80, "rows": 0}),
        json!({"cols": 80, "rows": 201}),
    ] {
        let (st, v) = w.h.post(&w.editor, &path, body).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{v}");
    }

    // A viewer can list, but not create or close. A stranger sees nothing.
    let (st, v) = w.h.get(&w.viewer, &path).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v["items"].as_array().unwrap().len(), 2);
    let (st, _) =
        w.h.post(&w.viewer, &path, json!({"cols": 80, "rows": 24}))
            .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = w.h.delete(&w.viewer, &format!("/terminals/{id}")).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = w.h.get(&w.stranger, &path).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = w.h.delete(&w.stranger, &format!("/terminals/{id}")).await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // A runner failure leaves no terminal.
    w.h.runner
        .fail_next_terminal_open(perry_server::api::RunnerError::Rejected {
            code: "spawn_failed".into(),
            message: "no".into(),
        });
    let (st, _) =
        w.h.post(&w.editor, &path, json!({"cols": 80, "rows": 24}))
            .await;
    assert_eq!(st, StatusCode::BAD_GATEWAY);
    let (_, v) = w.h.get(&w.viewer, &path).await;
    assert_eq!(v["items"].as_array().unwrap().len(), 2);

    // Close.
    let (st, v) = w.h.delete(&w.editor, &format!("/terminals/{id}")).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["exited"], true);
    assert_eq!(
        w.count(|c| matches!(c, Call::TerminalClose { terminal, .. } if *terminal == tid(&id))),
        1
    );
    let (_, v) = w.h.get(&w.viewer, &path).await;
    assert_eq!(v["items"].as_array().unwrap().len(), 1);
    let (st, _) = w.h.delete(&w.editor, &format!("/terminals/{id}")).await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // An archived session takes no new terminal.
    let (st, v) =
        w.h.patch(
            &w.owner,
            &format!("/sessions/{}", w.session),
            json!({"archived": true}),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let (st, _) =
        w.h.post(&w.editor, &path, json!({"cols": 80, "rows": 24}))
            .await;
    assert_eq!(st, StatusCode::CONFLICT);
}

#[tokio::test]
async fn replay_comes_first_then_live_output_in_order() {
    let w = world().await;
    let id = w.terminal().await;
    w.h.runner.set_terminal_replay(0, b"abcd");
    // The replay is slow. Output arrives while the watcher is pending.
    w.h.runner
        .set_terminal_subscribe_delay(Duration::from_millis(200));
    let mut c = w.h.ws(&w.viewer).await;
    c.subscribe(&id).await;
    w.output(&id, 2, b"cdef"); // the first two bytes are in the replay
    w.output(&id, 6, b"gh");
    match c.next().await {
        ServerMsg::TerminalReplay { seq, data, .. } => {
            assert_eq!(seq, 0);
            assert_eq!(decode(&data).unwrap(), b"abcd");
        }
        other => panic!("{other:?}"),
    }
    for (want_seq, want) in [(4u64, &b"ef"[..]), (6, b"gh")] {
        match c.next().await {
            ServerMsg::TerminalOutput { seq, data, .. } => {
                assert_eq!(seq, want_seq);
                assert_eq!(decode(&data).unwrap(), want);
            }
            other => panic!("{other:?}"),
        }
    }
    // Live output after the handoff.
    w.output(&id, 8, b"ij");
    match c.next().await {
        ServerMsg::TerminalOutput { seq, data, .. } => {
            assert_eq!((seq, decode(&data).unwrap()), (8, b"ij".to_vec()));
        }
        other => panic!("{other:?}"),
    }
    assert!(c.quiet().await);
}

#[tokio::test]
async fn two_subscribers_and_the_runner_watch_follows_the_last_one() {
    let w = world().await;
    let id = w.terminal().await;
    w.h.runner.set_terminal_replay(0, b"hi");
    let mut a = w.h.ws(&w.viewer).await;
    let mut b = w.h.ws(&w.editor).await;
    a.subscribe(&id).await;
    assert!(matches!(a.next().await, ServerMsg::TerminalReplay { .. }));
    w.output(&id, 2, b"-1");
    assert!(matches!(
        a.next().await,
        ServerMsg::TerminalOutput { seq: 2, .. }
    ));
    // The second watcher gets its own replay and then only the new output.
    w.h.runner.set_terminal_replay(0, b"hi-1");
    b.subscribe(&id).await;
    match b.next().await {
        ServerMsg::TerminalReplay { seq, data, .. } => {
            assert_eq!((seq, decode(&data).unwrap()), (0, b"hi-1".to_vec()));
        }
        other => panic!("{other:?}"),
    }
    w.output(&id, 4, b"-2");
    for c in [&mut a, &mut b] {
        match c.next().await {
            ServerMsg::TerminalOutput { seq, data, .. } => {
                assert_eq!((seq, decode(&data).unwrap()), (4, b"-2".to_vec()));
            }
            other => panic!("{other:?}"),
        }
    }
    let unsubscribes = || w.count(|c| matches!(c, Call::TerminalUnsubscribe { .. }));
    a.unsubscribe(&id).await;
    assert!(a.quiet().await, "no output after unsubscribe");
    assert_eq!(unsubscribes(), 0, "a watcher is left");
    // The last watcher goes with its connection.
    drop(b);
    for _ in 0..50 {
        if unsubscribes() == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(unsubscribes(), 1);
    assert_eq!(
        w.count(|c| matches!(c, Call::TerminalSubscribe { .. })),
        2,
        "one runner subscribe for each watcher"
    );
}

#[tokio::test]
async fn only_the_edit_right_types_and_resizes() {
    let w = world().await;
    let id = w.terminal().await;
    let mut viewer = w.h.ws(&w.viewer).await;
    let mut editor = w.h.ws(&w.editor).await;
    let terminal_id = tid(&id);

    viewer
        .send(ClientMsg::TerminalInput {
            terminal_id,
            data: encode(b"rm -rf /\n"),
        })
        .await;
    match viewer.next().await {
        ServerMsg::Error { code, .. } => assert_eq!(code, "forbidden"),
        other => panic!("{other:?}"),
    }
    viewer
        .send(ClientMsg::TerminalResize {
            terminal_id,
            cols: 90,
            rows: 20,
        })
        .await;
    match viewer.next().await {
        ServerMsg::Error { code, .. } => assert_eq!(code, "forbidden"),
        other => panic!("{other:?}"),
    }
    assert_eq!(
        w.count(|c| matches!(c, Call::TerminalInput { .. } | Call::TerminalResize { .. })),
        0
    );

    editor.subscribe(&id).await;
    editor
        .send(ClientMsg::TerminalInput {
            terminal_id,
            data: encode(b"ls\n"),
        })
        .await;
    editor
        .send(ClientMsg::TerminalResize {
            terminal_id,
            cols: 90,
            rows: 20,
        })
        .await;
    // Bad sizes and bad data are errors.
    editor
        .send(ClientMsg::TerminalResize {
            terminal_id,
            cols: 1,
            rows: 20,
        })
        .await;
    loop {
        match editor.next().await {
            ServerMsg::TerminalReplay { .. } | ServerMsg::TerminalResized { .. } => {}
            ServerMsg::Error { code, .. } => {
                assert_eq!(code, "invalid_request");
                break;
            }
            other => panic!("{other:?}"),
        }
    }
    editor
        .send(ClientMsg::TerminalInput {
            terminal_id,
            data: "***".into(),
        })
        .await;
    loop {
        match editor.next().await {
            ServerMsg::TerminalResized { .. } => {}
            ServerMsg::Error { code, .. } => {
                assert_eq!(code, "invalid_request");
                break;
            }
            other => panic!("{other:?}"),
        }
    }
    wait_resizes(&w, 1).await;
    let calls = w.h.runner.calls();
    assert!(calls.contains(&Call::TerminalInput {
        workspace: w.wid(),
        terminal: terminal_id,
        data: b"ls\n".to_vec(),
    }));
    assert!(calls.contains(&Call::TerminalResize {
        workspace: w.wid(),
        terminal: terminal_id,
        cols: 90,
        rows: 20,
    }));
    assert_eq!(
        calls
            .iter()
            .filter(|c| matches!(c, Call::TerminalResize { .. }))
            .count(),
        1,
        "the bad size did not reach the runner"
    );
}

#[tokio::test]
async fn a_viewer_and_a_stranger_cannot_watch_what_they_may_not_see() {
    let w = world().await;
    let id = w.terminal().await;
    let mut stranger = w.h.ws(&w.stranger).await;
    stranger
        .send(ClientMsg::Subscribe {
            topics: vec![format!("terminal:{id}").parse().unwrap()],
        })
        .await;
    match stranger.next().await {
        ServerMsg::Error { code, .. } => assert_eq!(code, "not_found"),
        other => panic!("{other:?}"),
    }
    // An unknown terminal looks the same.
    let mut viewer = w.h.ws(&w.viewer).await;
    viewer
        .send(ClientMsg::Subscribe {
            topics: vec![
                format!(
                    "terminal:{}",
                    TerminalId::from_uuid(uuid::Uuid::now_v7()).unwrap()
                )
                .parse()
                .unwrap(),
            ],
        })
        .await;
    match viewer.next().await {
        ServerMsg::Error { code, .. } => assert_eq!(code, "not_found"),
        other => panic!("{other:?}"),
    }
    assert_eq!(w.count(|c| matches!(c, Call::TerminalSubscribe { .. })), 0);
}

#[tokio::test]
async fn exit_close_and_archive_reach_the_watchers() {
    let w = world().await;
    let (a, b, c) = (w.terminal().await, w.terminal().await, w.terminal().await);
    let mut client = w.h.ws(&w.viewer).await;
    for id in [&a, &b, &c] {
        client.subscribe(id).await;
        assert!(matches!(
            client.next().await,
            ServerMsg::TerminalReplay { .. }
        ));
    }
    // The shell exits.
    w.h.runner.emit(RunnerEvent::TerminalExited {
        workspace_id: w.wid(),
        terminal_id: tid(&a),
        code: Some(3),
        reason: TerminalExitReason::Exited,
    });
    match client.next().await {
        ServerMsg::TerminalExited {
            terminal_id,
            code,
            reason,
        } => assert_eq!(
            (terminal_id, code, reason),
            (tid(&a), Some(3), TerminalExitReason::Exited)
        ),
        other => panic!("{other:?}"),
    }
    // A user closes a terminal.
    let (st, _) = w.h.delete(&w.editor, &format!("/terminals/{b}")).await;
    assert_eq!(st, StatusCode::OK);
    match client.next().await {
        ServerMsg::TerminalExited {
            terminal_id,
            reason,
            ..
        } => assert_eq!((terminal_id, reason), (tid(&b), TerminalExitReason::Closed)),
        other => panic!("{other:?}"),
    }
    // The archive of the session ends the rest, also terminals that nobody watches.
    let unwatched = w.terminal().await;
    let (st, _) =
        w.h.patch(
            &w.owner,
            &format!("/sessions/{}", w.session),
            json!({"archived": true}),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    match client.next().await {
        ServerMsg::TerminalExited {
            terminal_id,
            reason,
            ..
        } => assert_eq!(
            (terminal_id, reason),
            (tid(&c), TerminalExitReason::SessionArchived)
        ),
        other => panic!("{other:?}"),
    }
    let (_, v) =
        w.h.get(&w.viewer, &format!("/sessions/{}/terminals", w.session))
            .await;
    assert!(v["items"].as_array().unwrap().is_empty(), "{unwatched}");
}

#[tokio::test]
async fn a_runner_restart_ends_the_terminals_and_a_reconnect_only_gaps() {
    let w = world().await;
    let (a, b) = (w.terminal().await, w.terminal().await);
    let mut client = w.h.ws(&w.viewer).await;
    client.subscribe(&a).await;
    assert!(matches!(
        client.next().await,
        ServerMsg::TerminalReplay { .. }
    ));

    // The same runner process: the runner lost the watch. The client subscribes again.
    w.h.runner.emit(RunnerEvent::RunnerConnected {
        workspace_id: w.wid(),
        restarted: false,
    });
    match client.next().await {
        ServerMsg::TerminalGap { terminal_id } => assert_eq!(terminal_id, tid(&a)),
        other => panic!("{other:?}"),
    }
    w.output(&a, 0, b"stale");
    assert!(client.quiet().await, "no output after a gap");
    let (_, v) =
        w.h.get(&w.viewer, &format!("/sessions/{}/terminals", w.session))
            .await;
    assert_eq!(v["items"].as_array().unwrap().len(), 2);
    client.subscribe(&a).await;
    assert!(matches!(
        client.next().await,
        ServerMsg::TerminalReplay { .. }
    ));

    // A new runner process: all its terminals are gone.
    w.h.runner.emit(RunnerEvent::RunnerConnected {
        workspace_id: w.wid(),
        restarted: true,
    });
    match client.next().await {
        ServerMsg::TerminalExited {
            terminal_id,
            code,
            reason,
        } => assert_eq!(
            (terminal_id, code, reason),
            (tid(&a), None, TerminalExitReason::RunnerRestarted)
        ),
        other => panic!("{other:?}"),
    }
    let (_, v) =
        w.h.get(&w.viewer, &format!("/sessions/{}/terminals", w.session))
            .await;
    assert!(v["items"].as_array().unwrap().is_empty(), "{b}");
}

#[tokio::test]
async fn a_terminal_that_the_runner_does_not_know_ends_as_restarted() {
    let w = world().await;
    let id = w.terminal().await;
    w.h.runner
        .fail_next_terminal_subscribe(perry_server::api::RunnerError::Rejected {
            code: "unknown_terminal".into(),
            message: "unknown".into(),
        });
    let mut client = w.h.ws(&w.viewer).await;
    client.subscribe(&id).await;
    match client.next().await {
        ServerMsg::TerminalExited { reason, .. } => {
            assert_eq!(reason, TerminalExitReason::RunnerRestarted);
        }
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn a_quick_subscribe_after_an_unsubscribe_keeps_the_runner_watch() {
    let w = world().await;
    let id = w.terminal().await;
    let mut c = w.h.ws(&w.viewer).await;
    c.subscribe(&id).await;
    assert!(matches!(c.next().await, ServerMsg::TerminalReplay { .. }));
    let topic: perry_protocol::Topic = format!("terminal:{id}").parse().unwrap();
    c.send(ClientMsg::Unsubscribe {
        topics: vec![topic],
    })
    .await;
    c.send(ClientMsg::Subscribe {
        topics: vec![topic],
    })
    .await;
    c.send(ClientMsg::Ping).await;
    loop {
        if matches!(c.next().await, ServerMsg::Pong) {
            break;
        }
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    let last = w.h.runner.calls().into_iter().rfind(|c| {
        matches!(
            c,
            Call::TerminalSubscribe { .. } | Call::TerminalUnsubscribe { .. }
        )
    });
    assert!(
        matches!(last, Some(Call::TerminalSubscribe { .. })),
        "the runner watch must end with a subscribe: {last:?}"
    );
}

#[tokio::test]
async fn a_removed_member_stops_the_runner_watch_of_a_quiet_terminal() {
    let w = world().await;
    let id = w.terminal().await;
    let mut c = w.h.ws(&w.viewer).await;
    c.subscribe(&id).await;
    assert!(matches!(c.next().await, ServerMsg::TerminalReplay { .. }));
    let (st, v) =
        w.h.delete(
            &w.owner,
            &format!("/workspaces/{}/members/{}", w.ws, w.viewer.id),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    for _ in 0..50 {
        if w.count(|c| matches!(c, Call::TerminalUnsubscribe { .. })) == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(
        w.count(|c| matches!(c, Call::TerminalUnsubscribe { .. })),
        1
    );
    w.output(&id, 0, b"secret");
    assert!(c.quiet().await, "the removed member gets no output");
}

fn runner_terminal(
    id: TerminalId,
    session: &str,
    title: &str,
    by: Option<&str>,
) -> perry_protocol::Terminal {
    perry_protocol::Terminal {
        id,
        session_id: session.parse().unwrap(),
        title: title.to_owned(),
        created_by: by.map(|b| b.parse().unwrap()),
        created_at: "2026-11-29T10:00:00.000Z".to_owned(),
        exited: false,
        executor_id: None,
        executor_name: None,
    }
}

async fn wait_for_terminals(w: &World, who: &U, count: usize) -> Value {
    for _ in 0..100 {
        let (_, v) =
            w.h.get(who, &format!("/sessions/{}/terminals", w.session))
                .await;
        if v["items"].as_array().is_some_and(|a| a.len() == count) {
            return v;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("the registry did not reach {count} terminals");
}

#[tokio::test]
async fn the_registry_is_rebuilt_from_the_runner_after_a_server_restart() {
    // The registry of this server is empty, but the runner holds terminals.
    let w = world().await;
    let new_id = || TerminalId::from_uuid(uuid::Uuid::now_v7()).unwrap();
    let (kept, orphan) = (new_id(), new_id());
    let other_session = perry_protocol::SessionId::from_uuid(uuid::Uuid::now_v7())
        .unwrap()
        .to_string();
    w.h.runner.set_terminal_list(vec![
        runner_terminal(kept, &w.session, "Terminal 3", Some(&w.editor.id)),
        runner_terminal(orphan, &other_session, "Terminal 1", None),
    ]);
    w.h.runner.emit(RunnerEvent::RunnerConnected {
        workspace_id: w.wid(),
        restarted: false,
    });
    let v = wait_for_terminals(&w, &w.viewer, 1).await;
    let t = &v["items"][0];
    assert_eq!(t["id"], kept.to_string());
    assert_eq!(t["title"], "Terminal 3");
    assert_eq!(t["created_by"], w.editor.id);
    assert_eq!(t["created_at"], "2026-11-29T10:00:00.000Z");
    assert_eq!(t["exited"], false);
    // The terminal of an unknown session is closed in the runner.
    for _ in 0..100 {
        if w.count(|c| matches!(c, Call::TerminalClose { terminal, .. } if *terminal == orphan)) > 0
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(
        w.count(|c| matches!(c, Call::TerminalClose { terminal, .. } if *terminal == orphan)),
        1
    );
    // The recovered terminal works: a viewer watches it, and the next title goes on.
    let mut client = w.h.ws(&w.viewer).await;
    client.subscribe(&kept.to_string()).await;
    assert!(matches!(
        client.next().await,
        ServerMsg::TerminalReplay { .. }
    ));
    let id = w.terminal().await;
    let (_, v) =
        w.h.get(&w.viewer, &format!("/sessions/{}/terminals", w.session))
            .await;
    let new = v["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["id"] == id)
        .unwrap();
    assert_eq!(new["title"], "Terminal 4");

    // A second connect lists again and changes nothing (no double entry).
    w.h.runner.emit(RunnerEvent::RunnerConnected {
        workspace_id: w.wid(),
        restarted: false,
    });
    assert!(matches!(client.next().await, ServerMsg::TerminalGap { .. }));
    wait_for_terminals(&w, &w.viewer, 2).await;
}

#[tokio::test]
async fn a_failed_list_leaves_the_registry_as_it_is() {
    let w = world().await;
    let id = w.terminal().await;
    w.h.runner
        .fail_next_terminal_list(RunnerError::Unavailable("down".to_owned()));
    w.h.runner.emit(RunnerEvent::RunnerConnected {
        workspace_id: w.wid(),
        restarted: false,
    });
    for _ in 0..100 {
        if w.count(|c| matches!(c, Call::TerminalList { .. })) > 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let v = wait_for_terminals(&w, &w.viewer, 1).await;
    assert_eq!(v["items"][0]["id"], id);
}

#[tokio::test]
async fn a_session_has_at_most_eight_terminals() {
    let w = world().await;
    let path = format!("/sessions/{}/terminals", w.session);
    // Twelve creates at the same time: exactly eight pass.
    let results = futures_util::future::join_all((0..12).map(|_| {
        let (w, path) = (&w, &path);
        async move {
            w.h.post(&w.editor, path, json!({"cols": 80, "rows": 24}))
                .await
        }
    }))
    .await;
    let ok: Vec<_> = results
        .iter()
        .filter(|(s, _)| *s == StatusCode::OK)
        .collect();
    let full: Vec<_> = results
        .iter()
        .filter(|(s, _)| *s == StatusCode::CONFLICT)
        .collect();
    assert_eq!((ok.len(), full.len()), (8, 4), "{results:?}");
    // The runner opened no more than eight.
    assert_eq!(w.count(|c| matches!(c, Call::TerminalOpen { .. })), 8);

    // A close frees a slot.
    let id = ok[0].1["id"].as_str().unwrap().to_owned();
    let (st, _) = w.h.delete(&w.editor, &format!("/terminals/{id}")).await;
    assert_eq!(st, StatusCode::OK);
    let (st, v) =
        w.h.post(&w.editor, &path, json!({"cols": 80, "rows": 24}))
            .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let (st, _) =
        w.h.post(&w.editor, &path, json!({"cols": 80, "rows": 24}))
            .await;
    assert_eq!(st, StatusCode::CONFLICT);
}

#[tokio::test]
async fn a_failed_open_gives_the_slot_back() {
    let w = world().await;
    let path = format!("/sessions/{}/terminals", w.session);
    for _ in 0..3 {
        w.h.runner
            .fail_next_terminal_open(RunnerError::Unavailable("down".to_owned()));
        let (st, _) =
            w.h.post(&w.editor, &path, json!({"cols": 80, "rows": 24}))
                .await;
        assert_ne!(st, StatusCode::OK);
    }
    for _ in 0..8 {
        let (st, v) =
            w.h.post(&w.editor, &path, json!({"cols": 80, "rows": 24}))
                .await;
        assert_eq!(st, StatusCode::OK, "{v}");
    }
}

#[tokio::test]
async fn terminal_input_over_the_rate_limit_gets_an_error_and_is_dropped() {
    let w = world().await;
    let id = w.terminal().await;
    let terminal_id = tid(&id);
    let mut editor = w.h.ws(&w.editor).await;
    let chunk = vec![b'x'; 60 * 1024];
    // 40 chunks are 2.4 MiB. The burst is 1 MiB and the refill is 1 MiB/s.
    for _ in 0..40 {
        editor
            .send(ClientMsg::TerminalInput {
                terminal_id,
                data: encode(&chunk),
            })
            .await;
    }
    editor.send(ClientMsg::Ping).await;
    let mut limited = 0;
    loop {
        match editor.next().await {
            ServerMsg::Error { code, .. } => {
                assert_eq!(code, "rate_limited");
                limited += 1;
            }
            ServerMsg::Pong => break,
            other => panic!("{other:?}"),
        }
    }
    let relayed = w.count(|c| matches!(c, Call::TerminalInput { .. }));
    assert!(limited > 0, "some input was refused");
    assert_eq!(relayed + limited, 40);
    assert!(relayed >= 16, "the burst passes: {relayed}");
    assert!(relayed < 40);
}

/// Wait until the runner got `count` resize calls. Returns their sizes.
async fn wait_resizes(w: &World, count: usize) -> Vec<(u16, u16)> {
    for _ in 0..100 {
        let sizes = resizes(w);
        if sizes.len() >= count {
            // Give a wrong extra call time to arrive.
            tokio::time::sleep(Duration::from_millis(60)).await;
            return resizes(w);
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("the runner got {:?}, not {count} resizes", resizes(w));
}

fn resizes(w: &World) -> Vec<(u16, u16)> {
    w.h.runner
        .calls()
        .iter()
        .filter_map(|c| match c {
            Call::TerminalResize { cols, rows, .. } => Some((*cols, *rows)),
            _ => None,
        })
        .collect()
}

fn fit(id: &str, cols: u16, rows: u16) -> ClientMsg {
    ClientMsg::TerminalResize {
        terminal_id: tid(id),
        cols,
        rows,
    }
}

#[tokio::test]
async fn the_pty_gets_the_smallest_fit_and_grows_back_when_the_small_client_stops_to_count() {
    let w = world().await;
    let id = w.terminal().await;
    let mut big = w.h.ws(&w.editor).await;
    let mut small = w.h.ws(&w.owner).await;
    // A fit before the subscribe does not count.
    big.send(fit(&id, 120, 40)).await;
    big.subscribe(&id).await;
    assert!(resizes(&w).is_empty());
    big.sync(fit(&id, 120, 40)).await;
    assert_eq!(wait_resizes(&w, 1).await, [(120, 40)]);
    small.subscribe(&id).await;
    small.sync(fit(&id, 47, 30)).await;
    assert_eq!(wait_resizes(&w, 2).await, [(120, 40), (47, 30)]);
    // Columns and rows are the smallest each.
    big.sync(fit(&id, 100, 20)).await;
    assert_eq!(wait_resizes(&w, 3).await[2], (47, 20));
    // The same result sends nothing.
    big.sync(fit(&id, 100, 20)).await;
    small.sync(fit(&id, 47, 30)).await;
    assert_eq!(wait_resizes(&w, 3).await.len(), 3);
    // The small client hides: the size grows back.
    small
        .sync(ClientMsg::TerminalHidden {
            terminal_id: tid(&id),
        })
        .await;
    assert_eq!(wait_resizes(&w, 4).await[3], (100, 20));
    // It shows again, and then it unsubscribes.
    small.sync(fit(&id, 50, 10)).await;
    assert_eq!(wait_resizes(&w, 5).await[4], (50, 10));
    small.unsubscribe(&id).await;
    assert_eq!(wait_resizes(&w, 6).await[5], (100, 20));
    // It shows again, and then its connection ends.
    small.subscribe(&id).await;
    small.sync(fit(&id, 30, 10)).await;
    assert_eq!(wait_resizes(&w, 7).await[6], (30, 10));
    drop(small);
    assert_eq!(wait_resizes(&w, 8).await[7], (100, 20));
    // When no client counts, the PTY keeps its size.
    big.sync(ClientMsg::TerminalHidden {
        terminal_id: tid(&id),
    })
    .await;
    assert_eq!(wait_resizes(&w, 8).await.len(), 8);
}

#[tokio::test]
async fn a_viewer_does_not_count_and_a_client_that_loses_the_edit_right_stops_to_count() {
    let w = world().await;
    let id = w.terminal().await;
    let mut viewer = w.h.ws(&w.viewer).await;
    let mut editor = w.h.ws(&w.editor).await;
    viewer.subscribe(&id).await;
    editor.subscribe(&id).await;
    viewer.send(fit(&id, 20, 5)).await;
    loop {
        match viewer.next().await {
            ServerMsg::TerminalReplay { .. } => {}
            ServerMsg::Error { code, .. } => {
                assert_eq!(code, "forbidden");
                break;
            }
            other => panic!("{other:?}"),
        }
    }
    assert!(resizes(&w).is_empty(), "a viewer does not resize the PTY");
    editor.sync(fit(&id, 100, 30)).await;
    assert_eq!(wait_resizes(&w, 1).await, [(100, 30)]);
    // The viewer still gets the size changes.
    let mut seen = false;
    while !seen {
        match viewer.next().await {
            ServerMsg::TerminalResized { cols, rows, .. } => {
                assert_eq!((cols, rows), (100, 30));
                seen = true;
            }
            ServerMsg::TerminalReplay { .. } => {}
            other => panic!("{other:?}"),
        }
    }
    // The editor becomes a viewer: it stops to count, so a client with a larger fit
    // gives the size. (The owner keeps the `Edit` right.)
    let mut owner = w.h.ws(&w.owner).await;
    owner.subscribe(&id).await;
    owner.sync(fit(&id, 150, 50)).await;
    assert_eq!(
        wait_resizes(&w, 1).await.len(),
        1,
        "the editor still gives the size"
    );
    let (st, _) =
        w.h.patch(
            &w.owner,
            &format!("/workspaces/{}/members/{}", w.ws, w.editor.id),
            json!({"role": "viewer"}),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(wait_resizes(&w, 2).await[1], (150, 50));
}
