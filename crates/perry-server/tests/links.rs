//! Tests of thread links (WI-072): the checks, the delivery with the prompt, the marks, the
//! recovery and the readable set. They use the fake runner.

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

fn links_message(delivery_id: &str) -> Value {
    json!({"type": "custom_message", "id": "cm", "customType": "perry-thread-links",
           "content": "x", "display": true, "details": {"delivery_id": delivery_id}})
}

fn entries_reply(entries: Vec<Value>) -> Value {
    json!({"type": "response", "success": true, "data": {"entries": entries, "cursor": null}})
}

impl H {
    fn emit(&self, session: &str, event: Value) {
        self.runner.emit(RunnerEvent::SessionEvent {
            workspace_id: self.wid(),
            session_id: session.parse().unwrap(),
            epoch: None,
            seq: 1,
            event,
        });
    }

    /// The `perry_thread_links` value of the newest prompt command of a session.
    fn prompt_links(&self, session: &str) -> Option<Value> {
        self.runner
            .calls()
            .into_iter()
            .rev()
            .find_map(|c| match c {
                Call::Rpc {
                    session: s,
                    command,
                    ..
                } if s.to_string() == session && command["type"] == "prompt" => Some(command),
                _ => None,
            })
            .and_then(|c| c.get("perry_thread_links").cloned())
    }

    async fn prompt_with(&self, who: &str, session: &str, links: Value) -> (StatusCode, Value) {
        self.post(
            who,
            &format!("/sessions/{session}/prompt"),
            json!({"text": "see these", "behavior": "prompt", "links": links}),
        )
        .await
    }

    async fn links_of(&self, session: &str) -> Vec<Value> {
        self.session_json(session).await["links"]
            .as_array()
            .cloned()
            .unwrap_or_default()
    }

    async fn delivered(&self, session: &str) -> bool {
        let rows = self.db.list_links(session).await.unwrap();
        !rows.is_empty() && rows.iter().all(|r| r.delivered_at.is_some())
    }

