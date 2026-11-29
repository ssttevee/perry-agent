//! Tests of the fork from a message (WI-064). They use the fake runner.

use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::extract::Request;
use axum::http::{Method, StatusCode};
use axum::middleware::{Next, from_fn};
use axum::response::Response;
use http_body_util::BodyExt;
use perry_protocol::runner::{ChatDirOp, GitOp};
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

    async fn fork(&self, who: &str, id: &str, entry: &str) -> (StatusCode, Value) {
        self.post(
            who,
            &format!("/sessions/{id}/fork"),
            json!({"entry_id": entry}),
        )
        .await
    }

    fn fork_calls(&self) -> Vec<perry_server::api::runner::ForkSession> {
        self.runner
            .calls()
            .into_iter()
            .filter_map(|c| match c {
                Call::ForkSession { request, .. } => Some(request),
                _ => None,
            })
            .collect()
    }

    fn git_ops(&self) -> Vec<GitOp> {
        self.runner
            .calls()
            .into_iter()
            .filter_map(|c| match c {
                Call::Git { op, .. } => Some(op),
                _ => None,
            })
            .collect()
    }
}

#[tokio::test]
async fn a_chat_fork_makes_a_new_chat_directory_and_a_top_level_session() {
    let h = H::new().await;
    let chat = h.chat(json!({"title": "Talk", "model": "m0"})).await;
    let id = chat["id"].as_str().unwrap().to_owned();
    h.runner.set_fork_text("the old prompt");
    let (st, v) = h.fork(&h.editor, &id, "e5").await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    assert_eq!(v["text"], "the old prompt");
    assert_eq!(v["forked_from"], json!(id));
    assert_eq!(v["title"], "Fork of Talk");
    assert_eq!(v["model"], "m0");
    assert!(v["parent_session_id"].is_null(), "top-level: {v}");
    assert_ne!(v["cwd"], chat["cwd"], "a new chat directory");
    assert!(v["cwd"].as_str().unwrap().contains("/chats/c-"));
    assert!(v["project_id"].is_null());
    let new_id = v["id"].as_str().unwrap();
    // The session is stored with the file of the runner.
    let row = h.db.get_session(new_id).await.unwrap().unwrap();
    assert_eq!(row.forked_from.as_deref(), Some(id.as_str()));
    assert_eq!(
        row.pi_session_file.as_deref(),
        Some(format!("/ws/sessions/{new_id}.jsonl").as_str())
    );
    // The runner got the file of the source and the entry.
    let calls = h.fork_calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].entry_id, "e5");
    assert_eq!(
        calls[0].parent_pi_session_file,
        format!("/ws/sessions/{id}.jsonl")
    );
    assert_eq!(calls[0].cwd, v["cwd"].as_str().unwrap());
    // The source is not a parent: it has no child.
    assert_eq!(h.child_count(&id).await, 0);
    // The list of the workspace has both sessions.
    let (_, list) = h
        .get(&h.owner, &format!("/workspaces/{}/sessions", h.ws))
        .await;
    assert_eq!(list["items"].as_array().unwrap().len(), 2, "{list}");
}

#[tokio::test]
async fn a_worktree_fork_starts_at_the_head_of_the_source_worktree() {
    let h = H::new().await;
    let source = h.session("worktree").await;
    let id = source["id"].as_str().unwrap().to_owned();
    let (st, v) = h.fork(&h.editor, &id, "e1").await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    let wt = &v["worktree"];
    assert_ne!(wt["id"], source["worktree"]["id"], "a new worktree: {v}");
    assert_ne!(wt["path"], source["worktree"]["path"]);
    assert_eq!(wt["base_branch"], source["worktree"]["base_branch"]);
    assert_eq!(v["cwd"], wt["path"]);
    assert_eq!(v["project_id"], source["project_id"]);
    assert_eq!(v["forked_from"], json!(id));
    let fork_ops: Vec<_> = h
        .git_ops()
        .into_iter()
        .filter_map(|op| match op {
            GitOp::WorktreeFork {
                worktree_path,
                from_worktree_path,
                branch,
                ..
            } => Some((worktree_path, from_worktree_path, branch)),
            _ => None,
        })
        .collect();
    assert_eq!(fork_ops.len(), 1, "{:?}", h.git_ops());
    assert_eq!(fork_ops[0].0, wt["path"].as_str().unwrap());
    assert_eq!(fork_ops[0].1, source["worktree"]["path"].as_str().unwrap());
    assert_eq!(fork_ops[0].2, wt["branch"].as_str().unwrap());
    // The new worktree stores the commit of the fork.
    let row =
        h.db.get_worktree(wt["id"].as_str().unwrap())
            .await
            .unwrap()
            .unwrap();
    assert_eq!(
        row.base_commit.as_deref(),
        Some("fedcba9876543210fedcba9876543210fedcba98")
    );
}

