//! Tests of chats (WI-046): sessions without a project. They use the fake runner.

use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::extract::Request;
use axum::http::{Method, StatusCode};
use axum::middleware::{Next, from_fn};
use axum::response::Response;
use http_body_util::BodyExt;
use perry_protocol::WorkspaceId;
use perry_protocol::runner::{ChatDirOp, RunnerRequest, RunnerResponse};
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

    fn dir_calls(&self) -> Vec<ChatDirOp> {
        self.runner
            .calls()
            .into_iter()
            .filter_map(|c| match c {
                Call::ChatDir { op, .. } => Some(op),
                _ => None,
            })
            .collect()
    }

    fn removed_dirs(&self) -> usize {
        self.dir_calls()
            .iter()
            .filter(|op| matches!(op, ChatDirOp::Remove { .. }))
            .count()
    }

    fn prompts(&self) -> usize {
        self.runner
            .calls()
            .iter()
            .filter(|c| matches!(c, Call::Rpc { command, .. } if command["type"] == "prompt"))
            .count()
    }
}

fn slug_of(cwd: &str) -> &str {
    cwd.strip_prefix("/ws/chats/").expect("a chat directory")
}

#[tokio::test]
async fn create_makes_the_directory_then_starts_pi_in_it() {
    let h = H::new().await;
    let v = h
        .chat(json!({"title": "Notes", "model": "m1", "prompt": "hi", "thinking": "high"}))
        .await;
    assert_eq!(v["project_id"], Value::Null);
    assert_eq!(v["workspace_id"], h.ws);
    assert_eq!(v["worktree"], Value::Null);
    assert_eq!(v["title"], "Notes");
    assert_eq!(v["trigger"], "manual");
    assert!(v.get("prompt_error").is_none(), "{v}");
    let cwd = v["cwd"].as_str().unwrap();
    let slug = slug_of(cwd).to_owned();

    let calls = h.runner.calls();
    let made = calls
        .iter()
        .position(
            |c| matches!(c, Call::ChatDir { op: ChatDirOp::Create { slug: s }, .. } if *s == slug),
        )
        .expect("the directory is made");
    let started = calls
        .iter()
        .position(|c| matches!(c, Call::StartSession { request, .. } if request.cwd == cwd))
        .expect("pi starts in the chat directory");
    assert!(made < started);
    assert_eq!(h.prompts(), 1);

    // The row has no project, and the session reads back the same.
    let (st, got) = h
        .get(
            &h.viewer,
            &format!("/sessions/{}", v["id"].as_str().unwrap()),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(got["project_id"], Value::Null);
}

#[tokio::test]
async fn create_checks_the_input_and_the_rights() {
    let h = H::new().await;
    let path = h.chats();
    for body in [
        json!({"prompt": "  "}),
        json!({"thinking": ""}),
        json!({"client_request_id": ""}),
    ] {
        let (st, v) = h.post(&h.editor, &path, body).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{v}");
    }
    // A viewer cannot make a chat. A stranger cannot see the workspace.
    let (st, _) = h.post(&h.viewer, &path, json!({})).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = h.post(&h.stranger, &path, json!({})).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    // No directory was made for any of the failed calls.
    assert!(h.dir_calls().is_empty());
    let (st, _) = h
        .post(
            &h.editor,
            "/workspaces/018f6b2e-7c3a-7b1e-8a4d-0000000000ff/sessions",
            json!({}),
        )
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn create_is_idempotent_and_keeps_the_prompt_error() {
    let h = H::new().await;
    let body = json!({"prompt": "hi", "client_request_id": "req-1"});
    let first = h.chat(body.clone()).await;
    let before = h.runner.calls().len();
    let (st, again) = h.post(&h.editor, &h.chats(), body.clone()).await;
    assert_eq!(st, StatusCode::OK, "{again}");
    assert_eq!(again["id"], first["id"]);
    assert_eq!(h.runner.calls().len(), before);
    assert_eq!(h.prompts(), 1);

    // The id is per user.
    let (st, other) = h.post(&h.owner, &h.chats(), body.clone()).await;
    assert_eq!(st, StatusCode::CREATED);
    assert_ne!(other["id"], first["id"]);

    // A project create with the id of a chat is refused.
    let (st, v) = h
        .post(
            &h.editor,
            &format!("/projects/{}/sessions", h.project),
            json!({"mode": "checkout", "client_request_id": "req-1"}),
        )
        .await;
    assert_eq!(st, StatusCode::CONFLICT, "{v}");

    // A failed first prompt gives `prompt_error`, and a repeat tells it again.
    h.runner.set_rpc_reply(
        "prompt",
        json!({"type": "response", "success": false, "error": "no api key"}),
    );
    let body = json!({"prompt": "hi", "client_request_id": "req-2"});
    let failed = h.chat(body.clone()).await;
    assert!(
        failed["prompt_error"]
            .as_str()
            .is_some_and(|e| !e.is_empty())
    );
    let (st, again) = h.post(&h.editor, &h.chats(), body).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(again["id"], failed["id"]);
    assert_eq!(again["prompt_error"], failed["prompt_error"]);
}

#[tokio::test]
async fn parallel_creates_with_the_same_id_make_one_chat_and_one_directory() {
    let h = H::new().await;
    let body = json!({"client_request_id": "req-p"});
    let path = h.chats();
    let (a, b) = tokio::join!(
        h.post(&h.editor, &path, body.clone()),
        h.post(&h.editor, &path, body.clone())
    );
    assert!(a.0.is_success() && b.0.is_success(), "{a:?} {b:?}");
    assert_eq!(a.1["id"], b.1["id"]);
    let makes = h
        .dir_calls()
        .iter()
        .filter(|op| matches!(op, ChatDirOp::Create { .. }))
        .count();
    assert_eq!(makes, 1);
    assert_eq!(h.removed_dirs(), 0);
}

#[tokio::test]
async fn a_failed_start_or_directory_leaves_nothing() {
    let h = H::new().await;
    h.runner
        .fail_next_start(RunnerError::Unavailable("no pi".to_owned()));
    let (st, v) = h.post(&h.editor, &h.chats(), json!({})).await;
    assert!(!st.is_success(), "{v}");
    // The row is gone and the directory is removed again.
    assert_eq!(h.removed_dirs(), 1);
    let (_, list) = h.get(&h.owner, &h.chats()).await;
    assert!(list["items"].as_array().unwrap().is_empty());

    h.runner
        .fail_next_chat_dir(RunnerError::Unavailable("disk".to_owned()));
    let (st, _) = h.post(&h.editor, &h.chats(), json!({})).await;
    assert!(!st.is_success());
    let (_, list) = h.get(&h.owner, &h.chats()).await;
    assert!(list["items"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn lists_show_a_chat_and_the_project_filter_does_not() {
    let h = H::new().await;
    let chat = h.chat(json!({})).await;
    let (st, project_session) = h
        .post(
            &h.editor,
            &format!("/projects/{}/sessions", h.project),
            json!({"mode": "checkout"}),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED);
    let (_, all) = h.get(&h.viewer, &h.chats()).await;
    assert_eq!(all["items"].as_array().unwrap().len(), 2);
    let (_, by_project) = h
        .get(&h.viewer, &format!("{}?project={}", h.chats(), h.project))
        .await;
    let items = by_project["items"].as_array().unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["id"], project_session["id"]);
    assert_ne!(items[0]["id"], chat["id"]);
    // A stranger sees nothing of the workspace.
    let (st, _) = h.get(&h.stranger, &h.chats()).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn session_endpoints_take_the_workspace_from_the_chat() {
    let h = H::new().await;
    let chat = h.chat(json!({})).await;
    let id = chat["id"].as_str().unwrap();
    let cwd = chat["cwd"].as_str().unwrap();
    // View: a viewer reads. A stranger does not.
    for path in [
        format!("/sessions/{id}"),
        format!("/sessions/{id}/files"),
        format!("/sessions/{id}/worktree-status"),
        format!("/sessions/{id}/prompts"),
        format!("/sessions/{id}/delegates"),
    ] {
        let (st, v) = h.get(&h.viewer, &path).await;
        assert_eq!(st, StatusCode::OK, "{path}: {v}");
        let (st, _) = h.get(&h.stranger, &path).await;
        assert_eq!(st, StatusCode::NOT_FOUND, "{path}");
    }
    // The files API reads the chat directory. A chat has no worktree status.
    assert!(
        h.runner
            .calls()
            .iter()
            .any(|c| matches!(c, Call::Fs { cwd: c, .. } if c == cwd))
    );
    let (_, status) = h
        .get(&h.viewer, &format!("/sessions/{id}/worktree-status"))
        .await;
    assert_eq!(status["status"], Value::Null);

    // Prompt: an editor sends. A viewer does not.
    let path = format!("/sessions/{id}/prompt");
    let (st, v) = h
        .post(
            &h.editor,
            &path,
            json!({"text": "go", "behavior": "prompt"}),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let (st, _) = h
        .post(
            &h.viewer,
            &path,
            json!({"text": "go", "behavior": "prompt"}),
        )
        .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = h
        .post(&h.editor, &format!("/sessions/{id}/abort"), json!({}))
        .await;
    assert_eq!(st, StatusCode::OK);

    // Marks.
    let (st, v) = h
        .call(
            &h.viewer,
            Method::PUT,
            &format!("/sessions/{id}/marks"),
            Some(json!({"seen_rev": 0})),
        )
        .await;
    assert!(st.is_success(), "{st} {v}");

    // The terminal opens in the chat directory.
    let (st, t) = h
        .post(
            &h.editor,
            &format!("/sessions/{id}/terminals"),
            json!({"cols": 80, "rows": 24}),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{t}");
    assert!(
        h.runner
            .calls()
            .iter()
            .any(|c| matches!(c, Call::TerminalOpen { request, .. } if request.cwd == cwd))
    );
}

#[tokio::test]
async fn archive_keeps_the_directory_and_restore_needs_nothing_more() {
    let h = H::new().await;
    let git = |h: &H| {
        h.runner
            .calls()
            .iter()
            .filter(|c| matches!(c, Call::Git { .. }))
            .count()
    };
    let chat = h.chat(json!({})).await;
    let id = chat["id"].as_str().unwrap();
    let git_before = git(&h);
    h.archive(id).await;
    assert_eq!(h.removed_dirs(), 0);
    let (st, v) = h
        .call(
            &h.owner,
            Method::PATCH,
            &format!("/sessions/{id}"),
            Some(json!({"archived": false})),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["archived_at"], Value::Null);
    assert_eq!(h.removed_dirs(), 0);
    assert_eq!(git(&h), git_before, "a chat has no git work");
}

#[tokio::test]
async fn delete_removes_the_children_then_the_directory_and_a_retry_works() {
    let h = H::new().await;
    let chat = h.chat(json!({})).await;
    let id = chat["id"].as_str().unwrap().to_owned();
    let slug = slug_of(chat["cwd"].as_str().unwrap()).to_owned();

    // A delegate of a chat shares the directory and has no project.
    let delegate = h
        .state
        .request_handler()
        .handle(
            h.wid(),
            RunnerRequest::CreateDelegate {
                delegate_key: format!("{id}/call-1"),
                parent_session_id: id.parse().unwrap(),
                task: "part".to_owned(),
                title: None,
                model: None,
            },
        )
        .await;
    let RunnerResponse::DelegateCreated { session_id } = delegate else {
        panic!("expected a delegate, got {delegate:?}");
    };
    let (_, d) = h.get(&h.viewer, &format!("/sessions/{session_id}")).await;
    assert_eq!(d["project_id"], Value::Null);
    assert_eq!(d["cwd"], chat["cwd"]);
    assert_eq!(d["parent_session_id"], id);

    // The chat must be archived first. The archive archives the delegate too.
    let (st, _) = h
        .call(&h.owner, Method::DELETE, &format!("/sessions/{id}"), None)
        .await;
    assert_eq!(st, StatusCode::CONFLICT);
    h.archive(&id).await;
    assert_eq!(h.removed_dirs(), 0);

    // A runner that cannot remove a session keeps the rows and the directory.
    h.runner
        .fail_next_remove(RunnerError::Unavailable("busy".to_owned()));
    let (st, _) = h
        .call(&h.owner, Method::DELETE, &format!("/sessions/{id}"), None)
        .await;
    assert!(!st.is_success());
    assert_eq!(h.removed_dirs(), 0);
    assert!(h.db.get_session(&id).await.unwrap().is_some());

    // A failed directory removal keeps the rows. The retry removes both.
    h.runner
        .fail_next_chat_dir(RunnerError::Unavailable("disk".to_owned()));
    let (st, _) = h
        .call(&h.owner, Method::DELETE, &format!("/sessions/{id}"), None)
        .await;
    assert!(!st.is_success());
    assert!(h.db.get_session(&id).await.unwrap().is_some());
    let (st, v) = h
        .call(&h.owner, Method::DELETE, &format!("/sessions/{id}"), None)
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert!(h.db.get_session(&id).await.unwrap().is_none());
    assert!(
        h.db.get_session(&session_id.to_string())
            .await
            .unwrap()
            .is_none()
    );

    // The delegate left the runner before the directory went.
    let calls = h.runner.calls();
    let child_gone = calls
        .iter()
        .rposition(|c| matches!(c, Call::RemoveSession { session, .. } if *session == session_id))
        .expect("the child is removed in the runner");
    let dir_gone = calls
        .iter()
        .rposition(
            |c| matches!(c, Call::ChatDir { op: ChatDirOp::Remove { slug: s }, .. } if *s == slug),
        )
        .expect("the directory is removed");
    assert!(child_gone < dir_gone);
}

#[tokio::test]
async fn delete_of_a_delegate_keeps_the_shared_directory() {
    let h = H::new().await;
    let chat = h.chat(json!({})).await;
    let id = chat["id"].as_str().unwrap().to_owned();
    let delegate = h
        .state
        .request_handler()
        .handle(
            h.wid(),
            RunnerRequest::CreateDelegate {
                delegate_key: format!("{id}/call-1"),
                parent_session_id: id.parse().unwrap(),
                task: "part".to_owned(),
                title: None,
                model: None,
            },
        )
        .await;
    let RunnerResponse::DelegateCreated { session_id } = delegate else {
        panic!("{delegate:?}");
    };
    let did = session_id.to_string();
    h.archive(&did).await;
    let (st, v) = h
        .call(&h.owner, Method::DELETE, &format!("/sessions/{did}"), None)
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(h.removed_dirs(), 0);
    assert!(h.db.get_session(&id).await.unwrap().is_some());
}