    async fn wait_delivered(&self, session: &str) {
        for _ in 0..200 {
            if self.delivered(session).await {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        panic!("the links were not marked as delivered");
    }

    /// A second workspace of the owner with one chat. The editor is not a member.
    async fn other_workspace_chat(&self) -> String {
        let (st, v) = self
            .post(
                &self.owner,
                "/workspaces",
                json!({"slug": "w2", "name": "w2"}),
            )
            .await;
        assert_eq!(st, StatusCode::CREATED, "{v}");
        let ws2 = v["id"].as_str().unwrap().to_owned();
        let (st, v) = self
            .post(
                &self.owner,
                &format!("/workspaces/{ws2}/sessions"),
                json!({}),
            )
            .await;
        assert_eq!(st, StatusCode::CREATED, "{v}");
        v["id"].as_str().unwrap().to_owned()
    }
}

#[tokio::test]
async fn a_prompt_links_threads_of_the_same_workspace_and_carries_the_delivery() {
    let h = H::new().await;
    let a = h.chat(json!({"title": "Thread A"})).await;
    let b = h.chat(json!({})).await;
    let (a_id, b_id) = (a["id"].as_str().unwrap(), b["id"].as_str().unwrap());
    let (st, v) = h.prompt_with(&h.editor, b_id, json!([a_id, a_id])).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    // The command has the key with one delivery and one link (the duplicate is dropped).
    let ctx = h.prompt_links(b_id).expect("the prompt carries the links");
    assert_eq!(ctx["links"].as_array().unwrap().len(), 1);
    assert_eq!(ctx["links"][0]["id"], a_id);
    assert_eq!(ctx["links"][0]["title"], "Thread A");
    assert_eq!(ctx["links"][0]["kind"], "main");
    assert!(ctx["delivery_id"].as_str().is_some());
    // The session shows the link. It is not delivered until the message shows.
    let links = h.links_of(b_id).await;
    assert_eq!(links.len(), 1);
    assert_eq!(links[0]["id"], a_id);
    assert!(!h.delivered(b_id).await);
    // A prompt without links has no key.
    let (st, _) = h
        .post(
            &h.editor,
            &format!("/sessions/{b_id}/prompt"),
            json!({"text": "plain", "behavior": "prompt"}),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert!(h.prompt_links(b_id).is_none());
    assert_eq!(h.links_of(b_id).await.len(), 1, "the link stays");
}

#[tokio::test]
async fn the_checks_refuse_bad_links() {
    let h = H::new().await;
    let a = h.chat(json!({})).await;
    let b = h.chat(json!({})).await;
    let (a_id, b_id) = (a["id"].as_str().unwrap(), b["id"].as_str().unwrap());
    // Itself.
    let (st, _) = h.prompt_with(&h.editor, b_id, json!([b_id])).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    // Steer and follow-up carry no links.
    for behavior in ["steer", "follow_up"] {
        let (st, _) = h
            .post(
                &h.editor,
                &format!("/sessions/{b_id}/prompt"),
                json!({"text": "x", "behavior": behavior, "links": [a_id]}),
            )
            .await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{behavior}");
    }
    // A thread of another workspace where the user is a stranger: not found. A member of both
    // workspaces gets 400.
    let other = h.other_workspace_chat().await;
    let (st, _) = h.prompt_with(&h.editor, b_id, json!([other])).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, v) = h
        .post(
            &h.owner,
            &format!("/sessions/{b_id}/prompt"),
            json!({"text": "x", "behavior": "prompt", "links": [other]}),
        )
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{v}");
    assert_eq!(v["code"], "not_linked");
    // An unknown thread.
    let unknown = perry_protocol::SessionId::new().to_string();
    let (st, _) = h.prompt_with(&h.editor, b_id, json!([unknown])).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    // Too many.
    let many: Vec<String> = (0..21)
        .map(|_| perry_protocol::SessionId::new().to_string())
        .collect();
    let (st, _) = h.prompt_with(&h.editor, b_id, json!(many)).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    // Nothing was stored, and no prompt went out.
    assert!(h.db.list_links(b_id).await.unwrap().is_empty());
    assert_eq!(h.prompts(b_id), 0);
}

#[tokio::test]
async fn an_archived_target_can_be_linked() {
    let h = H::new().await;
    let a = h.chat(json!({})).await;
    let b = h.chat(json!({})).await;
    let (a_id, b_id) = (a["id"].as_str().unwrap(), b["id"].as_str().unwrap());
    h.archive(a_id).await;
    let (st, v) = h.prompt_with(&h.editor, b_id, json!([a_id])).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(h.links_of(b_id).await[0]["archived"], true);
}

#[tokio::test]
async fn the_event_marks_the_links_delivered_once_and_only_for_the_right_session() {
    let h = H::new().await;
    let a = h.chat(json!({})).await;
    let b = h.chat(json!({})).await;
    let (a_id, b_id) = (a["id"].as_str().unwrap(), b["id"].as_str().unwrap());
    h.prompt_with(&h.editor, b_id, json!([a_id])).await;
    let delivery = h.prompt_links(b_id).unwrap()["delivery_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let event = json!({"type": "message_end", "message": {"role": "custom",
        "customType": "perry-thread-links", "details": {"delivery_id": delivery}}});
    // The same event on another session marks nothing.
    h.emit(a_id, event.clone());
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert!(!h.delivered(b_id).await);
    h.emit(b_id, event.clone());
    h.wait_delivered(b_id).await;
    // A second event changes nothing (the rev stays).
    let rev = h.db.get_session(b_id).await.unwrap().unwrap().rev;
    h.emit(b_id, event);
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert_eq!(h.db.get_session(b_id).await.unwrap().unwrap().rev, rev);
}