#[tokio::test]
async fn a_checkout_fork_shares_the_project_checkout() {
    let h = H::new().await;
    let source = h.session("checkout").await;
    let id = source["id"].as_str().unwrap().to_owned();
    let (st, v) = h.fork(&h.editor, &id, "e1").await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    assert_eq!(v["cwd"], source["cwd"]);
    assert!(v["worktree"].is_null());
    assert!(
        h.git_ops()
            .iter()
            .all(|op| !matches!(op, GitOp::WorktreeFork { .. }))
    );
}

#[tokio::test]
async fn the_rights_are_those_of_use_sessions() {
    let h = H::new().await;
    let id = h.chat(json!({})).await["id"].as_str().unwrap().to_owned();
    let (st, _) = h.fork(&h.viewer, &id, "e1").await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = h.fork(&h.stranger, &id, "e1").await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    assert!(h.fork_calls().is_empty());
    let (st, v) = h.fork(&h.owner, &id, "").await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{v}");
    let (st, _) = h
        .post(
            &h.editor,
            "/sessions/00000000-0000-7000-8000-000000000000/fork",
            json!({"entry_id": "e"}),
        )
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn an_archived_source_a_child_and_a_session_without_a_file_cannot_be_forked() {
    let h = H::new().await;
    // No pi file yet.
    let id = h.chat(json!({})).await["id"].as_str().unwrap().to_owned();
    h.db.update_session(
        &id,
        perry_server::db::UpdateSession {
            pi_session_file: Some(None),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let (st, v) = h.fork(&h.editor, &id, "e1").await;
    assert_eq!(st, StatusCode::CONFLICT, "{v}");
    assert!(
        v["message"].as_str().unwrap().contains("no messages"),
        "{v}"
    );
    // A side chat.
    let parent = h.chat(json!({})).await["id"].as_str().unwrap().to_owned();
    let side = h.side(&parent, json!({})).await;
    let (st, _) = h.fork(&h.editor, side["id"].as_str().unwrap(), "e1").await;
    assert_eq!(st, StatusCode::CONFLICT);
    // An archived session.
    h.archive(&parent).await;
    let (st, _) = h.fork(&h.editor, &parent, "e1").await;
    assert_eq!(st, StatusCode::CONFLICT);
    assert!(h.fork_calls().is_empty());
}

fn rejected(code: &str) -> RunnerError {
    RunnerError::Rejected {
        code: code.to_owned(),
        message: format!("{code} message"),
    }
}

#[tokio::test]
async fn a_failed_chat_fork_removes_the_row_and_the_directory() {
    let h = H::new().await;
    let id = h.chat(json!({})).await["id"].as_str().unwrap().to_owned();
    for (code, status, api_code) in [
        ("fork_cancelled", StatusCode::CONFLICT, "fork_cancelled"),
        ("invalid_input", StatusCode::CONFLICT, "invalid_entry"),
        (
            "unsupported",
            StatusCode::NOT_IMPLEMENTED,
            "runner_outdated",
        ),
    ] {
        h.runner.fail_next_fork(rejected(code));
        let (st, v) = h.fork(&h.editor, &id, "e1").await;
        assert_eq!(st, status, "{code}: {v}");
        assert_eq!(v["code"], api_code, "{code}: {v}");
    }
    // Only the source stays. Each failed fork removed its directory.
    let (_, list) = h
        .get(&h.owner, &format!("/workspaces/{}/sessions", h.ws))
        .await;
    assert_eq!(list["items"].as_array().unwrap().len(), 1, "{list}");
    let created = h
        .runner
        .calls()
        .iter()
        .filter(|c| {
            matches!(
                c,
                Call::ChatDir {
                    op: ChatDirOp::Create { .. },
                    ..
                }
            )
        })
        .count();
    let removed = h
        .runner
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
        .count();
    assert_eq!(created, 4, "the source chat and three forks");
    assert_eq!(removed, 3);
    // The runner was told to drop each failed session.
    assert!(
        h.runner
            .calls()
            .iter()
            .any(|c| matches!(c, Call::RemoveSession { .. }))
    );
}

#[tokio::test]
async fn a_failed_worktree_fork_removes_the_new_worktree_and_keeps_the_source() {
    let h = H::new().await;
    let source = h.session("worktree").await;
    let id = source["id"].as_str().unwrap().to_owned();
    h.runner.fail_next_fork(rejected("fork_cancelled"));
    let (st, v) = h.fork(&h.editor, &id, "e1").await;
    assert_eq!(st, StatusCode::CONFLICT, "{v}");
    let removes: Vec<_> = h
        .git_ops()
        .into_iter()
        .filter_map(|op| match op {
            GitOp::WorktreeRemove { worktree_path, .. } => Some(worktree_path),
            _ => None,
        })
        .collect();
    assert_eq!(removes.len(), 1, "{:?}", h.git_ops());
    assert_ne!(removes[0], source["worktree"]["path"].as_str().unwrap());
    let rows =
        h.db.list_worktrees(source["project_id"].as_str().unwrap(), false)
            .await
            .unwrap();
    assert_eq!(rows.len(), 1, "only the worktree of the source stays");
    let (st, v) = h.get(&h.owner, &format!("/sessions/{id}")).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert!(v["archived_at"].is_null());
}

#[tokio::test]
async fn a_failed_worktree_creation_makes_no_session() {
    let h = H::new().await;
    let source = h.session("worktree").await;
    let id = source["id"].as_str().unwrap().to_owned();
    h.runner.fail_next_git(rejected("git_error"));
    let (st, v) = h.fork(&h.editor, &id, "e1").await;
    assert!(!st.is_success(), "{v}");
    assert!(h.fork_calls().is_empty());
    let (_, list) = h
        .get(&h.owner, &format!("/workspaces/{}/sessions", h.ws))
        .await;
    assert_eq!(list["items"].as_array().unwrap().len(), 1, "{list}");
}

#[tokio::test]
async fn a_fork_waits_for_the_source_lock_and_then_sees_the_archive() {
    let h = H::new().await;
    let id = h.chat(json!({})).await["id"].as_str().unwrap().to_owned();
    let lock = h.state.parent_lock(&id);
    let guard = lock.lock().await;
    let fut = h.fork(&h.editor, &id, "e1");
    tokio::pin!(fut);
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(150), &mut fut)
            .await
            .is_err(),
        "the fork waits for the lock of the source"
    );
    // The archive wins: it ran while the fork waited.
    h.db.archive_session(&id).await.unwrap();
    drop(guard);
    let (st, v) = fut.await;
    assert_eq!(st, StatusCode::CONFLICT, "{v}");
    assert!(h.fork_calls().is_empty());
}

#[tokio::test]
async fn forks_of_the_same_session_get_numbered_titles() {
    let h = H::new().await;
    let id = h.chat(json!({"title": "Talk"})).await["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let mut titles = Vec::new();
    for _ in 0..3 {
        let (st, v) = h.fork(&h.editor, &id, "e1").await;
        assert_eq!(st, StatusCode::CREATED, "{v}");
        titles.push(v["title"].as_str().unwrap().to_owned());
    }
    assert_eq!(
        titles,
        ["Fork of Talk", "Fork of Talk (2)", "Fork of Talk (3)"]
    );
}
