//! Tests of the core of the agent actions (WI-158): the user, the levels, the confirmation, the
//! record and the call that goes around the extension. They use the fake runner and the tool
//! `perry_test`, which changes nothing. All data is synthetic.

use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::Request;
use axum::http::{Method, StatusCode};
use axum::middleware::{Next, from_fn};
use axum::response::Response;
use http_body_util::BodyExt;
use perry_protocol::SessionStatus as WireStatus;
use perry_protocol::runner::{RunnerRequest, RunnerResponse};
use perry_protocol::{SessionId, WorkspaceId};
use serde_json::{Value, json};
use tower::ServiceExt;

use super::confirm::ID_PREFIX;
use super::test_tool::executed;
use crate::api::fake::{Call, FakeRunner};
use crate::api::runner::RunnerEvent;
use crate::api::{ApiConfig, AppState, RunnerRequestHandler, router};
use crate::db::{Db, OidcLogin, SecretsKey, SessionStatus};
use crate::identity::{AuthMethod, AuthenticatedUser};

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

struct H {
    db: Db,
    runner: Arc<FakeRunner>,
    state: AppState,
    app: Router,
    /// The owner of the workspace.
    owner: String,
    /// Editors.
    ann: String,
    bob: String,
    /// A viewer.
    viewer: String,
    /// An instance admin who is not a member.
    admin: String,
    ws: String,
    project: String,
}

async fn make_user(db: &Db, name: &str, is_admin: bool) -> String {
    db.upsert_user_from_oidc(OidcLogin {
        issuer: "test".to_owned(),
        sub: name.to_owned(),
        email: Some(format!("{name}@example.test")),
        display_name: Some(name.to_owned()),
        is_admin,
    })
    .await
    .unwrap()
    .id
}