#[tokio::test]
async fn a_lost_event_is_recovered_from_the_entries_and_a_forked_copy_marks_nothing() {
    let h = H::new().await;
    let a = h.chat(json!({})).await;
    let b = h.chat(json!({})).await;
    let (a_id, b_id) = (a["id"].as_str().unwrap(), b["id"].as_str().unwrap());
    h.prompt_with(&h.editor, b_id, json!([a_id])).await;
    let delivery = h.prompt_links(b_id).unwrap()["delivery_id"]
        .as_str()
        .unwrap()
        .to_owned();
    // Entries without the message: still open.
    h.runner.set_rpc_reply("get_entries", entries_reply(vec![]));
    let (st, _) = h.get(&h.editor, &format!("/sessions/{b_id}/entries")).await;
    assert_eq!(st, StatusCode::OK);
    assert!(!h.delivered(b_id).await);
    // The message of this delivery in the entries of a thread that has no such row (a fork of b,
    // or any other thread) marks nothing there.
    h.runner
        .set_rpc_reply("get_entries", entries_reply(vec![links_message(&delivery)]));
    let (st, _) = h.get(&h.editor, &format!("/sessions/{a_id}/entries")).await;
    assert_eq!(st, StatusCode::OK);
    assert!(!h.delivered(b_id).await);
    // The entries of b with the message mark the links.
    let (st, _) = h.get(&h.editor, &format!("/sessions/{b_id}/entries")).await;
    assert_eq!(st, StatusCode::OK);
    assert!(h.delivered(b_id).await);
}

#[tokio::test]
async fn a_refused_prompt_drops_its_links_and_a_second_prompt_replaces_the_delivery() {
    let h = H::new().await;
    let a = h.chat(json!({})).await;
    let b = h.chat(json!({})).await;
    let (a_id, b_id) = (a["id"].as_str().unwrap(), b["id"].as_str().unwrap());
    h.runner.set_rpc_reply(
        "prompt",
        json!({"type": "response", "success": false, "error": "busy"}),
    );
    let (st, _) = h.prompt_with(&h.editor, b_id, json!([a_id])).await;
    assert_ne!(st, StatusCode::OK);
    assert!(
        h.links_of(b_id).await.is_empty(),
        "a refused prompt leaves no link"
    );
    h.runner
        .set_rpc_reply("prompt", json!({"type": "response", "success": true}));
    // Two accepted prompts with the same link: one row, the newest delivery id.
    h.prompt_with(&h.editor, b_id, json!([a_id])).await;
    let first = h.prompt_links(b_id).unwrap()["delivery_id"].clone();
    h.prompt_with(&h.editor, b_id, json!([a_id])).await;
    let second = h.prompt_links(b_id).unwrap()["delivery_id"].clone();
    assert_ne!(first, second);
    let rows = h.db.list_links(b_id).await.unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].delivery_id, second.as_str().unwrap());
}

#[tokio::test]
async fn a_new_session_takes_links_with_its_first_prompt() {
    let h = H::new().await;
    let a = h.chat(json!({"title": "Thread A"})).await;
    let a_id = a["id"].as_str().unwrap();
    let b = h
        .chat(json!({"prompt": "look at A", "links": [a_id]}))
        .await;
    let b_id = b["id"].as_str().unwrap();
    assert!(b["prompt_error"].is_null(), "{b}");
    assert_eq!(h.prompt_links(b_id).unwrap()["links"][0]["id"], a_id);
    assert_eq!(h.links_of(b_id).await.len(), 1);
    // Links without a prompt, and a link to another workspace, fail before anything is made.
    let (st, _) = h
        .post(&h.editor, &h.chats(), json!({"links": [a_id]}))
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let other = h.other_workspace_chat().await;
    let (st, _) = h
        .post(
            &h.owner,
            &h.chats(),
            json!({"prompt": "x", "links": [other]}),
        )
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
}

