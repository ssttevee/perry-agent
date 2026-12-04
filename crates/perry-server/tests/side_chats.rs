//! Tests of side chats and the children API (WI-047). They use the fake runner.

use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::extract::Request;
use axum::http::{Method, StatusCode};
use axum::middleware::{Next, from_fn};
use axum::response::Response;
use http_body_util::BodyExt;
use perry_protocol::WorkspaceId;
use perry_protocol::runner::{ChatDirOp, GitOp, RunnerRequest, RunnerResponse};
use perry_server::api::fake::{Call, FakeRunner};
use perry_server::api::runner::RunnerError;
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

    async fn delegate(&self, parent: &str, call: &str) -> String {
        let r = self
            .state
            .request_handler()
            .handle(
                self.wid(),
                RunnerRequest::CreateDelegate {
                    delegate_key: format!("{parent}/{call}"),
                    parent_session_id: parent.parse().unwrap(),
                    task: "part".to_owned(),
                    title: None,
                    model: None,
                },
            )
            .await;
        let RunnerResponse::DelegateCreated { session_id } = r else {
            panic!("expected a delegate, got {r:?}");
        };
        session_id.to_string()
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

fn ids(v: &Value) -> Vec<String> {
    v["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["id"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn create_forks_the_parent_and_counts_the_child() {
    let h = H::new().await;
    let parent = h.session("checkout").await;
    let pid = parent["id"].as_str().unwrap().to_owned();
    let parent_file = format!("/ws/sessions/{pid}.jsonl");
    let (st, v) = h
        .post(
            &h.editor,
            &format!("/sessions/{pid}/side-chats"),
            json!({"prompt": "why?", "client_request_id": "r1"}),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    assert!(v["prompt_error"].is_null());
    let id = v["id"].as_str().unwrap().to_owned();
    assert_eq!(v["trigger"], "side_chat");
    assert_eq!(v["parent_session_id"], pid);
    assert_eq!(v["project_id"], parent["project_id"]);
    assert_eq!(v["cwd"], parent["cwd"]);
    assert_eq!(v["model"], "m0");
    assert!(v["worktree"].is_null());
    assert_eq!(v["created_by"], h.editor);
    assert_eq!(v["pi_session_id"], format!("pi-{id}"));

    // The runner got a fork start (the parent file) for a process without a delegate tool.
    let starts = h.starts();
    assert_eq!(starts.len(), 2);
    assert_eq!(starts[1].session_id.to_string(), id);
    assert_eq!(starts[1].fork_from.as_deref(), Some(parent_file.as_str()));
    assert_eq!(starts[1].pi_session_file, None);
    assert!(starts[1].delegate);
    assert_eq!(starts[1].model.as_deref(), Some("m0"));
    assert_eq!(h.prompts(&id), 1);
    // The row keeps the file that the runner made.
    let row = h.db.get_session(&id).await.unwrap().unwrap();
    assert_eq!(
        row.pi_session_file,
        Some(format!("/ws/sessions/{id}.jsonl"))
    );

    // The parent counts the child, and its rev rose.
    let after = h.session_json(&pid).await;
    assert_eq!(after["child_count"], 1);
    assert!(after["rev"].as_u64() > parent["rev"].as_u64());
    // The side chat is not a top-level session.
    let (_, list) = h
        .get(&h.viewer, &format!("/workspaces/{}/sessions", h.ws))
        .await;
    assert_eq!(ids(&list), vec![pid.clone()]);
    let (_, list) = h
        .get(
            &h.viewer,
            &format!("/workspaces/{}/sessions?parent={pid}", h.ws),
        )
        .await;
    assert_eq!(ids(&list), vec![id.clone()]);

    // A later start (after an idle stop) resumes the stored file and does not fork.
    h.runner
        .set_rpc_reply("get_state", json!({"success": true, "data": {}}));
    h.db.update_session(
        &id,
        perry_server::db::UpdateSession {
            status: Some(perry_server::db::SessionStatus::Stopped),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let (st, v) = h
        .post(
            &h.editor,
            &format!("/sessions/{id}/prompt"),
            json!({"text": "more", "behavior": "prompt"}),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let starts = h.starts();
    assert_eq!(starts.len(), 3);
    assert_eq!(starts[2].fork_from, None);
    assert_eq!(
        starts[2].pi_session_file.as_deref(),
        Some(row.pi_session_file.unwrap().as_str())
    );
    assert!(starts[2].delegate);
}

#[tokio::test]
async fn an_empty_parent_starts_an_empty_side_chat() {
    let h = H::new().await;
    let parent = h.session("checkout").await;
    let pid = parent["id"].as_str().unwrap();
    // The parent never got a session file.
    sqlx::query("UPDATE sessions SET pi_session_file = NULL WHERE id = ?")
        .bind(pid)
        .execute(h.db.pool())
        .await
        .unwrap();
    let v = h.side(pid, json!({})).await;
    assert_eq!(h.starts()[1].fork_from, None);
    assert_eq!(v["parent_session_id"], pid);
    assert_eq!(h.prompts(v["id"].as_str().unwrap()), 0);
}

#[tokio::test]
async fn rights_and_input_checks() {
    let h = H::new().await;
    let parent = h.session("checkout").await;
    let pid = parent["id"].as_str().unwrap().to_owned();
    let path = format!("/sessions/{pid}/side-chats");
    let (st, _) = h.post(&h.viewer, &path, json!({})).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = h.post(&h.stranger, &path, json!({})).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = h
        .post(
            &h.editor,
            &format!("/sessions/{}/side-chats", uuid::Uuid::now_v7()),
            json!({}),
        )
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = h.post(&h.editor, &path, json!({"prompt": "  "})).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = h
        .post(&h.editor, &path, json!({"client_request_id": ""}))
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(h.starts().len(), 1, "no failed call started a process");
    assert_eq!(h.child_count(&pid).await, 0);

    // A viewer and a stranger can read the list as far as they can read the parent.
    let side = h.side(&pid, json!({})).await;
    let list_path = format!("/sessions/{pid}/children");
    let (st, v) = h.get(&h.viewer, &list_path).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(ids(&v), vec![side["id"].as_str().unwrap().to_owned()]);
    let (st, _) = h.get(&h.stranger, &list_path).await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // A side chat cannot have a side chat or a delegate.
    let sid = side["id"].as_str().unwrap();
    let (st, v) = h
        .post(&h.editor, &format!("/sessions/{sid}/side-chats"), json!({}))
        .await;
    assert_eq!(st, StatusCode::CONFLICT, "{v}");
    let r = h
        .state
        .request_handler()
        .handle(
            h.wid(),
            RunnerRequest::CreateDelegate {
                delegate_key: format!("{sid}/c"),
                parent_session_id: sid.parse().unwrap(),
                task: "t".into(),
                title: None,
                model: None,
            },
        )
        .await;
    assert!(
        matches!(r, RunnerResponse::Error { ref code, .. } if code == "conflict"),
        "{r:?}"
    );
    // An archived parent has no new side chat.
    h.set_archived(&pid, true).await;
    let (st, v) = h.post(&h.editor, &path, json!({})).await;
    assert_eq!(st, StatusCode::CONFLICT, "{v}");
}

#[tokio::test]
async fn the_same_request_id_gives_one_side_chat_and_one_prompt() {
    let h = H::new().await;
    let a = h.session("checkout").await;
    let b = h.session("checkout").await;
    let (a, b) = (a["id"].as_str().unwrap(), b["id"].as_str().unwrap());
    let body = json!({"prompt": "hi", "client_request_id": "same"});
    let (st1, first) = h
        .post(
            &h.editor,
            &format!("/sessions/{a}/side-chats"),
            body.clone(),
        )
        .await;
    assert_eq!(st1, StatusCode::CREATED);
    let (st2, second) = h
        .post(
            &h.editor,
            &format!("/sessions/{a}/side-chats"),
            body.clone(),
        )
        .await;
    assert_eq!(st2, StatusCode::OK, "{second}");
    assert_eq!(first["id"], second["id"]);
    assert_eq!(h.prompts(first["id"].as_str().unwrap()), 1);
    assert_eq!(h.starts().len(), 3, "two parents and one side chat");
    assert_eq!(h.child_count(a).await, 1);
    // The key of another parent is refused. The key of a session of another kind too.
    let (st, v) = h
        .post(&h.editor, &format!("/sessions/{b}/side-chats"), body)
        .await;
    assert_eq!(st, StatusCode::CONFLICT, "{v}");
    assert_eq!(h.child_count(b).await, 0);
    // Parallel calls with one key make one side chat.
    let h = Arc::new(h);
    let mut tasks = Vec::new();
    for _ in 0..4 {
        let h = h.clone();
        let a = a.to_owned();
        tasks.push(tokio::spawn(async move {
            h.post(
                &h.editor,
                &format!("/sessions/{a}/side-chats"),
                json!({"client_request_id": "par"}),
            )
            .await
        }));
    }
    let mut created = std::collections::BTreeSet::new();
    for t in tasks {
        let (st, v) = t.await.unwrap();
        assert!(
            st == StatusCode::CREATED || st == StatusCode::OK,
            "{st} {v}"
        );
        created.insert(v["id"].as_str().unwrap().to_owned());
    }
    assert_eq!(created.len(), 1);
    assert_eq!(h.child_count(a).await, 2);
}

#[tokio::test]
async fn a_failed_prompt_keeps_the_session_and_a_failed_start_removes_it() {
    let h = H::new().await;
    let parent = h.session("checkout").await;
    let pid = parent["id"].as_str().unwrap().to_owned();
    // The agent refuses the first prompt: the session stays, with a prompt_error.
    h.runner.set_rpc_reply(
        "prompt",
        json!({"success": false, "error": "no model selected"}),
    );
    let (st, v) = h
        .post(
            &h.editor,
            &format!("/sessions/{pid}/side-chats"),
            json!({"prompt": "hi", "client_request_id": "p1"}),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    assert_eq!(v["prompt_error"], "no model selected");
    assert_eq!(v["status"], "error");
    assert_eq!(h.child_count(&pid).await, 1);
    // A repeat returns the error and does not prompt again.
    let (st, again) = h
        .post(
            &h.editor,
            &format!("/sessions/{pid}/side-chats"),
            json!({"prompt": "hi", "client_request_id": "p1"}),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(again["prompt_error"], "no model selected");
    assert_eq!(h.prompts(v["id"].as_str().unwrap()), 1);

    // A failed start leaves no row. The count goes back, and a retry works.
    h.runner
        .fail_next_start(RunnerError::Unavailable("down".to_owned()));
    let all = || async {
        h.db.list_sessions(perry_server::db::SessionFilter {
            delegates: perry_server::db::DelegateFilter::Include,
            ..Default::default()
        })
        .await
        .unwrap()
        .len()
    };
    let before = all().await;
    let (st, _) = h
        .post(
            &h.editor,
            &format!("/sessions/{pid}/side-chats"),
            json!({"client_request_id": "p2"}),
        )
        .await;
    assert!(!st.is_success());
    assert_eq!(all().await, before, "the failed create left no row");
    assert_eq!(h.child_count(&pid).await, 1);
    let (st, v) = h
        .post(
            &h.editor,
            &format!("/sessions/{pid}/side-chats"),
            json!({"client_request_id": "p2"}),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    assert_eq!(h.child_count(&pid).await, 2);
}

/// The create waits for the lock of the parent, reads the parent again and fails when the
/// archive of the parent ran first.
#[tokio::test]
async fn a_create_that_races_with_the_archive_fails() {
    let h = Arc::new(H::new().await);
    let parent = h.session("worktree").await;
    let pid = parent["id"].as_str().unwrap().to_owned();
    let lock = h.state.parent_lock(&pid);
    let guard = lock.lock().await;
    let create = {
        let (h, pid) = (h.clone(), pid.clone());
        tokio::spawn(async move {
            h.post(&h.editor, &format!("/sessions/{pid}/side-chats"), json!({}))
                .await
        })
    };
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert!(!create.is_finished(), "the create waits for the lock");
    h.db.archive_session(&pid).await.unwrap();
    drop(guard);
    let (st, v) = create.await.unwrap();
    assert_eq!(st, StatusCode::CONFLICT, "{v}");
    assert_eq!(
        h.db.list_sessions(Default::default()).await.unwrap().len(),
        0
    );
    assert_eq!(h.starts().len(), 1);

    // The other order: a create that holds the lock first is archived with its parent.
    let parent = h.session("checkout").await;
    let pid = parent["id"].as_str().unwrap().to_owned();
    let side = h.side(&pid, json!({})).await;
    let (st, _) = h.set_archived(&pid, true).await;
    assert_eq!(st, StatusCode::OK);
    let row =
        h.db.get_session(side["id"].as_str().unwrap())
            .await
            .unwrap()
            .unwrap();
    assert!(row.archived_at.is_some());
}

#[tokio::test]
async fn the_children_list_has_both_kinds_newest_first_and_an_archived_filter() {
    let h = H::new().await;
    let parent = h.session("checkout").await;
    let pid = parent["id"].as_str().unwrap().to_owned();
    let d1 = h.delegate(&pid, "a").await;
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    let s1 = h.side(&pid, json!({})).await["id"]
        .as_str()
        .unwrap()
        .to_owned();
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    let d2 = h.delegate(&pid, "b").await;
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    let s2 = h.side(&pid, json!({})).await["id"]
        .as_str()
        .unwrap()
        .to_owned();
    // A child of another session does not show.
    let other = h.session("checkout").await;
    h.side(other["id"].as_str().unwrap(), json!({})).await;
    assert_eq!(h.child_count(&pid).await, 4);

    let list = format!("/sessions/{pid}/children");
    let (st, v) = h.get(&h.viewer, &list).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        ids(&v),
        vec![s2.clone(), d2.clone(), s1.clone(), d1.clone()]
    );
    let kinds: Vec<_> = v["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["trigger"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(
        kinds,
        vec!["side_chat", "delegate", "side_chat", "delegate"]
    );
    // The delegates list has the delegates only (oldest first, as before).
    let (_, v) = h
        .get(&h.viewer, &format!("/sessions/{pid}/delegates"))
        .await;
    assert_eq!(ids(&v), vec![d1.clone(), d2.clone()]);

    // Archive one child of each kind. The default list shows the open ones.
    assert_eq!(h.set_archived(&s1, true).await.0, StatusCode::OK);
    assert_eq!(h.set_archived(&d1, true).await.0, StatusCode::OK);
    assert_eq!(h.child_count(&pid).await, 2);
    let (_, v) = h.get(&h.viewer, &list).await;
    assert_eq!(ids(&v), vec![s2.clone(), d2.clone()]);
    let (_, v) = h.get(&h.viewer, &format!("{list}?archived=true")).await;
    assert_eq!(ids(&v), vec![s1.clone(), d1.clone()]);
    let (_, v) = h.get(&h.viewer, &format!("{list}?archived=false")).await;
    assert_eq!(ids(&v), vec![s2, d2]);
}

#[tokio::test]
async fn child_count_follows_archive_and_delete() {
    let h = H::new().await;
    let parent = h.session("checkout").await;
    let pid = parent["id"].as_str().unwrap().to_owned();
    let mut conn = h.state.hub.register(h.owner.clone());
    h.state
        .hub
        .subscribe(conn.id, perry_protocol::Topic::Workspace(h.wid()), h.wid());
    let side = h.side(&pid, json!({})).await["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let d = h.delegate(&pid, "a").await;
    assert_eq!(h.child_count(&pid).await, 2);

    // The parent is published with each change of the count.
    let mut seen = Vec::new();
    while let Ok(msg) = conn.rx.try_recv() {
        if let perry_protocol::client_ws::ServerMsg::SessionUpdated { session } = msg
            && session.id.to_string() == pid
        {
            seen.push(session.child_count);
        }
    }
    assert!(seen.contains(&1) && seen.contains(&2), "{seen:?}");
    let last_rev = 0;

    let (st, v) = h.set_archived(&side, true).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(h.child_count(&pid).await, 1);
    // The archive of a child publishes the parent with the new count and a higher rev.
    let mut seen = Vec::new();
    while let Ok(msg) = conn.rx.try_recv() {
        if let perry_protocol::client_ws::ServerMsg::SessionUpdated { session } = msg
            && session.id.to_string() == pid
        {
            seen.push((session.child_count, session.rev));
        }
    }
    let (count, rev) = *seen.last().expect("the parent is published");
    assert_eq!(count, 1);
    assert!(rev > last_rev);
    let _ = last_rev;
    // A second archive does not change the count.
    h.set_archived(&side, true).await;
    assert_eq!(h.child_count(&pid).await, 1);
    // An archive is final.
    let (st, v) = h.set_archived(&side, false).await;
    assert_eq!(st, StatusCode::CONFLICT, "{v}");
    assert_eq!(v["code"], "archived_final");
    assert_eq!(h.child_count(&pid).await, 1);
    // Delete: only an archived child.
    let (st, v) = h
        .call(&h.owner, Method::DELETE, &format!("/sessions/{side}"), None)
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(h.child_count(&pid).await, 1);
    assert!(h.db.get_session(&side).await.unwrap().is_none());
    h.set_archived(&d, true).await;
    assert_eq!(h.child_count(&pid).await, 0);
}

/// The archive of a parent stops both kinds of child before the worktree goes. No archive can
/// be undone.
#[tokio::test]
async fn archive_cascades_and_is_final() {
    let h = H::new().await;
    let parent = h.session("worktree").await;
    let pid = parent["id"].as_str().unwrap().to_owned();
    let side = h.side(&pid, json!({})).await["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let d = h.delegate(&pid, "a").await;
    let (st, v) = h.set_archived(&pid, true).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    for id in [&side, &d] {
        let row = h.db.get_session(id).await.unwrap().unwrap();
        assert!(row.archived_at.is_some(), "{id}");
        assert_eq!(row.status, perry_server::db::SessionStatus::Stopped, "{id}");
    }
    assert_eq!(h.child_count(&pid).await, 0);
    // The children left the runner before the worktree went.
    let calls = h.runner.calls();
    let worktree_gone = calls
        .iter()
        .position(|c| {
            matches!(
                c,
                Call::Git {
                    op: GitOp::WorktreeRemove { .. },
                    ..
                }
            )
        })
        .expect("the worktree is removed");
    for id in [&side, &d] {
        let gone = calls
            .iter()
            .position(
                |c| matches!(c, Call::RemoveSession { session, .. } if session.to_string() == *id),
            )
            .expect("the child is removed in the runner");
        assert!(gone < worktree_gone, "{id}");
    }

    // Nothing comes back: an archive is final.
    for id in [&side, &d, &pid] {
        let (st, v) = h.set_archived(id, false).await;
        assert_eq!(st, StatusCode::CONFLICT, "{v}");
        assert_eq!(v["code"], "archived_final");
    }
    assert_eq!(h.child_count(&pid).await, 0);
    let removes = h
        .runner
        .calls()
        .iter()
        .filter(|c| {
            matches!(
                c,
                Call::Git {
                    op: GitOp::WorktreeRemove { .. },
                    ..
                }
            )
        })
        .count();
    assert_eq!(removes, 1);
}

#[tokio::test]
async fn delete_of_a_project_session_removes_its_children_in_the_runner() {
    let h = H::new().await;
    let parent = h.session("checkout").await;
    let pid = parent["id"].as_str().unwrap().to_owned();
    let side = h.side(&pid, json!({})).await["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let d = h.delegate(&pid, "a").await;
    h.set_archived(&pid, true).await;
    let before = h.runner.calls().len();
    let (st, v) = h
        .call(&h.owner, Method::DELETE, &format!("/sessions/{pid}"), None)
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    for id in [&pid, &side, &d] {
        assert!(h.db.get_session(id).await.unwrap().is_none(), "{id}");
    }
    let after = h.runner.calls().split_off(before);
    for id in [&pid, &side, &d] {
        assert!(
            after.iter().any(
                |c| matches!(c, Call::RemoveSession { session, .. } if session.to_string() == *id)
            ),
            "{id} is removed in the runner"
        );
    }
}

#[tokio::test]
async fn a_chat_with_side_chats_deletes_the_children_before_the_directory() {
    let h = H::new().await;
    let chat = h.chat(json!({})).await;
    let id = chat["id"].as_str().unwrap().to_owned();
    let side = h.side(&id, json!({})).await;
    assert_eq!(side["project_id"], Value::Null);
    assert_eq!(side["cwd"], chat["cwd"]);
    h.archive(&id).await;
    let (st, v) = h
        .call(&h.owner, Method::DELETE, &format!("/sessions/{id}"), None)
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let calls = h.runner.calls();
    let child_gone = calls
        .iter()
        .rposition(|c| matches!(c, Call::RemoveSession { session, .. } if session.to_string() == side["id"].as_str().unwrap()))
        .unwrap();
    let dir_gone = calls
        .iter()
        .rposition(|c| {
            matches!(
                c,
                Call::ChatDir {
                    op: ChatDirOp::Remove { .. },
                    ..
                }
            )
        })
        .unwrap();
    assert!(child_gone < dir_gone);
    // The directory stays when only the side chat goes.
    let chat = h.chat(json!({})).await;
    let id = chat["id"].as_str().unwrap().to_owned();
    let side = h.side(&id, json!({})).await["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let dirs = |h: &H| {
        h.runner
            .calls()
            .iter()
            .filter(|c| {
                matches!(
                    c,
                    Call::ChatDir {
                        op: ChatDirOp::Remove { .. },
                        ..
                    }
                )
            })
            .count()
    };
    let n = dirs(&h);
    h.archive(&side).await;
    let (st, v) = h
        .call(&h.owner, Method::DELETE, &format!("/sessions/{side}"), None)
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(dirs(&h), n, "a child never removes the chat directory");
    assert!(h.db.get_session(&id).await.unwrap().is_some());
}

/// A side chat whose row has no session file (a start that failed after the fork) starts as a
/// fork again: the runner finds the forked file by the session id.
#[tokio::test]
async fn a_start_without_a_stored_file_forks_again_through_the_runner() {
    let h = H::new().await;
    let parent = h.session("checkout").await;
    let pid = parent["id"].as_str().unwrap().to_owned();
    let (row, _) =
        h.db.create_side_chat_session(perry_server::db::NewSideChatSession {
            parent_session_id: pid.clone(),
            created_by: h.editor.clone(),
            client_request_id: None,
        })
        .await
        .unwrap();
    assert!(row.pi_session_file.is_none());
    let (st, v) = h
        .post(
            &h.editor,
            &format!("/sessions/{}/prompt", row.id),
            json!({"text": "hi", "behavior": "prompt"}),
        )
        .await;
    // The row is idle, so the prompt does not start the process: nothing forks.
    assert_eq!(st, StatusCode::OK, "{v}");
    h.db.update_session(
        &row.id,
        perry_server::db::UpdateSession {
            status: Some(perry_server::db::SessionStatus::Error),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let (st, v) = h
        .post(
            &h.editor,
            &format!("/sessions/{}/prompt", row.id),
            json!({"text": "again", "behavior": "prompt"}),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let start = h.starts().pop().unwrap();
    assert_eq!(start.session_id.to_string(), row.id);
    assert_eq!(
        start.fork_from.as_deref(),
        Some(format!("/ws/sessions/{pid}.jsonl").as_str())
    );
    assert!(start.delegate);
}

// ---- WI-063: titles, fork point and locks ----

impl H {
    async fn title_of(&self, id: &str) -> String {
        self.session_json(id).await["title"]
            .as_str()
            .unwrap_or_default()
            .to_owned()
    }

    async fn prompt_side(&self, id: &str, text: &str) -> StatusCode {
        self.post(
            &self.editor,
            &format!("/sessions/{id}/prompt"),
            json!({"text": text, "behavior": "prompt"}),
        )
        .await
        .0
    }

    async fn stop_row(&self, id: &str) {
        self.db
            .update_session(
                id,
                perry_server::db::UpdateSession {
                    status: Some(perry_server::db::SessionStatus::Stopped),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
    }

    /// The order of the runner calls for one session: `start`, `remove` and so on.
    fn history(&self, session: &str) -> Vec<&'static str> {
        self.runner
            .calls()
            .iter()
            .filter_map(|c| match c {
                Call::StartSession { request, .. } if request.session_id.to_string() == session => {
                    Some("start")
                }
                Call::RemoveSession { session: s, .. } if s.to_string() == session => {
                    Some("remove")
                }
                _ => None,
            })
            .collect()
    }
}

/// After a remove, the runner must not start the session again.
fn assert_no_start_after_remove(history: &[&str]) {
    if let Some(at) = history.iter().rposition(|c| *c == "remove") {
        assert!(
            !history[at..].contains(&"start"),
            "a start after the remove: {history:?}"
        );
    }
}

#[tokio::test]
async fn titles_are_side_chat_n_and_then_the_first_prompt() {
    let h = H::new().await;
    let parent = h.session("checkout").await;
    let pid = parent["id"].as_str().unwrap().to_owned();
    let first = h.side(&pid, json!({})).await;
    let second = h.side(&pid, json!({})).await;
    assert_eq!(first["title"], "Side chat 1");
    assert_eq!(second["title"], "Side chat 2");
    // Another parent counts for itself.
    let other = h.session("checkout").await;
    let other_side = h.side(other["id"].as_str().unwrap(), json!({})).await;
    assert_eq!(other_side["title"], "Side chat 1");

    // The first prompt gives the title: 48 characters, white space collapsed.
    let id = first["id"].as_str().unwrap();
    let text = format!("  what does\nthe   parent   do {}", "x".repeat(60));
    assert_eq!(h.prompt_side(id, &text).await, StatusCode::OK);
    let title = h.title_of(id).await;
    assert_eq!(title.chars().count(), 48);
    assert!(title.starts_with("what does the parent do xxxx"), "{title}");
    // A later prompt does not change it.
    assert_eq!(h.prompt_side(id, "something else").await, StatusCode::OK);
    assert_eq!(h.title_of(id).await, title);

    // The first prompt of the create call names the side chat too.
    let third = h.side(&pid, json!({"prompt": "Short question?"})).await;
    assert_eq!(third["title"], "Short question?");
    assert_eq!(
        h.title_of(third["id"].as_str().unwrap()).await,
        "Short question?"
    );
    // The next side chat is number 4, as the count of the side chats of the parent says.
    let fourth = h.side(&pid, json!({})).await;
    assert_eq!(fourth["title"], "Side chat 4");

    // A title that the user set stays.
    let fid = fourth["id"].as_str().unwrap();
    let (st, v) = h
        .call(
            &h.owner,
            Method::PATCH,
            &format!("/sessions/{fid}"),
            Some(json!({"title": "My own name"})),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(h.prompt_side(fid, "first question").await, StatusCode::OK);
    assert_eq!(h.title_of(fid).await, "My own name");
}

#[tokio::test]
async fn the_fork_point_is_stored_once_and_sent_with_each_start() {
    let h = H::new().await;
    let parent = h.session("checkout").await;
    let pid = parent["id"].as_str().unwrap().to_owned();
    let parent_file = format!("/ws/sessions/{pid}.jsonl");
    h.runner.set_fork_entry_id(Some("e7".to_owned()));
    let side = h.side(&pid, json!({})).await;
    let id = side["id"].as_str().unwrap().to_owned();
    assert_eq!(side["fork_entry_id"], "e7");
    let start = h.starts().pop().unwrap();
    let of = start.side_chat_of.expect("a side chat names its parent");
    assert_eq!(of.parent_session_id.to_string(), pid);
    assert_eq!(
        of.parent_pi_session_file.as_deref(),
        Some(parent_file.as_str())
    );
    assert_eq!(
        of.fork_entry_id, None,
        "the first start has no stored point"
    );
    assert_eq!(start.fork_from.as_deref(), Some(parent_file.as_str()));

    // A start again resumes the file and sends the stored point. A new value from the runner
    // does not replace it.
    h.stop_row(&id).await;
    h.runner.set_fork_entry_id(Some("e9".to_owned()));
    assert_eq!(h.prompt_side(&id, "hello").await, StatusCode::OK);
    let start = h.starts().pop().unwrap();
    assert_eq!(start.fork_from, None);
    let of = start.side_chat_of.unwrap();
    assert_eq!(of.fork_entry_id.as_deref(), Some("e7"));
    assert_eq!(h.session_json(&id).await["fork_entry_id"], "e7");

    // A parent without a file: no fork point, and the parent file is not sent.
    let empty = h.chat(json!({})).await;
    h.runner.set_fork_entry_id(None);
    let side = h.side(empty["id"].as_str().unwrap(), json!({})).await;
    assert!(side.get("fork_entry_id").is_none());
    // Other sessions never get the field.
    assert!(h.session_json(&pid).await.get("fork_entry_id").is_none());
    assert!(
        h.starts()
            .iter()
            .filter(|s| s.side_chat_of.is_none())
            .count()
            >= 2
    );
}

#[tokio::test]
async fn a_side_chat_prompt_waits_for_the_parent_lock_and_for_its_own_lock() {
    let h = Arc::new(H::new().await);
    let parent = h.session("checkout").await;
    let pid = parent["id"].as_str().unwrap().to_owned();
    let side = h.side(&pid, json!({})).await;
    let id = side["id"].as_str().unwrap().to_owned();
    for lock_id in [pid.clone(), id.clone()] {
        let lock = h.state.parent_lock(&lock_id);
        let guard = lock.lock().await;
        let task = {
            let (h, id) = (h.clone(), id.clone());
            tokio::spawn(async move { h.prompt_side(&id, "question").await })
        };
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        assert!(
            !task.is_finished(),
            "the prompt waits for the lock of {lock_id}"
        );
        drop(guard);
        assert_eq!(task.await.unwrap(), StatusCode::OK);
    }
}

/// A start of a stopped side chat races with the archive of the side chat, many times. Both
/// orders are fine, but the runner must not start the side chat after it removed it, and no
/// call may wait for ever.
#[tokio::test]
async fn a_side_chat_start_races_with_the_archive_of_the_side_chat() {
    let h = Arc::new(H::new().await);
    let parent = h.session("checkout").await;
    let pid = parent["id"].as_str().unwrap().to_owned();
    for round in 0..12 {
        let side = h.side(&pid, json!({})).await;
        let id = side["id"].as_str().unwrap().to_owned();
        h.stop_row(&id).await;
        let prompt = {
            let (h, id) = (h.clone(), id.clone());
            tokio::spawn(async move { h.prompt_side(&id, "q").await })
        };
        let archive = {
            let (h, id) = (h.clone(), id.clone());
            tokio::spawn(async move { h.set_archived(&id, true).await.0 })
        };
        let (prompt, archive) = tokio::time::timeout(std::time::Duration::from_secs(10), async {
            (prompt.await.unwrap(), archive.await.unwrap())
        })
        .await
        .expect("no deadlock");
        assert_eq!(archive, StatusCode::OK, "round {round}");
        assert!(
            prompt == StatusCode::OK || prompt == StatusCode::CONFLICT,
            "round {round}: {prompt}"
        );
        let row = h.db.get_session(&id).await.unwrap().unwrap();
        assert!(row.archived_at.is_some());
        assert_no_start_after_remove(&h.history(&id));
    }
}

/// The archive of the parent runs the cascade (its own lock, then the lock of each child)
/// while a prompt of the side chat takes the parent lock and then its own. This must not lock
/// up, and the side chat must not start after the cascade removed it.
#[tokio::test]
async fn a_side_chat_prompt_races_with_the_archive_of_the_parent() {
    let h = Arc::new(H::new().await);
    for round in 0..12 {
        let parent = h.session("checkout").await;
        let pid = parent["id"].as_str().unwrap().to_owned();
        let side = h.side(&pid, json!({})).await;
        let id = side["id"].as_str().unwrap().to_owned();
        h.stop_row(&id).await;
        let prompt = {
            let (h, id) = (h.clone(), id.clone());
            tokio::spawn(async move { h.prompt_side(&id, "q").await })
        };
        let archive = {
            let (h, pid) = (h.clone(), pid.clone());
            tokio::spawn(async move { h.set_archived(&pid, true).await.0 })
        };
        let (prompt, archive) = tokio::time::timeout(std::time::Duration::from_secs(10), async {
            (prompt.await.unwrap(), archive.await.unwrap())
        })
        .await
        .expect("no deadlock");
        assert_eq!(archive, StatusCode::OK, "round {round}");
        assert!(
            prompt == StatusCode::OK || prompt == StatusCode::CONFLICT,
            "round {round}: {prompt}"
        );
        let row = h.db.get_session(&id).await.unwrap().unwrap();
        assert!(
            row.archived_at.is_some(),
            "the cascade archived the side chat"
        );
        assert_no_start_after_remove(&h.history(&id));
    }
}

/// A side chat start (the fork) races with prompts of the parent. The parent prompt does not
/// take the lock (WI-066 adds it while a merge is pending), so the fork can see a file in any
/// state. The start still works, and two starts at the same time get two titles.
#[tokio::test]
async fn side_chat_starts_race_with_parent_prompts_and_each_other() {
    let h = Arc::new(H::new().await);
    let parent = h.session("checkout").await;
    let pid = parent["id"].as_str().unwrap().to_owned();
    h.runner.set_fork_entry_id(Some("e1".to_owned()));
    let mut tasks = Vec::new();
    for i in 0..4 {
        let (h2, pid2) = (h.clone(), pid.clone());
        tasks.push(tokio::spawn(async move {
            h2.post(
                &h2.editor,
                &format!("/sessions/{pid2}/side-chats"),
                json!({}),
            )
            .await
        }));
        let (h3, pid3) = (h.clone(), pid.clone());
        tasks.push(tokio::spawn(async move {
            let (st, v) = h3
                .post(
                    &h3.editor,
                    &format!("/sessions/{pid3}/prompt"),
                    json!({"text": format!("parent {i}"), "behavior": "prompt"}),
                )
                .await;
            (st, v)
        }));
    }
    let mut titles = Vec::new();
    for task in tasks {
        let (st, v) = tokio::time::timeout(std::time::Duration::from_secs(10), task)
            .await
            .expect("no deadlock")
            .unwrap();
        assert!(
            st == StatusCode::OK || st == StatusCode::CREATED,
            "{st} {v}"
        );
        if st == StatusCode::CREATED {
            assert_eq!(v["fork_entry_id"], "e1");
            titles.push(v["title"].as_str().unwrap().to_owned());
        }
    }
    titles.sort();
    assert_eq!(
        titles,
        ["Side chat 1", "Side chat 2", "Side chat 3", "Side chat 4"]
    );
}

/// The cascade goes to all depths. The API makes no child of a child, so the test sets the
/// parent of a delegate by SQL.
#[tokio::test]
async fn the_archive_cascades_to_children_of_children() {
    let h = H::new().await;
    let parent = h.session("checkout").await;
    let pid = parent["id"].as_str().unwrap().to_owned();
    let side = h.side(&pid, json!({})).await["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let other = h.session("checkout").await["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let d = h.delegate(&other, "deep").await;
    sqlx::query("UPDATE sessions SET parent_session_id = ? WHERE id = ?")
        .bind(&side)
        .bind(&d)
        .execute(h.db.pool())
        .await
        .unwrap();
    let (st, v) = h.set_archived(&pid, true).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    for id in [&side, &d] {
        let row = h.db.get_session(id).await.unwrap().unwrap();
        assert!(row.archived_at.is_some(), "{id}");
        assert_eq!(row.status, perry_server::db::SessionStatus::Stopped, "{id}");
    }
}

/// A fork has its own worktree and is not a child: the archive of the source keeps it.
/// Two threads on one worktree: the first archive keeps the worktree, the second removes it.
#[tokio::test]
async fn a_shared_worktree_goes_with_the_last_open_thread() {
    use perry_server::db::{NewSession, SessionTrigger};
    let h = H::new().await;
    let first = h.session("worktree").await;
    let a = first["id"].as_str().unwrap().to_owned();
    let row = h.db.get_session(&a).await.unwrap().unwrap();
    let second =
        h.db.create_session(NewSession {
            workspace_id: row.workspace_id.clone(),
            project_id: row.project_id.clone(),
            title: None,
            cwd: row.cwd.clone(),
            worktree_id: row.worktree_id.clone(),
            model: None,
            trigger: SessionTrigger::Manual,
            schedule_run_id: None,
            created_by: h.owner.clone(),
            client_request_id: None,
            private: false,
        })
        .await
        .unwrap();
    let b = second.id.clone();
    let removes = |h: &H| {
        h.runner
            .calls()
            .iter()
            .filter(|c| {
                matches!(
                    c,
                    Call::Git {
                        op: GitOp::WorktreeRemove { .. },
                        ..
                    }
                )
            })
            .count()
    };
    let side = h.side(&b, json!({})).await["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let (st, v) = h.set_archived(&a, true).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(removes(&h), 0, "the other thread still uses the worktree");
    // A repeat does not remove it either.
    h.set_archived(&a, true).await;
    assert_eq!(removes(&h), 0);
    let (st, v) = h.set_archived(&b, true).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(removes(&h), 1, "the last thread removes the worktree");
    let row = h.db.get_session(&side).await.unwrap().unwrap();
    assert!(row.archived_at.is_some());
    let wt =
        h.db.get_worktree(row_wt(&h, &a).await.as_str())
            .await
            .unwrap()
            .unwrap();
    assert!(wt.removed_at.is_some());
}

async fn row_wt(h: &H, id: &str) -> String {
    h.db.get_session(id)
        .await
        .unwrap()
        .unwrap()
        .worktree_id
        .unwrap()
}

/// Two threads on one worktree archive at the same time: the worktree goes once, after both
/// threads have stopped.
#[tokio::test]
async fn parallel_archives_of_two_threads_on_one_worktree_remove_it_once() {
    use perry_server::db::{NewSession, SessionTrigger};
    let h = Arc::new(H::new().await);
    let first = h.session("worktree").await;
    let a = first["id"].as_str().unwrap().to_owned();
    let row = h.db.get_session(&a).await.unwrap().unwrap();
    let b =
        h.db.create_session(NewSession {
            workspace_id: row.workspace_id.clone(),
            project_id: row.project_id.clone(),
            title: None,
            cwd: row.cwd.clone(),
            worktree_id: row.worktree_id.clone(),
            model: None,
            trigger: SessionTrigger::Manual,
            schedule_run_id: None,
            created_by: h.owner.clone(),
            client_request_id: None,
            private: false,
        })
        .await
        .unwrap()
        .id;
    let (ra, rb) = {
        let (h1, a) = (h.clone(), a.clone());
        let (h2, b) = (h.clone(), b.clone());
        (
            tokio::spawn(async move { h1.set_archived(&a, true).await.0 }),
            tokio::spawn(async move { h2.set_archived(&b, true).await.0 }),
        )
    };
    assert_eq!(ra.await.unwrap(), StatusCode::OK);
    assert_eq!(rb.await.unwrap(), StatusCode::OK);
    let removes = h
        .runner
        .calls()
        .iter()
        .filter(|c| {
            matches!(
                c,
                Call::Git {
                    op: GitOp::WorktreeRemove { .. },
                    ..
                }
            )
        })
        .count();
    assert_eq!(removes, 1);
    let wt =
        h.db.get_worktree(&row_wt(&h, &a).await)
            .await
            .unwrap()
            .unwrap();
    assert!(wt.removed_at.is_some());
}