/// A marker that no other test uses.
fn marker(name: &str) -> String {
    format!("{name}-{}", uuid::Uuid::now_v7())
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
        let owner = make_user(&db, "owner", false).await;
        let ann = make_user(&db, "ann", false).await;
        let bob = make_user(&db, "bob", false).await;
        let viewer = make_user(&db, "viewer", false).await;
        let admin = make_user(&db, "root", true).await;
        let mut h = Self {
            db,
            runner,
            state,
            app,
            owner: owner.clone(),
            ann: ann.clone(),
            bob: bob.clone(),
            viewer: viewer.clone(),
            admin,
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
        for (who, role) in [(&ann, "editor"), (&bob, "editor"), (&viewer, "viewer")] {
            let (st, v) = h
                .call(
                    &owner,
                    Method::POST,
                    &format!("/workspaces/{}/members", h.ws),
                    Some(json!({"user_id": who, "role": role})),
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

    /// A session of the project, made by `who`. `private` makes it private.
    async fn session(&self, who: &str, private: bool) -> String {
        let (st, v) = self
            .call(
                who,
                Method::POST,
                &format!("/projects/{}/sessions", self.project),
                Some(json!({"mode": "checkout", "model": "m0", "title": "Work",
                    "private": private})),
            )
            .await;
        assert_eq!(st, StatusCode::CREATED, "{v}");
        v["id"].as_str().unwrap().to_owned()
    }

    /// A prompt of a user, as the prompt route records it.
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

    async fn act(&self, session: &str, tool: &str, action: &str, args: Value) -> RunnerResponse {
        self.state
            .handle(
                self.wid(),
                RunnerRequest::AgentAction {
                    session_id: session.parse().unwrap(),
                    tool: tool.to_owned(),
                    action: action.to_owned(),
                    args,
                },
            )
            .await
    }

    /// The call as a task, so that a test can answer the dialog.
    fn act_task(
        &self,
        session: &str,
        action: &str,
        args: Value,
    ) -> tokio::task::JoinHandle<RunnerResponse> {
        let state = self.state.clone();
        let ws = self.wid();
        let session: SessionId = session.parse().unwrap();
        let action = action.to_owned();
        tokio::spawn(async move {
            state
                .handle(
                    ws,
                    RunnerRequest::AgentAction {
                        session_id: session,
                        tool: "perry_test".to_owned(),
                        action,
                        args,
                    },
                )
                .await
        })
    }

    /// Wait until the session has `count` open confirmations. Returns their ids.
    async fn open(&self, session: &str, count: usize) -> Vec<String> {
        let sid: SessionId = session.parse().unwrap();
        for _ in 0..1000 {
            let ids = self.state.agent_confirms.open_ids(sid);
            if ids.len() == count {
                if count > 0 {
                    self.wait_status(session, SessionStatus::WaitingUi).await;
                }
                return ids;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("the session has no {count} open confirmations");
    }

    async fn answer(
        &self,
        who: &str,
        session: &str,
        request_id: &str,
        body: Value,
    ) -> (StatusCode, Value) {
        let mut body = body;
        body["request_id"] = json!(request_id);
        self.call(
            who,
            Method::POST,
            &format!("/sessions/{session}/ui-response"),
            Some(body),
        )
        .await
    }

    async fn status(&self, session: &str) -> SessionStatus {
        self.db.get_session(session).await.unwrap().unwrap().status
    }

    async fn wait_status(&self, session: &str, want: SessionStatus) {
        for _ in 0..1000 {
            if self.status(session).await == want {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("the session did not get the status {want:?}");
    }

    async fn records(&self) -> Vec<crate::db::AgentActionRow> {
        let mut rows = self.db.list_agent_actions(&self.ws, 100).await.unwrap();
        rows.reverse();
        rows
    }

    fn ui_response_calls(&self) -> usize {
        self.runner
            .calls()
            .iter()
            .filter(|c| matches!(c, Call::UiResponse { .. }))
            .count()
    }
}

fn error_code(r: &RunnerResponse) -> &str {
    match r {
        RunnerResponse::Error { code, .. } => code,
        other => panic!("expected an error, got {other:?}"),
    }
}

fn result(r: RunnerResponse) -> Value {
    match r {
        RunnerResponse::AgentActionResult { result } => result,
        other => panic!("expected a result, got {other:?}"),
    }
}

// ---- the user (design-v10 section 3) ----

#[tokio::test]
async fn a_private_session_has_its_owner_as_user() {
    let h = H::new().await;
    let s = h.session(&h.ann, true).await;
    // A prompt of another person does not change the user of a private session.
    h.prompt(&s, &h.bob).await;
    let m = marker("private-user");
    let r = result(h.act(&s, "perry_test", "free", json!({"marker": m})).await);
    assert_eq!(r["user"], h.ann);
    assert_eq!(executed(&m), 1);
}

#[tokio::test]
async fn a_shared_session_has_the_user_of_the_last_prompt() {
    let h = H::new().await;
    let s = h.session(&h.ann, false).await;
    h.prompt(&s, &h.ann).await;
    tokio::time::sleep(Duration::from_millis(3)).await;
    h.prompt(&s, &h.bob).await;
    let m = marker("shared-user");
    let r = result(h.act(&s, "perry_test", "free", json!({"marker": m})).await);
    assert_eq!(
        r["user"], h.bob,
        "the user of the last prompt, not the creator"
    );
    tokio::time::sleep(Duration::from_millis(3)).await;
    h.prompt(&s, &h.ann).await;
    let r = result(h.act(&s, "perry_test", "free", json!({"marker": m})).await);
    assert_eq!(r["user"], h.ann);
}

#[tokio::test]
async fn a_shared_session_without_a_prompt_has_no_user_and_no_call() {
    let h = H::new().await;
    let s = h.session(&h.ann, false).await;
    let m = marker("no-user");
    let r = h.act(&s, "perry_test", "free", json!({"marker": m})).await;
    assert_eq!(error_code(&r), "forbidden");
    assert_eq!(executed(&m), 0);
    // A prompt of the system user does not count.
    h.prompt(&s, crate::db::SYSTEM_USER_ID).await;
    let r = h.act(&s, "perry_test", "free", json!({"marker": m})).await;
    assert_eq!(error_code(&r), "forbidden");
    assert!(h.records().await.is_empty(), "no user, so no row");
}

#[tokio::test]
async fn a_child_session_has_the_user_of_its_root() {
    let h = H::new().await;
    let root = h.session(&h.ann, false).await;
    h.prompt(&root, &h.ann).await;
    let child = h.session(&h.owner, false).await;
    // The child came from the turn of the root. Its own prompts name the owner of the root
    // (a delegate gets its prompt from `created_by`), which is not the person who steered.
    sqlx::query("UPDATE sessions SET parent_session_id = ? WHERE id = ?")
        .bind(&root)
        .bind(&child)
        .execute(h.db.pool())
        .await
        .unwrap();
    h.prompt(&child, &h.owner).await;
    let m = marker("child-user");
    let r = result(
        h.act(&child, "perry_test", "free", json!({"marker": m}))
            .await,
    );
    assert_eq!(r["user"], h.ann);
}

#[tokio::test]
async fn a_session_of_another_workspace_or_an_unknown_session_is_not_found() {
    let h = H::new().await;
    let s = h.session(&h.ann, true).await;
    let m = marker("workspace");
    let other: WorkspaceId = "00000000-0000-7000-8000-000000000001".parse().unwrap();
    let r = h
        .state
        .handle(
            other,
            RunnerRequest::AgentAction {
                session_id: s.parse().unwrap(),
                tool: "perry_test".into(),
                action: "free".into(),
                args: json!({"marker": m}),
            },
        )
        .await;
    assert_eq!(error_code(&r), "not_found");
    let unknown = "00000000-0000-7000-8000-000000000002";
    let r = h
        .act(unknown, "perry_test", "free", json!({"marker": m}))
        .await;
    assert_eq!(error_code(&r), "not_found");
    assert_eq!(executed(&m), 0);
}

// ---- the levels (design-v10 section 4.1) ----

#[tokio::test]
async fn a_free_action_runs_at_once_and_has_a_record() {
    let h = H::new().await;
    let s = h.session(&h.ann, false).await;
    h.prompt(&s, &h.ann).await;
    let m = marker("free");
    let r = result(h.act(&s, "perry_test", "free", json!({"marker": m})).await);
    assert_eq!(r["level"], "free");
    assert_eq!(executed(&m), 1);
    let rows = h.records().await;
    assert_eq!(rows.len(), 1);
    let row = &rows[0];
    assert_eq!(
        (row.tool.as_str(), row.action.as_str(), row.result.as_str()),
        ("perry_test", "free", "done")
    );
    assert_eq!(row.user_id, h.ann);
    assert_eq!(row.session_id, s);
    assert_eq!(row.workspace_id, h.ws);
    assert_eq!(row.target, format!("test:{m}"));
    assert_eq!(row.level, "free");
    assert_eq!(row.confirmed_by, None);
    // No dialog was made.
    assert_eq!(h.state.agent_confirms.open_ids(s.parse().unwrap()).len(), 0);
}

#[tokio::test]
async fn a_read_has_no_record() {
    let h = H::new().await;
    let s = h.session(&h.ann, true).await;
    let m = marker("read");
    result(h.act(&s, "perry_test", "read", json!({"marker": m})).await);
    assert_eq!(executed(&m), 1);
    assert!(h.records().await.is_empty());
}

#[tokio::test]
async fn a_private_session_does_not_confirm_a_gated_action() {
    let h = H::new().await;
    let s = h.session(&h.ann, true).await;
    let m = marker("gated-private");
    let r = result(h.act(&s, "perry_test", "gated", json!({"marker": m})).await);
    assert_eq!(r["level"], "free");
    assert_eq!(executed(&m), 1);
    assert_eq!(h.records().await[0].confirmed_by, None);
}

#[tokio::test]
async fn level_no_refuses_and_records_the_refusal() {
    let h = H::new().await;
    for private in [false, true] {
        let s = h.session(&h.ann, private).await;
        h.prompt(&s, &h.ann).await;
        let m = marker("never");
        let r = h.act(&s, "perry_test", "never", json!({"marker": m})).await;
        assert_eq!(error_code(&r), "forbidden");
        assert_eq!(executed(&m), 0);
    }
    let rows = h.records().await;
    assert_eq!(rows.len(), 2);
    for row in rows {
        assert_eq!(row.result, "refused");
        assert_eq!(row.level, "no");
        assert_eq!(row.target, "-");
        assert_eq!(row.confirmed_by, None);
    }
}

#[tokio::test]
async fn an_unknown_tool_or_action_is_refused() {
    let h = H::new().await;
    let s = h.session(&h.ann, true).await;
    for (tool, action) in [
        ("perry_test", "nope"),
        ("perry_members", "list"),
        ("", ""),
        // The table has no row, so the tool is not asked.
        ("perry_config", "workspace.members.set"),
        ("perry_config", "set"),
    ] {
        let r = h.act(&s, tool, action, json!({})).await;
        assert_eq!(error_code(&r), "invalid_input", "{tool} {action}");
    }
}

#[tokio::test]
async fn the_tools_have_no_actions_yet() {
    // WI-159 to WI-161 add them. Until then a row has no code and the call is unsupported,
    // before a question or a record.
    let h = H::new().await;
    // The owner has the rights of all three tools.
    let s = h.session(&h.owner, false).await;
    h.prompt(&s, &h.owner).await;
    for (tool, action) in [
        ("perry_session", "delete"),
        ("perry_config", "workspace.env.set"),
        ("perry_schedule", "create"),
    ] {
        let r = h.act(&s, tool, action, json!({})).await;
        assert_eq!(error_code(&r), "unsupported", "{tool} {action}");
    }
    assert_eq!(h.state.agent_confirms.open_ids(s.parse().unwrap()).len(), 0);
    assert!(h.records().await.is_empty());
}

#[tokio::test]
async fn a_missing_right_refuses_and_is_recorded() {
    let h = H::new().await;
    // An editor cannot manage secrets. A viewer cannot use sessions (for a shared session,
    // the viewer must have prompted it, so the viewer is the user).
    let s = h.session(&h.ann, true).await;
    let m = marker("right");
    let r = h
        .act(&s, "perry_test", "secret_right", json!({"marker": m}))
        .await;
    assert_eq!(error_code(&r), "forbidden");
    assert_eq!(executed(&m), 0);
    let shared = h.session(&h.ann, false).await;
    h.prompt(&shared, &h.viewer).await;
    let r = h
        .act(&shared, "perry_test", "free", json!({"marker": m}))
        .await;
    assert_eq!(error_code(&r), "forbidden");
    assert_eq!(executed(&m), 0);
    let rows = h.records().await;
    assert_eq!(rows.len(), 2);
    assert!(rows.iter().all(|r| r.result == "refused"));
    // The owner has the right.
    let own = h.session(&h.owner, true).await;
    result(
        h.act(&own, "perry_test", "secret_right", json!({"marker": m}))
            .await,
    );
    assert_eq!(executed(&m), 1);
}

#[tokio::test]
async fn the_agent_never_gets_more_than_its_user() {
    // A shared session that an owner created, steered by an editor: the editor is the user,
    // so the right of the owner does not help.
    let h = H::new().await;
    let s = h.session(&h.owner, false).await;
    h.prompt(&s, &h.owner).await;
    h.prompt(&s, &h.ann).await;
    let m = marker("less");
    let r = h
        .act(&s, "perry_test", "secret_right", json!({"marker": m}))
        .await;
    assert_eq!(error_code(&r), "forbidden");
    assert_eq!(executed(&m), 0);
}

#[tokio::test]
async fn an_instance_action_needs_an_admin_and_a_private_session() {
    let h = H::new().await;
    // Shared session of an admin: no.
    let shared = h.session(&h.admin, false).await;
    h.prompt(&shared, &h.admin).await;
    let m = marker("instance");
    let r = h
        .act(&shared, "perry_test", "admin_only", json!({"marker": m}))
        .await;
    assert_eq!(error_code(&r), "forbidden");
    // Private session of a user who is not an admin: no right.
    let private = h.session(&h.owner, true).await;
    let r = h
        .act(&private, "perry_test", "admin_only", json!({"marker": m}))
        .await;
    assert_eq!(error_code(&r), "forbidden");
    assert_eq!(executed(&m), 0);
    // Private session of an admin: a confirmation.
    let mine = h.session(&h.admin, true).await;
    let task = h.act_task(&mine, "admin_only", json!({"marker": m}));
    let ids = h.open(&mine, 1).await;
    let (st, v) = h
        .answer(&h.admin, &mine, &ids[0], json!({"confirmed": true}))
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let r = result(task.await.unwrap());
    assert_eq!(r["level"], "confirm");
    assert_eq!(executed(&m), 1);
}

// ---- the confirmation (design-v10 section 5) ----

#[tokio::test]
async fn confirm_allow_runs_the_action() {
    let h = H::new().await;
    let s = h.session(&h.ann, false).await;
    h.prompt(&s, &h.ann).await;
    let m = marker("allow");
    let task = h.act_task(&s, "gated", json!({"marker": m}));
    let ids = h.open(&s, 1).await;
    assert!(ids[0].starts_with(ID_PREFIX));
    // Nothing ran, and the session waits for the user.
    assert_eq!(executed(&m), 0);
    assert_eq!(h.status(&s).await, SessionStatus::WaitingUi);
    assert!(h.state.hub.has_pending_ui(s.parse().unwrap()));
    let (st, v) = h
        .answer(&h.ann, &s, &ids[0], json!({"confirmed": true}))
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let r = result(task.await.unwrap());
    assert_eq!(r["level"], "confirm");
    assert_eq!(executed(&m), 1);
    h.wait_status(&s, SessionStatus::Running).await;
    assert!(!h.state.hub.has_pending_ui(s.parse().unwrap()));
    let rows = h.records().await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].result, "done");
    assert_eq!(rows[0].level, "confirm");
    assert_eq!(rows[0].confirmed_by.as_deref(), Some(h.ann.as_str()));
    // The runner did not see the dialog or the answer.
    assert_eq!(h.ui_response_calls(), 0);
}

#[tokio::test]
async fn confirm_deny_changes_nothing() {
    let h = H::new().await;
    let s = h.session(&h.ann, false).await;
    h.prompt(&s, &h.ann).await;
    for body in [json!({"confirmed": false}), json!({"cancelled": true})] {
        let m = marker("deny");
        let task = h.act_task(&s, "gated", json!({"marker": m}));
        let ids = h.open(&s, 1).await;
        let (st, _) = h.answer(&h.ann, &s, &ids[0], body).await;
        assert_eq!(st, StatusCode::OK);
        let r = task.await.unwrap();
        assert_eq!(error_code(&r), "denied");
        assert_eq!(executed(&m), 0);
    }
    let rows = h.records().await;
    assert_eq!(rows.len(), 2);
    assert!(rows.iter().all(|r| r.result == "denied"));
    assert!(rows.iter().all(|r| r.confirmed_by.is_none()));
    h.wait_status(&s, SessionStatus::Running).await;
}

#[tokio::test]
async fn confirm_timeout_changes_nothing() {
    let h = H::new().await;
    h.state.agent_confirms.set_wait(Duration::from_millis(80));
    let s = h.session(&h.ann, false).await;
    h.prompt(&s, &h.ann).await;
    let m = marker("timeout");
    let r = h.act(&s, "perry_test", "gated", json!({"marker": m})).await;
    assert_eq!(error_code(&r), "timeout");
    assert_eq!(executed(&m), 0);
    let sid: SessionId = s.parse().unwrap();
    assert!(!h.state.hub.has_pending_ui(sid));
    assert!(h.state.agent_confirms.open_ids(sid).is_empty());
    assert_eq!(h.records().await[0].result, "timeout");
    h.wait_status(&s, SessionStatus::Running).await;
}

#[tokio::test]
async fn the_wait_is_ten_minutes() {
    assert_eq!(super::confirm::CONFIRM_WAIT, Duration::from_secs(600));
    let confirms = super::confirm::Confirmations::default();
    assert_eq!(confirms.wait(), Duration::from_secs(600));
}

#[tokio::test]
async fn a_wrong_user_cannot_answer() {
    let h = H::new().await;
    let s = h.session(&h.ann, false).await;
    h.prompt(&s, &h.ann).await;
    let m = marker("wrong-user");
    let task = h.act_task(&s, "gated", json!({"marker": m}));
    let ids = h.open(&s, 1).await;
    // Another editor, the workspace owner and an instance admin: none of them is the user.
    for who in [&h.bob, &h.owner, &h.admin] {
        let (st, v) = h.answer(who, &s, &ids[0], json!({"confirmed": true})).await;
        assert_eq!(st, StatusCode::FORBIDDEN, "{v}");
    }
    // A viewer can see the session but not answer.
    let (st, _) = h
        .answer(&h.viewer, &s, &ids[0], json!({"confirmed": true}))
        .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    // The request is still open, and nothing ran.
    assert_eq!(executed(&m), 0);
    assert_eq!(h.state.agent_confirms.open_ids(s.parse().unwrap()).len(), 1);
    // A no from the wrong user does not close it either.
    let (st, _) = h
        .answer(&h.bob, &s, &ids[0], json!({"confirmed": false}))
        .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    assert!(!task.is_finished());
    // The user answers.
    let (st, _) = h
        .answer(&h.ann, &s, &ids[0], json!({"confirmed": true}))
        .await;
    assert_eq!(st, StatusCode::OK);
    result(task.await.unwrap());
    assert_eq!(executed(&m), 1);
}

#[tokio::test]
async fn a_user_who_cannot_see_a_private_session_gets_404() {
    let h = H::new().await;
    let s = h.session(&h.ann, true).await;
    // The owner confirms their own action in a private session.
    let m = marker("private-confirm");
    let task = h.act_task(&s, "always_confirm", json!({"marker": m}));
    let ids = h.open(&s, 1).await;
    let (st, _) = h
        .answer(&h.bob, &s, &ids[0], json!({"confirmed": true}))
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = h
        .answer(&h.ann, &s, &ids[0], json!({"confirmed": true}))
        .await;
    assert_eq!(st, StatusCode::OK);
    result(task.await.unwrap());
}

#[tokio::test]
async fn a_second_answer_gets_a_conflict() {
    let h = H::new().await;
    let s = h.session(&h.ann, false).await;
    h.prompt(&s, &h.ann).await;
    let m = marker("double");
    let task = h.act_task(&s, "gated", json!({"marker": m}));
    let ids = h.open(&s, 1).await;
    let (a, b) = tokio::join!(
        h.answer(&h.ann, &s, &ids[0], json!({"confirmed": true})),
        h.answer(&h.ann, &s, &ids[0], json!({"confirmed": false})),
    );
    let mut codes = [a.0, b.0];
    codes.sort();
    assert_eq!(codes, [StatusCode::OK, StatusCode::CONFLICT], "{a:?} {b:?}");
    let r = task.await.unwrap();
    // The first answer decided. The call ran once or not at all.
    assert!(executed(&m) <= 1);
    assert_eq!(
        matches!(r, RunnerResponse::AgentActionResult { .. }),
        executed(&m) == 1
    );
    // A late answer after the end.
    let (st, v) = h
        .answer(&h.ann, &s, &ids[0], json!({"confirmed": true}))
        .await;
    assert_eq!(st, StatusCode::CONFLICT, "{v}");
    assert_eq!(v["code"], "ui_not_pending");
}

#[tokio::test]
async fn an_answer_with_a_value_is_refused_and_a_server_id_never_goes_to_the_runner() {
    let h = H::new().await;
    let s = h.session(&h.ann, false).await;
    h.prompt(&s, &h.ann).await;
    let m = marker("value");
    h.state.agent_confirms.set_wait(Duration::from_millis(400));
    let task = h.act_task(&s, "gated", json!({"marker": m}));
    let ids = h.open(&s, 1).await;
    let (st, _) = h.answer(&h.ann, &s, &ids[0], json!({"value": "yes"})).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    // An id of the server that nothing waits for: 409, and not a call to the runner.
    let (st, _) = h
        .answer(
            &h.ann,
            &s,
            &format!("{ID_PREFIX}00000000"),
            json!({"confirmed": true}),
        )
        .await;
    assert_eq!(st, StatusCode::CONFLICT);
    assert_eq!(h.ui_response_calls(), 0);
    let r = task.await.unwrap();
    assert_eq!(error_code(&r), "timeout");
    assert_eq!(executed(&m), 0);
}

#[tokio::test]
async fn arguments_cannot_skip_the_confirmation() {
    // A call that goes around the extension is the same request that the extension sends: the
    // runner loopback gives `tool`, `action` and `args` and nothing else. The server has no
    // field or argument that says "confirmed", so a made-up one changes nothing.
    let h = H::new().await;
    h.state.agent_confirms.set_wait(Duration::from_millis(60));
    let s = h.session(&h.ann, false).await;
    h.prompt(&s, &h.ann).await;
    for extra in [
        json!({"confirmed": true}),
        json!({"confirm": true}),
        json!({"_confirmed": true}),
        json!({"level": "free"}),
        json!({"user": h.owner}),
        json!({"session": "x", "workspace": "y"}),
    ] {
        let m = marker("skip");
        let mut args = extra.clone();
        args["marker"] = json!(m);
        let r = h.act(&s, "perry_test", "gated", args).await;
        assert_eq!(error_code(&r), "timeout", "{extra}");
        assert_eq!(executed(&m), 0);
    }
}

#[tokio::test]
async fn the_runner_loopback_request_gets_the_checks() {
    // The same request, decoded from the wire form that the runner sends.
    let h = H::new().await;
    h.state.agent_confirms.set_wait(Duration::from_millis(60));
    let s = h.session(&h.ann, false).await;
    h.prompt(&s, &h.ann).await;
    let m = marker("wire");
    let request: RunnerRequest = serde_json::from_value(json!({
        "type": "agent_action", "session_id": s, "tool": "perry_test", "action": "gated",
        "args": {"marker": m},
    }))
    .unwrap();
    let r = h.state.handle(h.wid(), request).await;
    assert_eq!(error_code(&r), "timeout");
    assert_eq!(executed(&m), 0);
}

#[tokio::test]
async fn the_action_waits_for_each_of_two_dialogs() {
    let h = H::new().await;
    let s = h.session(&h.ann, false).await;
    h.prompt(&s, &h.ann).await;
    let (m1, m2) = (marker("two-a"), marker("two-b"));
    let t1 = h.act_task(&s, "gated", json!({"marker": m1}));
    let t2 = h.act_task(&s, "gated", json!({"marker": m2}));
    let ids = h.open(&s, 2).await;
    assert_ne!(ids[0], ids[1]);
    // Find which id belongs to which call: answer the first id with yes and the other with no.
    let (st, _) = h
        .answer(&h.ann, &s, &ids[0], json!({"confirmed": true}))
        .await;
    assert_eq!(st, StatusCode::OK);
    // One dialog is open, so the session still waits.
    h.open(&s, 1).await;
    assert_eq!(h.status(&s).await, SessionStatus::WaitingUi);
    let (st, _) = h
        .answer(&h.ann, &s, &ids[1], json!({"confirmed": false}))
        .await;
    assert_eq!(st, StatusCode::OK);
    let (r1, r2) = (t1.await.unwrap(), t2.await.unwrap());
    let ran = [&r1, &r2]
        .iter()
        .filter(|r| matches!(r, RunnerResponse::AgentActionResult { .. }))
        .count();
    assert_eq!(ran, 1, "one yes and one no");
    assert_eq!(executed(&m1) + executed(&m2), 1);
    h.wait_status(&s, SessionStatus::Running).await;
}

#[tokio::test]
async fn the_end_of_the_session_cancels_the_wait() {
    let h = H::new().await;
    let s = h.session(&h.ann, false).await;
    h.prompt(&s, &h.ann).await;
    let m = marker("stop");
    let task = h.act_task(&s, "gated", json!({"marker": m}));
    h.open(&s, 1).await;
    // The runner says that the turn ended (an abort or a stop).
    h.runner.emit(RunnerEvent::SessionState {
        workspace_id: h.wid(),
        session_id: s.parse().unwrap(),
        status: WireStatus::Idle,
        process_alive: true,
        last_seq: 1,
    });
    let r = task.await.unwrap();
    assert_eq!(error_code(&r), "cancelled");
    assert_eq!(executed(&m), 0);
    assert!(!h.state.hub.has_pending_ui(s.parse().unwrap()));
    assert_eq!(h.records().await[0].result, "cancelled");
}

#[tokio::test]
async fn the_loss_of_the_runner_connection_cancels_the_wait() {
    let h = H::new().await;
    let s = h.session(&h.ann, false).await;
    h.prompt(&s, &h.ann).await;
    let m = marker("disconnect");
    let task = h.act_task(&s, "gated", json!({"marker": m}));
    h.open(&s, 1).await;
    h.state.request_handler().runner_disconnected(h.wid());
    let r = task.await.unwrap();
    assert_eq!(error_code(&r), "cancelled");
    assert_eq!(executed(&m), 0);
}

#[tokio::test]
async fn a_dropped_call_leaves_no_dialog() {
    let h = H::new().await;
    let s = h.session(&h.ann, false).await;
    h.prompt(&s, &h.ann).await;
    let m = marker("drop");
    let task = h.act_task(&s, "gated", json!({"marker": m}));
    h.open(&s, 1).await;
    task.abort();
    let sid: SessionId = s.parse().unwrap();
    for _ in 0..1000 {
        if !h.state.hub.has_pending_ui(sid) && h.state.agent_confirms.open_ids(sid).is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert!(!h.state.hub.has_pending_ui(sid));
    assert!(h.state.agent_confirms.open_ids(sid).is_empty());
    assert_eq!(executed(&m), 0);
    h.wait_status(&s, SessionStatus::Running).await;
}

#[tokio::test]
async fn a_status_event_of_the_runner_keeps_the_dialog() {
    let h = H::new().await;
    let s = h.session(&h.ann, false).await;
    h.prompt(&s, &h.ann).await;
    let m = marker("running-event");
    let task = h.act_task(&s, "gated", json!({"marker": m}));
    let ids = h.open(&s, 1).await;
    let sid: SessionId = s.parse().unwrap();
    h.runner.emit(RunnerEvent::SessionState {
        workspace_id: h.wid(),
        session_id: sid,
        status: WireStatus::Running,
        process_alive: true,
        last_seq: 2,
    });
    // Let the pump handle the event. The dialog and the status stay.
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(h.state.hub.has_pending_ui(sid));
    assert_eq!(h.status(&s).await, SessionStatus::WaitingUi);
    let (st, _) = h
        .answer(&h.ann, &s, &ids[0], json!({"confirmed": true}))
        .await;
    assert_eq!(st, StatusCode::OK);
    result(task.await.unwrap());
    assert_eq!(executed(&m), 1);
}

#[tokio::test]
async fn a_pi_dialog_and_a_server_dialog_share_the_waiting_status() {
    let h = H::new().await;
    let s = h.session(&h.ann, false).await;
    h.prompt(&s, &h.ann).await;
    let sid: SessionId = s.parse().unwrap();
    // A dialog of pi.
    h.runner.emit(RunnerEvent::UiRequest {
        workspace_id: h.wid(),
        session_id: sid,
        request: json!({"id": "pi-1", "method": "confirm", "title": "ok?"}),
    });
    h.wait_status(&s, SessionStatus::WaitingUi).await;
    let m = marker("pi-and-server");
    let task = h.act_task(&s, "gated", json!({"marker": m}));
    let ids = h.open(&s, 1).await;
    // The server dialog ends. The pi dialog is still open, so the status stays.
    let (st, _) = h
        .answer(&h.ann, &s, &ids[0], json!({"confirmed": true}))
        .await;
    assert_eq!(st, StatusCode::OK);
    result(task.await.unwrap());
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(h.state.hub.has_pending_ui(sid));
    assert_eq!(h.status(&s).await, SessionStatus::WaitingUi);
    // The pi dialog goes to the runner as before.
    let (st, v) = h
        .answer(&h.ann, &s, "pi-1", json!({"confirmed": true}))
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(h.ui_response_calls(), 1);
    h.wait_status(&s, SessionStatus::Running).await;
}

#[tokio::test]
async fn a_change_of_the_user_during_the_wait_refuses_the_action() {
    let h = H::new().await;
    let s = h.session(&h.ann, false).await;
    h.prompt(&s, &h.ann).await;
    let m = marker("user-change");
    let task = h.act_task(&s, "gated", json!({"marker": m}));
    let ids = h.open(&s, 1).await;
    // Another person prompts the session while the dialog is open.
    tokio::time::sleep(Duration::from_millis(3)).await;
    h.prompt(&s, &h.bob).await;
    let (st, _) = h
        .answer(&h.ann, &s, &ids[0], json!({"confirmed": true}))
        .await;
    assert_eq!(st, StatusCode::OK);
    let r = task.await.unwrap();
    assert_eq!(error_code(&r), "forbidden");
    assert_eq!(executed(&m), 0);
    assert_eq!(h.records().await[0].result, "refused");
}

#[tokio::test]
async fn a_lost_right_during_the_wait_refuses_the_action() {
    let h = H::new().await;
    let s = h.session(&h.ann, false).await;
    h.prompt(&s, &h.ann).await;
    let m = marker("right-change");
    let task = h.act_task(&s, "gated", json!({"marker": m}));
    let ids = h.open(&s, 1).await;
    // The owner removes the editor from the workspace.
    let (st, v) = h
        .call(
            &h.owner,
            Method::DELETE,
            &format!("/workspaces/{}/members/{}", h.ws, h.ann),
            None,
        )
        .await;
    assert!(st.is_success(), "{st} {v}");
    let (st, _) = h
        .answer(&h.ann, &s, &ids[0], json!({"confirmed": true}))
        .await;
    // The member can no longer reach the session, or the answer arrives and the action fails.
    if st == StatusCode::OK {
        let r = task.await.unwrap();
        assert_eq!(error_code(&r), "forbidden");
    } else {
        assert_eq!(st, StatusCode::NOT_FOUND);
        h.state.agent_confirms.cancel_session(s.parse().unwrap());
        task.await.unwrap();
    }
    assert_eq!(executed(&m), 0);
}

// ---- the record ----

#[tokio::test]
async fn the_record_has_no_secret_and_no_raw_arguments() {
    let h = H::new().await;
    let s = h.session(&h.ann, true).await;
    let m = marker("redact");
    result(
        h.act(
            &s,
            "perry_test",
            "free",
            json!({"marker": m, "value": "hunter2-synthetic", "token": "tok-synthetic"}),
        )
        .await,
    );
    let r = h
        .act(
            &s,
            "perry_test",
            "never",
            json!({"marker": m, "value": "hunter2-synthetic"}),
        )
        .await;
    assert_eq!(error_code(&r), "forbidden");
    let dump: Vec<String> = sqlx::query_scalar(
        "SELECT id || workspace_id || session_id || user_id || tool || action || target ||
                level || COALESCE(confirmed_by, '') || result || created_at FROM agent_actions",
    )
    .fetch_all(h.db.pool())
    .await
    .unwrap();
    assert_eq!(dump.len(), 2);
    for row in dump {
        assert!(!row.contains("hunter2"), "{row}");
        assert!(!row.contains("tok-synthetic"), "{row}");
    }
}

#[tokio::test]
async fn an_action_that_fails_gets_the_result_failed() {
    let h = H::new().await;
    let s = h.session(&h.ann, true).await;
    let m = marker("fail");
    let r = h
        .act(&s, "perry_test", "free", json!({"marker": m, "fail": true}))
        .await;
    assert_eq!(error_code(&r), "conflict");
    assert_eq!(executed(&m), 0);
    let rows = h.records().await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].result, "failed");
    // A call that the tool refuses in `plan` is not a change, so it has no row.
    let r = h.act(&s, "perry_test", "free", json!({})).await;
    assert_eq!(error_code(&r), "invalid_input");
    assert_eq!(h.records().await.len(), 1);
}

#[tokio::test]
async fn the_record_survives_a_second_migration_run() {
    let h = H::new().await;
    let s = h.session(&h.ann, true).await;
    let m = marker("migrate");
    result(h.act(&s, "perry_test", "free", json!({"marker": m})).await);
    h.db.migrate().await.unwrap();
    assert_eq!(h.records().await.len(), 1);
}

#[tokio::test]
async fn a_private_session_that_becomes_shared_during_the_call_needs_the_question() {
    let h = H::new().await;
    let s = h.session(&h.ann, true).await;
    h.prompt(&s, &h.ann).await;
    let m = marker("became-shared");
    // `gated` is free in a private session and `confirm` in a shared one. The test tool makes
    // the session shared in `plan`. The core checks again and does not run the action.
    let r = h
        .act(
            &s,
            "perry_test",
            "gated",
            json!({"marker": m, "share": true}),
        )
        .await;
    assert_eq!(error_code(&r), "conflict");
    assert_eq!(executed(&m), 0);
    assert!(h.records().await.is_empty());
}

#[tokio::test]
async fn a_cancel_after_the_answer_still_wins() {
    use super::confirm::{AnswerOutcome, Confirmations};
    let confirms = Confirmations::default();
    let ws: WorkspaceId = "00000000-0000-7000-8000-000000000001".parse().unwrap();
    let session: SessionId = "00000000-0000-7000-8000-000000000003".parse().unwrap();
    let mut rx = confirms.register(ws, session, "perry-confirm-x", "u");
    assert_eq!(
        confirms.answer(session, "perry-confirm-x", "u", true),
        AnswerOutcome::Accepted
    );
    assert_eq!(rx.try_recv().ok(), Some(super::confirm::Verdict::Allow));
    assert!(!confirms.was_cancelled(session, "perry-confirm-x"));
    // The runner connection ends after the answer and before the action.
    confirms.cancel_workspace(ws);
    assert!(confirms.was_cancelled(session, "perry-confirm-x"));
}
