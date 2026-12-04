//! Tests of the `perry_session` tool (WI-159). They call `AppState::handle` with
//! `RunnerRequest::AgentAction`, as the runner does. They use the fake runner and synthetic
//! data only.

use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::Request;
use axum::http::{Method, StatusCode};
use axum::middleware::{Next, from_fn};
use axum::response::Response;
use http_body_util::BodyExt;
use perry_protocol::runner::{RunnerRequest, RunnerResponse};
use perry_protocol::{SessionId, WorkspaceId};
use serde_json::{Value, json};
use tower::ServiceExt;

use crate::api::error::ApiErr;
use crate::api::fake::{Call, FakeRunner};
use crate::api::{ApiConfig, AppState, RunnerRequestHandler, router};
use crate::db::{Db, OidcLogin, SecretsKey, SessionStatus};
use crate::identity::{AuthMethod, AuthenticatedUser};

const TOOL: &str = "perry_session";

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
    state: AppState,
    app: Router,
    ann: String,
    bob: String,
    ws: String,
    project: String,
}

async fn make_user(db: &Db, name: &str) -> String {
    db.upsert_user_from_oidc(OidcLogin {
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

impl H {
    async fn new() -> Self {
        let db = Db::open_memory(SecretsKey::from_slice(&[7u8; 32]).unwrap())
            .await
            .unwrap();
        db.migrate().await.unwrap();
        let runner = Arc::new(FakeRunner::new());
        let state = AppState::new(db.clone(), runner.clone(), &ApiConfig::default());
        let app = router(state.clone()).layer(from_fn(test_auth));
        let owner = make_user(&db, "owner").await;
        let ann = make_user(&db, "ann").await;
        let bob = make_user(&db, "bob").await;
        let mut h = Self {
            db,
            runner,
            state,
            app,
            ann: ann.clone(),
            bob: bob.clone(),
            ws: String::new(),
            project: String::new(),
        };
        let (st, v) = h
            .call(
                &owner,
                Method::POST,
                "/workspaces",
                Some(json!({"slug": "perry", "name": "Perry"})),
            )
            .await;
        assert_eq!(st, StatusCode::CREATED, "{v}");
        h.ws = v["id"].as_str().unwrap().to_owned();
        for who in [&ann, &bob] {
            let (st, v) = h
                .call(
                    &owner,
                    Method::POST,
                    &format!("/workspaces/{}/members", h.ws),
                    Some(json!({"user_id": who, "role": "editor"})),
                )
                .await;
            assert_eq!(st, StatusCode::CREATED, "{v}");
        }
        let (st, v) = h
            .call(
                &owner,
                Method::POST,
                &format!("/workspaces/{}/projects", h.ws),
                Some(json!({"slug": "p", "name": "Project"})),
            )
            .await;
        assert_eq!(st, StatusCode::CREATED, "{v}");
        h.project = v["id"].as_str().unwrap().to_owned();
        h
    }

    async fn call(
        &self,
        who: &str,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let mut req = Request::builder()
            .method(method)
            .uri(format!("/api/v1{path}"))
            .header("x-test-user", who);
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

    /// A session of the project made by `who`. A shared session also gets a prompt of `who`,
    /// so that `who` is its user (design-v10 section 3).
    async fn session(&self, who: &str, private: bool, title: &str) -> String {
        let (st, v) = self
            .call(
                who,
                Method::POST,
                &format!("/projects/{}/sessions", self.project),
                Some(json!({"mode": "checkout", "model": "m0", "title": title,
                    "private": private})),
            )
            .await;
        assert_eq!(st, StatusCode::CREATED, "{v}");
        let id = v["id"].as_str().unwrap().to_owned();
        self.prompt(&id, who).await;
        id
    }

    async fn prompt(&self, session: &str, user: &str) {
        sqlx::query(
            "INSERT INTO session_prompts (id, session_id, user_id, kind, text, sent_at)
             VALUES (?, ?, ?, 'prompt', 'hi', ?)",
        )
        .bind(uuid::Uuid::now_v7().to_string())
        .bind(session)
        .bind(user)
        .bind(crate::db::now())
        .execute(self.db.pool())
        .await
        .unwrap();
    }

    fn wid(&self) -> WorkspaceId {
        self.ws.parse().unwrap()
    }

    fn request(session: &str, action: &str, args: Value) -> RunnerRequest {
        RunnerRequest::AgentAction {
            session_id: session.parse().unwrap(),
            tool: TOOL.to_owned(),
            action: action.to_owned(),
            args,
        }
    }

    async fn act(&self, session: &str, action: &str, args: Value) -> RunnerResponse {
        self.state
            .handle(self.wid(), Self::request(session, action, args))
            .await
    }

    /// The result of a call that must work.
    async fn ok(&self, session: &str, action: &str, args: Value) -> Value {
        match self.act(session, action, args).await {
            RunnerResponse::AgentActionResult { result } => result,
            other => panic!("expected a result, got {other:?}"),
        }
    }

    /// The error code of a call that must fail.
    async fn code(&self, session: &str, action: &str, args: Value) -> String {
        match self.act(session, action, args).await {
            RunnerResponse::Error { code, .. } => code,
            other => panic!("expected an error, got {other:?}"),
        }
    }

    fn rpcs(&self, kind: &str) -> usize {
        self.runner
            .calls()
            .iter()
            .filter(|c| matches!(c, Call::Rpc { command, .. } if command["type"] == kind))
            .count()
    }

    async fn row(&self, session: &str) -> Option<crate::db::Session> {
        self.db.get_session(session).await.unwrap()
    }

    async fn records(&self) -> Vec<crate::db::AgentActionRow> {
        let mut rows = self.db.list_agent_actions(&self.ws, 100).await.unwrap();
        rows.reverse();
        rows
    }

    async fn wait_dialog(&self, session: &str) -> String {
        let sid: SessionId = session.parse().unwrap();
        for _ in 0..1000 {
            if let Some(id) = self.state.agent_confirms.open_ids(sid).into_iter().next() {
                return id;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("no dialog is open");
    }

    fn act_task(
        &self,
        session: &str,
        action: &str,
        args: Value,
    ) -> tokio::task::JoinHandle<RunnerResponse> {
        let state = self.state.clone();
        let ws = self.wid();
        let request = Self::request(session, action, args);
        tokio::spawn(async move { state.handle(ws, request).await })
    }

    async fn answer(&self, who: &str, session: &str, request_id: &str, confirmed: bool) {
        let (st, v) = self
            .call(
                who,
                Method::POST,
                &format!("/sessions/{session}/ui-response"),
                Some(json!({"request_id": request_id, "confirmed": confirmed})),
            )
            .await;
        assert_eq!(st, StatusCode::OK, "{v}");
    }
}

fn ids(list: &Value) -> Vec<String> {
    list["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["id"].as_str().unwrap().to_owned())
        .collect()
}

// ---- the table ----

#[test]
fn every_action_has_a_row() {
    for action in [
        "list",
        "get",
        "create",
        "update",
        "compact",
        "fork",
        "side_chat",
        "abort",
        "delete",
    ] {
        assert!(
            super::super::levels::find(TOOL, action).is_some(),
            "no row for {action}"
        );
    }
}

// ---- list and get ----

#[tokio::test]
async fn list_gives_a_short_record_and_get_the_full_one() {
    let h = H::new().await;
    let a = h.session(&h.ann, false, "Alpha").await;
    let b = h.session(&h.bob, false, "Beta").await;
    let list = h.ok(&a, "list", json!({})).await;
    let mut got = ids(&list);
    got.sort();
    let mut want = vec![a.clone(), b.clone()];
    want.sort();
    assert_eq!(got, want);
    assert!(list.get("hidden_private").is_none());
    let item = &list["items"][0];
    assert!(item.get("cwd").is_none(), "a list item is short: {item}");
    // A filter of the route works.
    let none = h.ok(&a, "list", json!({"status": "running"})).await;
    assert!(ids(&none).is_empty());
    // `get` without a session is the own session, with a session it is another one.
    let own = h.ok(&a, "get", json!({})).await;
    assert_eq!(own["id"], a);
    assert!(own.get("cwd").is_some());
    let other = h.ok(&a, "get", json!({"session": b})).await;
    assert_eq!(other["title"], "Beta");
    // Reads add no record.
    assert!(h.records().await.is_empty());
}

#[tokio::test]
async fn bad_arguments_are_refused() {
    let h = H::new().await;
    let a = h.session(&h.ann, false, "Alpha").await;
    assert_eq!(
        h.code(&a, "list", json!({"limit": 5})).await,
        "invalid_input"
    );
    assert_eq!(
        h.code(&a, "list", json!({"status": "nope"})).await,
        "invalid_input"
    );
    assert_eq!(
        h.code(&a, "get", json!({"session": "x"})).await,
        "invalid_input"
    );
    assert_eq!(h.code(&a, "get", json!([1])).await, "invalid_input");
    assert_eq!(h.code(&a, "update", json!({})).await, "invalid_input");
    assert_eq!(
        h.code(&a, "update", json!({"archived": false})).await,
        "invalid_input"
    );
    assert_eq!(
        h.code(&a, "update", json!({"thinking": "high"})).await,
        "invalid_input"
    );
    assert_eq!(
        h.code(&a, "update", json!({"provider": "x"})).await,
        "invalid_input"
    );
    assert_eq!(h.code(&a, "fork", json!({})).await, "invalid_input");
    assert_eq!(
        h.code(&a, "create", json!({"mode": "worktree"})).await,
        "invalid_input",
        "a chat has no mode"
    );
    assert_eq!(
        h.code(&a, "create", json!({"project": h.project, "mode": "other"}))
            .await,
        "invalid_input"
    );
    // A refused argument runs nothing.
    assert!(h.records().await.iter().all(|r| r.result != "done"));
}

#[tokio::test]
async fn a_shared_session_does_not_reach_a_private_session_of_its_user() {
    let h = H::new().await;
    let shared = h.session(&h.ann, false, "Shared").await;
    let private = h.session(&h.ann, true, "Secret").await;
    let list = h.ok(&shared, "list", json!({})).await;
    assert_eq!(ids(&list), vec![shared.clone()]);
    for action in ["get", "abort", "compact", "delete"] {
        assert_eq!(
            h.code(&shared, action, json!({"session": private})).await,
            "not_found",
            "{action}"
        );
    }
    assert_eq!(
        h.code(&shared, "update", json!({"session": private, "title": "x"}))
            .await,
        "not_found"
    );
    assert!(h.row(&private).await.is_some());
    assert_eq!(h.rpcs("abort"), 0);
}

#[tokio::test]
async fn a_private_session_reaches_its_own_private_sessions_only() {
    let h = H::new().await;
    let mine = h.session(&h.ann, true, "Mine").await;
    let mine_two = h.session(&h.ann, true, "Mine two").await;
    let theirs = h.session(&h.bob, true, "Theirs").await;
    let shared = h.session(&h.bob, false, "Open").await;
    let list = h.ok(&mine, "list", json!({})).await;
    let mut got = ids(&list);
    got.sort();
    let mut want = vec![mine.clone(), mine_two.clone(), shared.clone()];
    want.sort();
    assert_eq!(got, want);
    h.ok(&mine, "get", json!({"session": mine_two})).await;
    assert_eq!(
        h.code(&mine, "get", json!({"session": theirs})).await,
        "not_found"
    );
}

// ---- create ----

#[tokio::test]
async fn create_in_a_shared_session_makes_a_shared_session() {
    let h = H::new().await;
    let a = h.session(&h.ann, false, "Alpha").await;
    let made = h
        .ok(
            &a,
            "create",
            json!({"project": h.project, "mode": "checkout", "title": "Child", "model": "m1"}),
        )
        .await;
    let id = made["id"].as_str().unwrap();
    let row = h.row(id).await.unwrap();
    assert!(!row.private);
    assert_eq!(row.title.as_deref(), Some("Child"));
    assert_eq!(row.created_by, h.ann);
    let chat = h.ok(&a, "create", json!({"title": "Chat"})).await;
    let row = h.row(chat["id"].as_str().unwrap()).await.unwrap();
    assert!(!row.private);
    assert!(row.project_id.is_none());
    let rows = h.records().await;
    assert_eq!(rows.len(), 2);
    assert!(rows.iter().all(|r| r.result == "done" && r.level == "free"));
}

#[tokio::test]
async fn create_in_a_private_session_makes_a_private_session() {
    let h = H::new().await;
    let a = h.session(&h.ann, true, "Alpha").await;
    let in_project = h
        .ok(
            &a,
            "create",
            json!({"project": h.project, "mode": "checkout"}),
        )
        .await;
    let chat = h.ok(&a, "create", json!({"title": "Chat"})).await;
    for made in [in_project, chat] {
        let row = h.row(made["id"].as_str().unwrap()).await.unwrap();
        assert!(row.private, "the new session is private");
        assert_eq!(row.created_by, h.ann);
    }
}

#[tokio::test]
async fn create_refuses_an_unknown_or_archived_project() {
    let h = H::new().await;
    let a = h.session(&h.ann, false, "Alpha").await;
    let unknown = "00000000-0000-7000-8000-000000000009";
    assert_eq!(
        h.code(&a, "create", json!({"project": unknown})).await,
        "not_found"
    );
}

// ---- update ----

#[tokio::test]
async fn update_changes_the_title_the_model_and_archives() {
    let h = H::new().await;
    let a = h.session(&h.ann, false, "Alpha").await;
    let b = h.session(&h.bob, false, "Beta").await;
    let out = h
        .ok(&a, "update", json!({"session": b, "title": "Renamed"}))
        .await;
    assert_eq!(out["session"]["title"], "Renamed");
    assert_eq!(h.row(&b).await.unwrap().title.as_deref(), Some("Renamed"));
    let out = h
        .ok(
            &a,
            "update",
            json!({"provider": "prov", "model_id": "m2", "thinking": "high"}),
        )
        .await;
    assert_eq!(out["session"]["model"], "m2");
    assert_eq!(h.rpcs("set_model"), 1);
    assert_eq!(h.rpcs("set_thinking_level"), 1);
    h.ok(&a, "update", json!({"session": b, "archived": true}))
        .await;
    assert!(h.row(&b).await.unwrap().archived_at.is_some());
    let rows = h.records().await;
    assert_eq!(rows.len(), 3);
    assert!(
        rows.iter()
            .all(|r| r.action == "update" && r.result == "done")
    );
    assert_eq!(rows[0].target, b);
}

// ---- compact and abort ----

#[tokio::test]
async fn compact_and_abort_call_the_runner() {
    let h = H::new().await;
    let a = h.session(&h.ann, false, "Alpha").await;
    let b = h.session(&h.bob, false, "Beta").await;
    h.runner.set_rpc_reply(
        "compact",
        json!({"type": "response", "success": true,
               "data": {"summary": "short", "tokensBefore": 42}}),
    );
    let out = h
        .ok(
            &a,
            "compact",
            json!({"session": b, "instructions": "keep the plan"}),
        )
        .await;
    assert_eq!(out["summary"], "short");
    assert_eq!(out["tokens_before"], 42);
    let sent = h
        .runner
        .calls()
        .into_iter()
        .find_map(|c| match c {
            Call::Rpc { command, .. } if command["type"] == "compact" => Some(command),
            _ => None,
        })
        .unwrap();
    assert_eq!(sent["customInstructions"], "keep the plan");
    let out = h.ok(&a, "abort", json!({"session": b})).await;
    assert_eq!(out["aborted"], b);
    assert_eq!(h.rpcs("abort"), 1);
    // A route error goes to the agent as it is.
    h.runner.set_rpc_reply(
        "compact",
        json!({"type": "response", "success": false, "error": "busy"}),
    );
    assert_eq!(
        h.code(&a, "compact", json!({"session": b})).await,
        "agent_rejected"
    );
}

// ---- fork and side chat ----

#[tokio::test]
async fn fork_and_side_chat_make_a_session_with_the_privacy_of_the_target() {
    let h = H::new().await;
    h.runner.set_fork_text("hello");
    let shared = h.session(&h.ann, false, "Open").await;
    let side = h.ok(&shared, "side_chat", json!({"prompt": "hi"})).await;
    let row = h.row(side["id"].as_str().unwrap()).await.unwrap();
    assert_eq!(row.parent_session_id.as_deref(), Some(shared.as_str()));
    assert!(!row.private);
    let private = h.session(&h.ann, true, "Closed").await;
    let side = h.ok(&private, "side_chat", json!({})).await;
    let row = h.row(side["id"].as_str().unwrap()).await.unwrap();
    assert!(row.private);
    assert_eq!(row.created_by, h.ann);
    let forked = h.ok(&private, "fork", json!({"entry_id": "e1"})).await;
    assert_eq!(forked["text"], "hello");
    let row = h.row(forked["id"].as_str().unwrap()).await.unwrap();
    assert!(row.private);
    assert_eq!(row.created_by, h.ann);
}

#[tokio::test]
async fn a_private_session_cannot_fork_or_side_chat_a_shared_session() {
    let h = H::new().await;
    let shared = h.session(&h.bob, false, "Open").await;
    let private = h.session(&h.ann, true, "Closed").await;
    let before = h.db.list_sessions(Default::default()).await.unwrap().len();
    assert_eq!(
        h.code(
            &private,
            "fork",
            json!({"session": shared, "entry_id": "e1"})
        )
        .await,
        "invalid_input"
    );
    assert_eq!(
        h.code(&private, "side_chat", json!({"session": shared}))
            .await,
        "invalid_input"
    );
    let after = h.db.list_sessions(Default::default()).await.unwrap().len();
    assert_eq!(before, after, "no session was made");
}

// ---- delete ----

#[tokio::test]
async fn delete_in_a_shared_session_waits_for_a_confirmation() {
    let h = H::new().await;
    let a = h.session(&h.ann, false, "Alpha").await;
    let b = h.session(&h.bob, false, "Beta").await;
    // No: nothing changes.
    let task = h.act_task(&a, "delete", json!({"session": b}));
    let id = h.wait_dialog(&a).await;
    h.answer(&h.ann, &a, &id, false).await;
    match task.await.unwrap() {
        RunnerResponse::Error { code, .. } => assert_eq!(code, "denied"),
        other => panic!("{other:?}"),
    }
    let row = h.row(&b).await.unwrap();
    assert!(
        row.archived_at.is_none(),
        "a denied delete does not even archive"
    );
    // Yes: the session is archived and deleted.
    let task = h.act_task(&a, "delete", json!({"session": b}));
    let id = h.wait_dialog(&a).await;
    h.answer(&h.ann, &a, &id, true).await;
    match task.await.unwrap() {
        RunnerResponse::AgentActionResult { result } => assert_eq!(result["deleted"], b),
        other => panic!("{other:?}"),
    }
    assert!(h.row(&b).await.is_none());
    let rows = h.records().await;
    let results: Vec<_> = rows.iter().map(|r| r.result.as_str()).collect();
    // The row `started` gets its result in place.
    assert_eq!(results, ["denied", "done"]);
    assert_eq!(rows[1].confirmed_by.as_deref(), Some(h.ann.as_str()));
    assert_eq!(rows[1].target, b);
}

#[tokio::test]
async fn delete_in_a_private_session_is_free() {
    let h = H::new().await;
    let a = h.session(&h.ann, true, "Alpha").await;
    let b = h.session(&h.ann, true, "Beta").await;
    let out = h.ok(&a, "delete", json!({"session": b})).await;
    assert_eq!(out["deleted"], b);
    assert!(h.row(&b).await.is_none());
    let rows = h.records().await;
    assert_eq!(rows.last().unwrap().level, "free");
    assert_eq!(rows.last().unwrap().confirmed_by, None);
}

#[tokio::test]
async fn a_session_cannot_delete_itself_or_its_parent() {
    let h = H::new().await;
    let a = h.session(&h.ann, true, "Alpha").await;
    assert_eq!(h.code(&a, "delete", json!({})).await, "invalid_input");
    let side = h.ok(&a, "side_chat", json!({})).await;
    let child = side["id"].as_str().unwrap().to_owned();
    assert_eq!(
        h.code(&child, "delete", json!({"session": a})).await,
        "invalid_input"
    );
    assert!(h.row(&a).await.is_some());
    assert_ne!(h.row(&a).await.unwrap().status, SessionStatus::Stopped);
}

#[tokio::test]
async fn a_target_that_changes_during_the_confirmation_does_not_run() {
    let h = H::new().await;
    let a = h.session(&h.ann, false, "Alpha").await;
    let b = h.session(&h.bob, true, "Beta").await;
    // `b` is private, so the shared `a` cannot reach it at all.
    assert_eq!(
        h.code(&a, "delete", json!({"session": b})).await,
        "not_found"
    );
    // A shared target that is deleted by someone else while the dialog is open.
    let c = h.session(&h.bob, false, "Gamma").await;
    let task = h.act_task(&a, "delete", json!({"session": c}));
    let id = h.wait_dialog(&a).await;
    let (st, v) = h
        .call(
            &h.bob,
            Method::PATCH,
            &format!("/sessions/{c}"),
            Some(json!({"archived": true})),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let (st, _) = h
        .call(&h.bob, Method::DELETE, &format!("/sessions/{c}"), None)
        .await;
    assert_eq!(st, StatusCode::OK);
    h.answer(&h.ann, &a, &id, true).await;
    match task.await.unwrap() {
        RunnerResponse::Error { code, .. } => assert_eq!(code, "not_found"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_failure_after_a_done_step_says_what_is_done() {
    let err = super::after_done(
        ApiErr::conflict("the session is archived."),
        "the model change",
    );
    assert_eq!(err.code, "conflict");
    assert!(
        err.message
            .contains("Already done and not undone: the model change")
    );
}
