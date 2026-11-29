//! Tests of merge back (WI-066): the rules, the pending text, the delivery mark, the recovery,
//! the 409 for steer and the races of design-v4 section 5.0. They use the fake runner.

#![allow(dead_code)] // The harness is a copy of `side_chats.rs`; some helpers are not used here.

use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::extract::Request;
use axum::http::{Method, StatusCode};
use axum::middleware::{Next, from_fn};
use axum::response::Response;
use http_body_util::BodyExt;
use perry_protocol::WorkspaceId;
use perry_server::api::fake::{Call, FakeRunner};
use perry_server::api::runner::RunnerEvent;
use perry_server::api::{ApiConfig, AppState, router};
use perry_server::db::{Db, OidcLogin, SecretsKey};
use perry_server::identity::{AuthMethod, AuthenticatedUser};
use serde_json::{Value, json};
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
    state: AppState,
    app: Router,
    owner: String,
    editor: String,
    viewer: String,
    stranger: String,
    ws: String,
    project: String,
}

async fn user(db: &Db, name: &str) -> String {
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
        let owner = user(&db, "owner").await;
        let editor = user(&db, "editor").await;
        let viewer = user(&db, "viewer").await;
        let stranger = user(&db, "stranger").await;
        let mut h = Self {
            db,
            runner,
            state,
            app,
            owner: owner.clone(),
            editor: editor.clone(),
            viewer: viewer.clone(),
            stranger,
            ws: String::new(),
            project: String::new(),
        };
        let (st, v) = h
            .call(
                &owner,
                Method::POST,
                "/workspaces",
                Some(json!({"slug": "w", "name": "w"})),
            )
            .await;
        assert_eq!(st, StatusCode::CREATED, "{v}");
        h.ws = v["id"].as_str().unwrap().to_owned();
        for (who, role) in [(&editor, "editor"), (&viewer, "viewer")] {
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
                Some(json!({"slug": "p", "name": "p"})),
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

    async fn post(&self, who: &str, path: &str, body: Value) -> (StatusCode, Value) {
        self.call(who, Method::POST, path, Some(body)).await
    }

    async fn get(&self, who: &str, path: &str) -> (StatusCode, Value) {
        self.call(who, Method::GET, path, None).await
    }

    /// The path of the chat create endpoint.
    fn chats(&self) -> String {
        format!("/workspaces/{}/sessions", self.ws)
    }

    /// A chat of the editor (through the API).
    async fn chat(&self, body: Value) -> Value {
        let (st, v) = self.post(&self.editor, &self.chats(), body).await;
        assert_eq!(st, StatusCode::CREATED, "{v}");
        v
    }

    async fn archive(&self, id: &str) {
        let (st, v) = self
            .call(
                &self.owner,
                Method::PATCH,
                &format!("/sessions/{id}"),
                Some(json!({"archived": true})),
            )
            .await;
        assert_eq!(st, StatusCode::OK, "{v}");
    }

    fn wid(&self) -> WorkspaceId {
        self.ws.parse().unwrap()
    }

    /// A session of the project (through the API), made by the editor.
    async fn session(&self, mode: &str) -> Value {
        let (st, v) = self
            .post(
                &self.editor,
                &format!("/projects/{}/sessions", self.project),
                json!({"mode": mode, "model": "m0"}),
            )
            .await;
        assert_eq!(st, StatusCode::CREATED, "{v}");
        v
    }

    /// A side chat of a session, made by the editor.
    async fn side(&self, parent: &str, body: Value) -> Value {
        let (st, v) = self
            .post(
                &self.editor,
                &format!("/sessions/{parent}/side-chats"),
                body,
            )
            .await;
        assert_eq!(st, StatusCode::CREATED, "{v}");
        v
    }

    async fn session_json(&self, id: &str) -> Value {
        let (st, v) = self.get(&self.owner, &format!("/sessions/{id}")).await;
        assert_eq!(st, StatusCode::OK, "{v}");
        v
    }

    async fn child_count(&self, id: &str) -> u64 {
        self.session_json(id).await["child_count"]
            .as_u64()
            .unwrap_or(0)
    }

    async fn set_archived(&self, id: &str, archived: bool) -> (StatusCode, Value) {
        self.call(
            &self.owner,
            Method::PATCH,
            &format!("/sessions/{id}"),
            Some(json!({"archived": archived})),
        )
        .await
    }

    fn starts(&self) -> Vec<perry_server::api::runner::StartSession> {
        self.runner
            .calls()
            .into_iter()
            .filter_map(|c| match c {
                Call::StartSession { request, .. } => Some(request),
                _ => None,
            })
            .collect()
    }

    fn prompts(&self, session: &str) -> usize {
        self.runner
            .calls()
            .iter()
            .filter(|c| {
                matches!(c, Call::Rpc { session: s, command, .. }
                    if s.to_string() == session && command["type"] == "prompt")
            })
            .count()
    }
}

const KEY: &str = "perry_merge_back";

/// A get_entries answer with these entries.
fn entries_reply(entries: Vec<Value>) -> Value {
    json!({"type": "response", "success": true, "data": {"entries": entries, "cursor": null}})
}

fn message(id: &str, role: &str, text: &str) -> Value {
    json!({"type": "message", "id": id, "message": {"role": role, "content": [{"type": "text", "text": text}]}})
}

fn merge_message(merge_id: &str) -> Value {
    json!({"type": "custom_message", "id": "cm", "customType": "perry-merge-back",
           "content": "x", "display": true, "details": {"merge_id": merge_id}})
}

impl H {
    /// The runner answers `get_state` like an idle pi, and `get_entries` with the side chat
    /// transcript: a copied entry `f1` (the fork point), then a question and an answer.
    fn quiet_runner(&self) {
        self.runner.set_rpc_reply(
            "get_state",
            json!({"type": "response", "success": true,
                   "data": {"isStreaming": false, "pendingMessageCount": 0}}),
        );
        self.set_entries(vec![
            message("f0", "user", "PARENT HISTORY"),
            message("f1", "assistant", "parent answer"),
            message("s1", "user", "what changed?"),
            message("s2", "assistant", "the side chat answer"),
        ]);
        self.runner.set_fork_entry_id(Some("f1".to_owned()));
    }

    fn set_entries(&self, entries: Vec<Value>) {
        self.runner
            .set_rpc_reply("get_entries", entries_reply(entries));
    }

    /// Send a runner event of a session.
    fn emit(&self, session: &str, event: Value) {
        self.runner.emit(RunnerEvent::SessionEvent {
            workspace_id: self.wid(),
            session_id: session.parse().unwrap(),
            epoch: None,
            seq: 1,
            event,
        });
    }

    /// The side chat finishes a turn: an `agent_end` event. Waits for the row.
    async fn finish_turn(&self, side: &str) {
        self.emit(side, json!({"type": "agent_end", "willRetry": false}));
        for _ in 0..200 {
            let row = self.db.get_session(side).await.unwrap().unwrap();
            if row.last_run_ended_at.is_some() {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        panic!("the side chat did not get its run end");
    }

    /// A parent and a side chat that finished a turn.
    async fn pair(&self) -> (String, String) {
        self.quiet_runner();
        let parent = self.session("checkout").await;
        let pid = parent["id"].as_str().unwrap().to_owned();
        let side = self.side(&pid, json!({})).await;
        let sid = side["id"].as_str().unwrap().to_owned();
        self.finish_turn(&sid).await;
        (pid, sid)
    }

    async fn merge(&self, side: &str) -> (StatusCode, Value) {
        self.post(
            &self.editor,
            &format!("/sessions/{side}/merge-back"),
            json!({}),
        )
        .await
    }

    async fn cancel(&self, parent: &str) -> (StatusCode, Value) {
        self.call(
            &self.editor,
            Method::DELETE,
            &format!("/sessions/{parent}/pending-merge"),
            None,
        )
        .await
    }

    async fn prompt(&self, id: &str, behavior: &str) -> (StatusCode, Value) {
        self.post(
            &self.editor,
            &format!("/sessions/{id}/prompt"),
            json!({"text": "go on", "behavior": behavior}),
        )
        .await
    }

    async fn pending(&self, parent: &str) -> Option<perry_server::db::SessionMerge> {
        self.db.pending_merge(parent).await.unwrap()
    }

    /// The `prompt` commands that the runner got for a session, with the merge key.
    fn prompt_commands(&self, session: &str) -> Vec<Value> {
        self.runner
            .calls()
            .into_iter()
            .filter_map(|c| match c {
                Call::Rpc {
                    session: s,
                    command,
                    ..
                } if s.to_string() == session && command["type"] == "prompt" => Some(command),
                _ => None,
            })
            .collect()
    }

    async fn set_status(&self, id: &str, status: perry_server::db::SessionStatus) {
        self.db
            .update_session(
                id,
                perry_server::db::UpdateSession {
                    status: Some(status),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
    }

    async fn wait_delivered(&self, parent: &str) {
        for _ in 0..200 {
            if self.pending(parent).await.is_none() {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        panic!("the merge was not marked as delivered");
    }
}

#[tokio::test]
async fn a_merge_stores_the_text_after_the_fork_point_and_shows_on_the_parent() {
    let h = H::new().await;
    let (pid, sid) = h.pair().await;
    let rev_before = h.session_json(&pid).await["rev"].as_u64().unwrap();
    let (st, v) = h.merge(&sid).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    // The answer is the parent. It has the pending merge.
    assert_eq!(v["id"], pid);
    assert_eq!(v["pending_merge"]["side_chat_id"], sid);
    assert_eq!(v["pending_merge"]["title"], "Side chat 1");
    assert!(v["pending_merge"]["created_at"].is_string());
    assert_eq!(
        h.session_json(&pid).await["pending_merge"]["side_chat_id"],
        sid
    );
    // The text has the messages after the fork point, and not the copied history.
    let row = h.pending(&pid).await.unwrap();
    assert!(
        row.text
            .starts_with("Context from side chat \"Side chat 1\":"),
        "{}",
        row.text
    );
    assert!(row.text.contains("User: what changed?"));
    assert!(row.text.contains("Assistant: the side chat answer"));
    assert!(!row.text.contains("PARENT HISTORY"));
    assert!(!row.text.contains("parent answer"));
    assert_eq!(row.created_by, h.editor);
    // The rev of the parent went up, so clients take the update.
    assert!(v["rev"].as_u64().unwrap() > rev_before);
}

#[tokio::test]
async fn the_rules_of_the_merge() {
    let h = H::new().await;
    let (pid, sid) = h.pair().await;

    // Rights: a viewer and a stranger cannot merge.
    let (st, _) = h
        .post(&h.viewer, &format!("/sessions/{sid}/merge-back"), json!({}))
        .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = h
        .post(
            &h.stranger,
            &format!("/sessions/{sid}/merge-back"),
            json!({}),
        )
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    // Only a side chat merges back.
    let (st, _) = h.merge(&pid).await;
    assert_eq!(st, StatusCode::CONFLICT);

    // The side chat must be idle with a finished turn.
    h.set_status(&sid, perry_server::db::SessionStatus::Running)
        .await;
    let (st, v) = h.merge(&sid).await;
    assert_eq!(st, StatusCode::CONFLICT);
    assert_eq!(
        v["message"],
        "Complete a turn in this side chat before you merge it back."
    );
    h.set_status(&sid, perry_server::db::SessionStatus::Idle)
        .await;
    let fresh = h.side(&pid, json!({})).await;
    let (st, v) = h.merge(fresh["id"].as_str().unwrap()).await;
    assert_eq!(
        st,
        StatusCode::CONFLICT,
        "a side chat with no finished turn: {v}"
    );

    // The parent must be idle.
    h.set_status(&pid, perry_server::db::SessionStatus::Running)
        .await;
    let (st, v) = h.merge(&sid).await;
    assert_eq!(st, StatusCode::CONFLICT);
    assert_eq!(
        v["message"],
        "Finish or stop the work of the main session and clear its queue before you merge back."
    );
    h.set_status(&pid, perry_server::db::SessionStatus::Idle)
        .await;

    // Pi says that it streams, or has a queue, or the answer has no state: all refuse.
    for data in [
        json!({"isStreaming": true, "pendingMessageCount": 0}),
        json!({"isStreaming": false, "pendingMessageCount": 2}),
        json!({"isStreaming": false}),
        json!(null),
    ] {
        h.runner.set_rpc_reply(
            "get_state",
            json!({"type": "response", "success": true, "data": data}),
        );
        let (st, v) = h.merge(&sid).await;
        assert_eq!(st, StatusCode::CONFLICT, "{data}: {v}");
    }
    assert!(h.pending(&pid).await.is_none());
    // A failed get_state refuses too.
    h.runner.set_rpc_reply(
        "get_state",
        json!({"type": "response", "success": false, "error": "boom"}),
    );
    assert_ne!(h.merge(&sid).await.0, StatusCode::OK);
    h.quiet_runner();

    // A side chat with nothing after the fork point has nothing to merge.
    h.set_entries(vec![message("f1", "assistant", "parent answer")]);
    let (st, v) = h.merge(&sid).await;
    assert_eq!(st, StatusCode::CONFLICT, "{v}");
    // A fork point that the transcript does not have is an error, not a copy of the history.
    h.set_entries(vec![message("zz", "user", "other")]);
    assert_eq!(h.merge(&sid).await.0, StatusCode::CONFLICT);
    h.quiet_runner();

    // An archived parent refuses.
    assert_eq!(h.merge(&sid).await.0, StatusCode::OK);
    h.archive(&pid).await;
    assert!(
        h.pending(&pid).await.is_none(),
        "the archive cancels the merge"
    );
    let (st, _) = h.merge(&sid).await;
    assert_eq!(st, StatusCode::CONFLICT);
}

#[tokio::test]
async fn a_second_merge_from_the_same_side_chat_replaces_and_another_gets_409() {
    let h = H::new().await;
    let (pid, sid) = h.pair().await;
    let other = h.side(&pid, json!({})).await;
    let oid = other["id"].as_str().unwrap().to_owned();
    h.finish_turn(&oid).await;

    assert_eq!(h.merge(&sid).await.0, StatusCode::OK);
    let first = h.pending(&pid).await.unwrap();
    // The same side chat replaces its merge: one pending row with a new id.
    h.set_entries(vec![
        message("f1", "assistant", "parent answer"),
        message("s1", "user", "newer question"),
    ]);
    assert_eq!(h.merge(&sid).await.0, StatusCode::OK);
    let second = h.pending(&pid).await.unwrap();
    assert_ne!(first.id, second.id);
    assert!(second.text.contains("newer question"));
    // Another side chat gets 409 and the pending merge stays.
    let (st, v) = h.merge(&oid).await;
    assert_eq!(st, StatusCode::CONFLICT);
    assert_eq!(
        v["message"],
        "The main session already has pending context from another side chat. Send a message there first."
    );
    assert_eq!(h.pending(&pid).await.unwrap().id, second.id);
}

#[tokio::test]
async fn a_cancel_removes_the_pending_merge() {
    let h = H::new().await;
    let (pid, sid) = h.pair().await;
    assert_eq!(h.cancel(&pid).await.0, StatusCode::NOT_FOUND);
    assert_eq!(h.merge(&sid).await.0, StatusCode::OK);
    let (st, v) = h.cancel(&pid).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert!(v["pending_merge"].is_null());
    assert!(h.pending(&pid).await.is_none());
    assert!(h.session_json(&pid).await["pending_merge"].is_null());
    // A viewer cannot cancel. A side chat has no pending merge to cancel.
    assert_eq!(h.merge(&sid).await.0, StatusCode::OK);
    let (st, _) = h
        .call(
            &h.viewer,
            Method::DELETE,
            &format!("/sessions/{pid}/pending-merge"),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    assert_eq!(h.cancel(&sid).await.0, StatusCode::CONFLICT);
    assert!(h.pending(&pid).await.is_some());
}

#[tokio::test]
async fn the_next_prompt_carries_the_text_and_the_event_marks_it_delivered() {
    let h = H::new().await;
    let (pid, sid) = h.pair().await;
    assert_eq!(h.merge(&sid).await.0, StatusCode::OK);
    let pending = h.pending(&pid).await.unwrap();
    // The transcript of the parent has no such message yet.
    h.set_entries(vec![message("p1", "user", "hello")]);
    let (st, v) = h.prompt(&pid, "prompt").await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let commands = h.prompt_commands(&pid);
    assert_eq!(commands.len(), 1);
    assert_eq!(commands[0][KEY]["merge_id"], pending.id);
    assert_eq!(commands[0][KEY]["side_chat_id"], sid);
    assert_eq!(commands[0][KEY]["text"], pending.text);
    // The accepted prompt does not mean delivery. The merge is still pending.
    assert!(h.pending(&pid).await.is_some());
    assert!(h.session_json(&pid).await["pending_merge"].is_object());

    // A message_end event for another merge id, or from another session, changes nothing.
    let event = |id: &str| {
        json!({"type": "message_end", "message": {"role": "custom",
            "customType": "perry-merge-back", "details": {"merge_id": id}}})
    };
    h.emit(&pid, event("other"));
    h.emit(&sid, event(&pending.id));
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert!(h.pending(&pid).await.is_some());
    // The right event marks it, once. A repeat does nothing.
    h.emit(&pid, event(&pending.id));
    h.wait_delivered(&pid).await;
    let row = h.db.get_merge(&pending.id).await.unwrap().unwrap();
    assert!(row.delivered_at.is_some());
    h.emit(&pid, event(&pending.id));
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert_eq!(
        h.db.get_merge(&pending.id)
            .await
            .unwrap()
            .unwrap()
            .delivered_at,
        row.delivered_at
    );
    assert!(h.session_json(&pid).await["pending_merge"].is_null());
    // The next prompt has no merge.
    assert_eq!(h.prompt(&pid, "prompt").await.0, StatusCode::OK);
    assert!(h.prompt_commands(&pid)[1].get(KEY).is_none());
    // A new merge after a delivery is a new row.
    h.quiet_runner();
    assert_eq!(h.merge(&sid).await.0, StatusCode::OK);
    assert_ne!(h.pending(&pid).await.unwrap().id, pending.id);
}

#[tokio::test]
async fn a_late_event_of_a_replaced_or_cancelled_merge_does_nothing() {
    let h = H::new().await;
    let (pid, sid) = h.pair().await;
    assert_eq!(h.merge(&sid).await.0, StatusCode::OK);
    let old = h.pending(&pid).await.unwrap();
    assert_eq!(h.merge(&sid).await.0, StatusCode::OK);
    let new = h.pending(&pid).await.unwrap();
    h.emit(
        &pid,
        json!({"type": "message_end", "message": {"role": "custom",
            "customType": "perry-merge-back", "details": {"merge_id": old.id}}}),
    );
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert_eq!(h.pending(&pid).await.unwrap().id, new.id);
    assert!(h.db.get_merge(&old.id).await.unwrap().is_none());
}

#[tokio::test]
async fn steer_and_follow_up_get_409_and_a_busy_parent_waits() {
    let h = H::new().await;
    let (pid, sid) = h.pair().await;
    assert_eq!(h.merge(&sid).await.0, StatusCode::OK);
    h.set_entries(vec![]);
    for behavior in ["steer", "follow_up"] {
        let (st, v) = h.prompt(&pid, behavior).await;
        assert_eq!(st, StatusCode::CONFLICT, "{behavior}: {v}");
        assert_eq!(
            v["message"],
            "Send a normal prompt to apply the pending context."
        );
    }
    h.set_status(&pid, perry_server::db::SessionStatus::Running)
        .await;
    let (st, _) = h.prompt(&pid, "prompt").await;
    assert_eq!(st, StatusCode::CONFLICT);
    assert!(h.prompt_commands(&pid).is_empty(), "nothing went to pi");
    assert!(h.pending(&pid).await.is_some());
    // After a cancel, a steer is fine again.
    assert_eq!(h.cancel(&pid).await.0, StatusCode::OK);
    assert_eq!(h.prompt(&pid, "steer").await.0, StatusCode::OK);
    assert!(h.prompt_commands(&pid)[0].get(KEY).is_none());
}

#[tokio::test]
async fn a_transcript_that_has_the_message_is_not_sent_again() {
    let h = H::new().await;
    let (pid, sid) = h.pair().await;
    assert_eq!(h.merge(&sid).await.0, StatusCode::OK);
    let pending = h.pending(&pid).await.unwrap();
    // The runner restarted after the delivery and the event is lost. The transcript has it.
    h.set_entries(vec![
        message("p1", "user", "hello"),
        merge_message(&pending.id),
    ]);
    assert_eq!(h.prompt(&pid, "prompt").await.0, StatusCode::OK);
    let commands = h.prompt_commands(&pid);
    assert_eq!(commands.len(), 1, "the prompt itself goes");
    assert!(
        commands[0].get(KEY).is_none(),
        "the context does not go again"
    );
    assert!(h.pending(&pid).await.is_none());
    assert!(
        h.db.get_merge(&pending.id)
            .await
            .unwrap()
            .unwrap()
            .delivered_at
            .is_some()
    );
}

#[tokio::test]
async fn a_transcript_that_cannot_be_read_stops_the_send() {
    let h = H::new().await;
    let (pid, sid) = h.pair().await;
    assert_eq!(h.merge(&sid).await.0, StatusCode::OK);
    h.runner.set_rpc_reply(
        "get_entries",
        json!({"type": "response", "success": false, "error": "cannot read"}),
    );
    let (st, _) = h.prompt(&pid, "prompt").await;
    assert_ne!(st, StatusCode::OK);
    assert!(
        h.prompt_commands(&pid).is_empty(),
        "no possible duplicate goes out"
    );
    assert!(h.pending(&pid).await.is_some());
}

#[tokio::test]
async fn a_failed_delivery_keeps_the_merge_and_the_next_prompt_sends_it_again() {
    let h = H::new().await;
    let (pid, sid) = h.pair().await;
    assert_eq!(h.merge(&sid).await.0, StatusCode::OK);
    let pending = h.pending(&pid).await.unwrap();
    h.set_entries(vec![message("p1", "user", "hello")]);
    assert_eq!(h.prompt(&pid, "prompt").await.0, StatusCode::OK);
    // The hook did not run: the turn ends and no message shows.
    h.finish_turn(&pid).await;
    assert_eq!(h.pending(&pid).await.unwrap().id, pending.id);
    assert_eq!(h.prompt(&pid, "prompt").await.0, StatusCode::OK);
    let commands = h.prompt_commands(&pid);
    assert_eq!(commands.len(), 2);
    assert_eq!(commands[0][KEY]["merge_id"], commands[1][KEY]["merge_id"]);
}

#[tokio::test]
async fn reading_the_entries_of_the_parent_marks_a_delivered_merge() {
    let h = H::new().await;
    let (pid, sid) = h.pair().await;
    assert_eq!(h.merge(&sid).await.0, StatusCode::OK);
    let pending = h.pending(&pid).await.unwrap();
    h.set_entries(vec![message("p1", "user", "hello")]);
    let (st, _) = h.get(&h.owner, &format!("/sessions/{pid}/entries")).await;
    assert_eq!(st, StatusCode::OK);
    assert!(h.pending(&pid).await.is_some(), "no message yet");
    h.set_entries(vec![
        message("p1", "user", "hello"),
        merge_message(&pending.id),
    ]);
    let (st, _) = h.get(&h.owner, &format!("/sessions/{pid}/entries")).await;
    assert_eq!(st, StatusCode::OK);
    assert!(h.pending(&pid).await.is_none());
}

#[tokio::test]
async fn the_archive_of_the_side_chat_or_the_parent_cancels_the_merge() {
    let h = H::new().await;
    let (pid, sid) = h.pair().await;
    assert_eq!(h.merge(&sid).await.0, StatusCode::OK);
    h.archive(&sid).await;
    assert!(h.pending(&pid).await.is_none());
    assert!(h.session_json(&pid).await["pending_merge"].is_null());
    // An archived side chat cannot merge.
    assert_eq!(h.merge(&sid).await.0, StatusCode::CONFLICT);
}

#[tokio::test]
async fn a_merge_and_a_cancel_wait_for_the_parent_lock() {
    let h = Arc::new(H::new().await);
    let (pid, sid) = h.pair().await;
    // The merge waits for the parent lock and for the lock of the side chat.
    for lock_id in [pid.clone(), sid.clone()] {
        let lock = h.state.parent_lock(&lock_id);
        let guard = lock.lock().await;
        let task = {
            let (h, sid) = (h.clone(), sid.clone());
            tokio::spawn(async move { h.merge(&sid).await.0 })
        };
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        assert!(
            !task.is_finished(),
            "the merge waits for the lock of {lock_id}"
        );
        drop(guard);
        assert_eq!(task.await.unwrap(), StatusCode::OK);
    }
    // The cancel and the prompt of the parent wait for the parent lock.
    let lock = h.state.parent_lock(&pid);
    let guard = lock.lock().await;
    let cancel = {
        let (h, pid) = (h.clone(), pid.clone());
        tokio::spawn(async move { h.cancel(&pid).await.0 })
    };
    let prompt = {
        let (h, pid) = (h.clone(), pid.clone());
        tokio::spawn(async move { h.prompt(&pid, "prompt").await.0 })
    };
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert!(!cancel.is_finished() && !prompt.is_finished());
    drop(guard);
    let (c, p) = (cancel.await.unwrap(), prompt.await.unwrap());
    // Both orders are right: the cancel first leaves a plain prompt, the prompt first carries
    // the merge and the cancel then finds the merge still pending (the event has not come).
    assert!(c == StatusCode::OK || c == StatusCode::NOT_FOUND);
    assert_eq!(p, StatusCode::OK);
    let commands = h.prompt_commands(&pid);
    assert_eq!(commands.len(), 1);
}

#[tokio::test]
async fn two_merges_race_and_one_wins() {
    for _ in 0..8 {
        let h = Arc::new(H::new().await);
        let (pid, a) = h.pair().await;
        let other = h.side(&pid, json!({})).await;
        let b = other["id"].as_str().unwrap().to_owned();
        h.finish_turn(&b).await;
        let (ra, rb) = tokio::join!(h.merge(&a), h.merge(&b));
        let mut codes = [ra.0, rb.0];
        codes.sort();
        assert_eq!(
            codes,
            [StatusCode::OK, StatusCode::CONFLICT],
            "{ra:?} {rb:?}"
        );
        let rows: i64 = sqlx_count(&h, &pid).await;
        assert_eq!(rows, 1);
    }
}

async fn sqlx_count(h: &H, parent: &str) -> i64 {
    sqlx::query_scalar(
        "SELECT COUNT(*) FROM session_merges WHERE parent_session_id = ? AND delivered_at IS NULL",
    )
    .bind(parent)
    .fetch_one(h.db.pool())
    .await
    .unwrap()
}

#[tokio::test]
async fn a_merge_and_a_parent_prompt_race() {
    for _ in 0..8 {
        let h = Arc::new(H::new().await);
        let (pid, sid) = h.pair().await;
        h.set_entries(vec![
            message("f1", "assistant", "parent answer"),
            message("s1", "user", "q"),
        ]);
        let (m, p) = tokio::join!(h.merge(&sid), h.prompt(&pid, "prompt"));
        assert_eq!(m.0, StatusCode::OK, "{m:?}");
        assert_eq!(p.0, StatusCode::OK, "{p:?}");
        // Either the prompt ran first (no merge in it, the merge waits) or the merge ran first
        // (the prompt carries it). Never both a carry and a lost merge.
        let carried = h.prompt_commands(&pid)[0].get(KEY).is_some();
        assert!(h.pending(&pid).await.is_some(), "carried: {carried}");
    }
}

#[tokio::test]
async fn a_merge_and_the_archive_of_the_parent_race() {
    for _ in 0..8 {
        let h = Arc::new(H::new().await);
        let (pid, sid) = h.pair().await;
        let (m, a) = tokio::join!(h.merge(&sid), async {
            h.call(
                &h.owner,
                Method::PATCH,
                &format!("/sessions/{pid}"),
                Some(json!({"archived": true})),
            )
            .await
        });
        assert_eq!(a.0, StatusCode::OK, "{a:?}");
        assert!(
            m.0 == StatusCode::OK || m.0 == StatusCode::CONFLICT,
            "{m:?}"
        );
        // An archived parent never keeps a pending merge.
        assert!(h.pending(&pid).await.is_none());
    }
}