async fn readable(h: &H, session: &str) -> Vec<(String, String)> {
    use perry_protocol::runner::{RunnerRequest, RunnerResponse};
    use perry_server::api::RunnerRequestHandler;
    let response = h
        .state
        .handle(
            h.wid(),
            RunnerRequest::ReadableThreads {
                session_id: session.parse().unwrap(),
            },
        )
        .await;
    match response {
        RunnerResponse::ReadableThreads { threads } => threads
            .into_iter()
            .map(|t| (t.id.to_string(), t.relation))
            .collect(),
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn the_readable_set_is_parent_children_links_and_parents_of_linked_side_chats() {
    let h = H::new().await;
    let main = h.session("checkout").await;
    let main_id = main["id"].as_str().unwrap().to_owned();
    let side = h.side(&main_id, json!({})).await;
    let side_id = side["id"].as_str().unwrap().to_owned();
    // The side chat reads its parent. The parent reads its side chat.
    assert_eq!(
        readable(&h, &side_id).await,
        vec![(main_id.clone(), "parent".to_owned())]
    );
    assert_eq!(
        readable(&h, &main_id).await,
        vec![(side_id.clone(), "child".to_owned())]
    );
    // A third thread links the side chat: it reads the side chat and the parent of the side chat.
    let c = h.chat(json!({})).await;
    let c_id = c["id"].as_str().unwrap().to_owned();
    assert!(readable(&h, &c_id).await.is_empty());
    let (st, v) = h.prompt_with(&h.editor, &c_id, json!([side_id])).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(
        readable(&h, &c_id).await,
        vec![
            (side_id.clone(), "linked".to_owned()),
            (main_id.clone(), "linked_parent".to_owned())
        ]
    );
    // A link does not work backwards: the side chat cannot read c.
    assert!(
        !readable(&h, &side_id)
            .await
            .iter()
            .any(|(id, _)| *id == c_id)
    );
    // An archived linked thread is still readable.
    h.archive(&side_id).await;
    assert!(
        readable(&h, &c_id)
            .await
            .iter()
            .any(|(id, _)| *id == side_id)
    );
    // A session of another workspace asks: not found.
    use perry_server::api::RunnerRequestHandler;
    let other = h.other_workspace_chat().await;
    let response = h
        .state
        .handle(
            h.wid(),
            perry_protocol::runner::RunnerRequest::ReadableThreads {
                session_id: other.parse().unwrap(),
            },
        )
        .await;
    assert!(matches!(
        response,
        perry_protocol::runner::RunnerResponse::Error { .. }
    ));
}

#[tokio::test]
async fn a_refused_repeat_link_keeps_the_link_that_was_accepted_before() {
    let h = H::new().await;
    let a = h.chat(json!({})).await;
    let b = h.chat(json!({})).await;
    let (a_id, b_id) = (a["id"].as_str().unwrap(), b["id"].as_str().unwrap());
    h.prompt_with(&h.editor, b_id, json!([a_id])).await;
    let first = h.prompt_links(b_id).unwrap()["delivery_id"].clone();
    h.emit(
        b_id,
        json!({"type": "message_end", "message": {"role": "custom",
            "customType": "perry-thread-links", "details": {"delivery_id": first}}}),
    );
    h.wait_delivered(b_id).await;
    // The same link again, and pi refuses the prompt: the old link stays, delivered.
    h.runner.set_rpc_reply(
        "prompt",
        json!({"type": "response", "success": false, "error": "busy"}),
    );
    let (st, _) = h.prompt_with(&h.editor, b_id, json!([a_id])).await;
    assert_ne!(st, StatusCode::OK);
    let rows = h.db.list_links(b_id).await.unwrap();
    assert_eq!(rows.len(), 1, "the earlier link stays");
    assert_eq!(rows[0].delivery_id, first.as_str().unwrap());
    assert!(rows[0].delivered_at.is_some());
}

#[tokio::test]
async fn a_start_that_fails_leaves_no_links() {
    let h = H::new().await;
    let a = h.chat(json!({})).await;
    let b = h.chat(json!({})).await;
    let (a_id, b_id) = (a["id"].as_str().unwrap(), b["id"].as_str().unwrap());
    // The session is stopped and the runner is down: the start fails before pi sees the prompt.
    h.db.update_session(
        b_id,
        perry_server::db::UpdateSession {
            status: Some(perry_server::db::SessionStatus::Stopped),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    h.runner.set_unavailable(true);
    let (st, _) = h.prompt_with(&h.editor, b_id, json!([a_id])).await;
    assert_ne!(st, StatusCode::OK);
    h.runner.set_unavailable(false);
    assert!(h.db.list_links(b_id).await.unwrap().is_empty());
}
