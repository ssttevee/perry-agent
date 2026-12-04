//! Tests of the session import route (WI-129). They use the fake runner.

use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::extract::Request;
use axum::http::{Method, StatusCode};
use axum::middleware::{Next, from_fn};
use axum::response::Response;
use base64::Engine;
use http_body_util::BodyExt;
use perry_protocol::runner::{GitOp, ImportFile, ImportOp};
use perry_server::api::fake::{Call, FakeRunner};
use perry_server::api::runner::RunnerError;
use perry_server::api::{ApiConfig, AppState, router};
use perry_server::db::{Db, OidcLogin, SecretsKey};
use perry_server::identity::{AuthMethod, AuthenticatedUser};
use serde_json::{Value, json};
use tower::ServiceExt;

#[allow(dead_code)]
#[path = "import_format/builder.rs"]
mod builder;
use builder::{Bundle, Session, thread};

const REMOTE: &str = "https://git.example.org/team/example.git";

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
        Self::with_config(ApiConfig::default()).await
    }

    async fn with_config(config: ApiConfig) -> Self {
        let db = Db::open_memory(SecretsKey::from_slice(&[7u8; 32]).unwrap())
            .await
            .unwrap();
        db.migrate().await.unwrap();
        let runner = Arc::new(FakeRunner::new());
        runner.set_strict_sessions(true);
        let state = AppState::new(db.clone(), runner.clone(), &config);
        let app = router(state).layer(from_fn(test_auth));
        let owner = user(&db, "owner").await;
        let editor = user(&db, "editor").await;
        let viewer = user(&db, "viewer").await;
        let stranger = user(&db, "stranger").await;
        let mut h = Self {
            db,
            runner,
            app,
            owner: owner.clone(),
            editor: editor.clone(),
            viewer: viewer.clone(),
            stranger,
            ws: String::new(),
            project: String::new(),
        };
        let (st, v) = h
            .json(&owner, "/workspaces", json!({"slug": "w", "name": "w"}))
            .await;
        assert_eq!(st, StatusCode::CREATED, "{v}");
        h.ws = v["id"].as_str().unwrap().to_owned();
        for (who, role) in [(&editor, "editor"), (&viewer, "viewer")] {
            let (st, v) = h
                .json(
                    &owner,
                    &format!("/workspaces/{}/members", h.ws),
                    json!({"user_id": who, "role": role}),
                )
                .await;
            assert_eq!(st, StatusCode::CREATED, "{v}");
        }
        h.project = h.add_project("example", Some(REMOTE)).await;
        h
    }

    async fn add_project(&self, slug: &str, git_url: Option<&str>) -> String {
        let mut body = json!({"slug": slug, "name": slug});
        if let Some(url) = git_url {
            body["git_url"] = json!(url);
        }
        let (st, v) = self
            .json(
                &self.owner,
                &format!("/workspaces/{}/projects", self.ws),
                body,
            )
            .await;
        assert_eq!(st, StatusCode::CREATED, "{v}");
        v["id"].as_str().unwrap().to_owned()
    }

    async fn request(
        &self,
        who: Option<&str>,
        method: Method,
        path: &str,
        content_type: &str,
        body: Body,
    ) -> (StatusCode, Value) {
        let mut req = Request::builder()
            .method(method)
            .uri(format!("/api/v1{path}"))
            .header("content-type", content_type);
        if let Some(who) = who {
            req = req.header("x-test-user", who);
        }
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

    async fn json(&self, who: &str, path: &str, body: Value) -> (StatusCode, Value) {
        self.request(
            Some(who),
            Method::POST,
            path,
            "application/json",
            Body::from(body.to_string()),
        )
        .await
    }

    async fn get(&self, who: &str, path: &str) -> (StatusCode, Value) {
        self.request(
            Some(who),
            Method::GET,
            path,
            "application/json",
            Body::empty(),
        )
        .await
    }

    async fn import_as(&self, who: Option<&str>, tar: Vec<u8>) -> (StatusCode, Value) {
        self.request(
            who,
            Method::POST,
            &format!("/workspaces/{}/imports", self.ws),
            "application/x-tar",
            Body::from(tar),
        )
        .await
    }

    async fn import(&self, tar: Vec<u8>) -> (StatusCode, Value) {
        let editor = self.editor.clone();
        self.import_as(Some(&editor), tar).await
    }

    fn calls(&self) -> Vec<Call> {
        self.runner.calls()
    }

    fn import_ops(&self) -> Vec<ImportOp> {
        self.calls()
            .into_iter()
            .filter_map(|c| match c {
                Call::ImportSession { op, .. } => Some(op),
                _ => None,
            })
            .collect()
    }

    fn git_ops(&self) -> Vec<GitOp> {
        self.calls()
            .into_iter()
            .filter_map(|c| match c {
                Call::Git { op, .. } => Some(op),
                _ => None,
            })
            .collect()
    }

    fn worktree_adds(&self) -> Vec<GitOp> {
        self.git_ops()
            .into_iter()
            .filter(|op| matches!(op, GitOp::WorktreeAdd { .. }))
            .collect()
    }

    fn worktree_removes(&self) -> usize {
        self.git_ops()
            .iter()
            .filter(|op| matches!(op, GitOp::WorktreeRemove { .. }))
            .count()
    }

    async fn session_count(&self) -> usize {
        let (_, v) = self
            .get(&self.owner, &format!("/workspaces/{}/sessions", self.ws))
            .await;
        v["items"].as_array().map_or(0, Vec::len)
    }
}

fn root_session() -> Session {
    let mut s = Session::new("sess-root", 0x1000);
    s.session_info("Fix the build");
    s.user("Please run the tests.");
    s.text("The tests pass.");
    s
}

fn one_root() -> Bundle {
    Bundle::new(vec![thread("root", "root", "Fix the build")]).session("root", &root_session())
}

/// A bundle with two roots in the same project.
fn two_roots() -> Bundle {
    let mut second = Session::new("sess-second", 0x2000);
    second.session_info("Second");
    second.user("Hello");
    second.text("Hi");
    Bundle::new(vec![
        thread("root", "root", "Fix the build"),
        thread("other", "root", "Second"),
    ])
    .session("root", &root_session())
    .session("other", &second)
}

/// The bundle of `valid-tree`, built again so that a test can change it.
fn builder_tree() -> Bundle {
    let mut root = Session::new("sess-root", 0x1000);
    root.session_info("Fix the build");
    root.user("Please run the tests.");
    root.text("The tests pass.");
    root.user("Ask a helper to check the docs.");
    root.call(
        "deleg-1",
        "delegate",
        json!({ "task": "Check the docs", "title": "Docs check" }),
    );
    root.result("deleg-1", "delegate", "The docs are fine.");
    let last = root.text("The helper says the docs are fine.");
    let mut delegate = Session::new("sess-delegate", 0x2000);
    delegate.session_info("Docs check");
    delegate.user("Check the docs");
    delegate.text("The docs are fine.");
    let mut side = root.fork("sess-side", &last, 0x3000);
    side.user("What did the helper check?");
    side.text("It checked the docs.");
    let mut side_thread = thread("side", "side_chat", "Side chat about the docs");
    side_thread["parent_key"] = json!("root");
    side_thread["fork_entry_id"] = json!(last);
    let mut delegate_thread = thread("delegate", "delegate", "Docs check");
    delegate_thread["parent_key"] = json!("root");
    delegate_thread["parent_tool_call_id"] = json!("deleg-1");
    Bundle::new(vec![
        thread("root", "root", "Fix the build"),
        delegate_thread,
        side_thread,
    ])
    .session("root", &root)
    .session("delegate", &delegate)
    .session("side", &side)
}

/// The bundle of `valid-fork`, changed by `f`.
fn fork_bundle_with(f: impl FnOnce(&mut Value)) -> Bundle {
    let mut root = Session::new("sess-root", 0x1000);
    root.session_info("Fix the build");
    root.user("Please run the tests.");
    let last = root.text("The tests pass.");
    let mut fork = root.fork("sess-fork", &last, 0x4000);
    fork.user("Try another way.");
    fork.text("I will try another way.");
    let mut t = thread("forked", "fork", "Fix the build (fork)");
    t["parent_key"] = json!("root");
    t["fork_entry_id"] = json!(last);
    Bundle::new(vec![thread("root", "root", "Fix the build"), t])
        .session("root", &root)
        .session("forked", &fork)
        .edit(f)
}

fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(format!(
        "{}/tests/fixtures/import/{name}.tar",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap()
}

/// The bytes that `put` calls sent for one file of one import, joined in order. Checks that
/// the offsets are exact and that only the last chunk has `last`.
fn staged(ops: &[ImportOp], import_id: &str, wanted: &ImportFile) -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut done = false;
    for op in ops {
        if let ImportOp::Put {
            import_id: id,
            file,
            offset,
            data,
            last,
            ..
        } = op
            && id == import_id
            && file == wanted
        {
            assert!(!done, "a chunk after the last one");
            assert_eq!(*offset, bytes.len() as u64, "exact offsets");
            bytes.extend(
                base64::engine::general_purpose::STANDARD
                    .decode(data)
                    .unwrap(),
            );
            done = *last;
        }
    }
    assert!(done, "the file is complete");
    bytes
}

fn commits(ops: &[ImportOp]) -> Vec<(String, String)> {
    ops.iter()
        .filter_map(|op| match op {
            ImportOp::Commit { import_id, cwd, .. } => Some((import_id.clone(), cwd.clone())),
            _ => None,
        })
        .collect()
}

fn aborts(ops: &[ImportOp]) -> Vec<(String, Option<String>)> {
    ops.iter()
        .filter_map(|op| match op {
            ImportOp::Abort {
                import_id,
                pi_session_file,
            } => Some((import_id.clone(), pi_session_file.clone())),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn a_root_becomes_a_stopped_session_with_its_file_worktree_and_times() {
    let h = H::new().await;
    h.runner.set_branches(&["main", "feature/example"]);
    let tar = one_root().tar();
    let (st, v) = h.import(tar).await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    assert_eq!(v["source"]["app"], "example-app");
    assert_eq!(v["source"]["version"], "1.2.3");
    assert_eq!(v["warnings"], json!([]));
    let sessions = v["sessions"].as_array().unwrap();
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0]["key"], "root");
    let id = sessions[0]["session_id"].as_str().unwrap();

    let row = h.db.get_session(id).await.unwrap().unwrap();
    assert_eq!(row.title.as_deref(), Some("Fix the build"));
    assert_eq!(row.status.to_string(), "stopped");
    assert_eq!(row.project_id.as_deref(), Some(h.project.as_str()));
    assert_eq!(row.created_at, "2026-11-01T10:00:00.000Z");
    assert_eq!(row.last_activity_at, "2026-11-01T11:30:00.000Z");
    assert!(row.archived_at.is_none());
    assert!(row.model.is_none(), "model_hint selects no model");
    assert_eq!(row.created_by, h.editor);
    assert_eq!(
        row.imported_from.as_deref(),
        Some(r#"["example-app","src-root"]"#)
    );
    let source: Value = serde_json::from_str(row.imported_source.as_deref().unwrap()).unwrap();
    assert_eq!(source["exported_at"], builder::EXPORTED_AT);
    assert!(
        row.pi_session_file
            .as_deref()
            .unwrap()
            .starts_with("/ws/sessions/")
    );
    assert!(row.pi_session_id.as_deref().unwrap().starts_with("pi-"));

    // The worktree starts at the branch of the thread, because the project has it.
    let adds = h.worktree_adds();
    assert_eq!(adds.len(), 1);
    let GitOp::WorktreeAdd {
        worktree_path,
        base_branch,
        ..
    } = &adds[0]
    else {
        unreachable!()
    };
    assert_eq!(base_branch, "feature/example");
    assert_eq!(&row.cwd, worktree_path);
    assert!(row.worktree_id.is_some());

    // The runner got the whole file, then the commit with the cwd of the session.
    let ops = h.import_ops();
    let commits = commits(&ops);
    assert_eq!(commits.len(), 1);
    assert_eq!(commits[0].1, row.cwd);
    assert_eq!(
        staged(&ops, &commits[0].0, &ImportFile::Session),
        root_session().bytes()
    );
    assert!(aborts(&ops).is_empty());
    // The session is in the list.
    assert_eq!(h.session_count().await, 1);
}

#[tokio::test]
async fn a_missing_branch_falls_back_to_the_default_branch_with_a_warning() {
    let h = H::new().await;
    h.runner.set_branches(&["main"]);
    let (st, v) = h.import(one_root().tar()).await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    let GitOp::WorktreeAdd { base_branch, .. } = &h.worktree_adds()[0] else {
        unreachable!()
    };
    assert_eq!(base_branch, "main");
    let warnings = v["warnings"].as_array().unwrap();
    assert_eq!(warnings.len(), 1, "{v}");
    assert!(warnings[0].as_str().unwrap().contains("feature/example"));
    // A remote-tracking branch counts as a branch of the project.
    let h = H::new().await;
    h.runner.set_branches(&["main", "origin/feature/example"]);
    let (st, v) = h.import(one_root().tar()).await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    let GitOp::WorktreeAdd { base_branch, .. } = &h.worktree_adds()[0] else {
        unreachable!()
    };
    assert_eq!(base_branch, "origin/feature/example");
    assert_eq!(v["warnings"], json!([]));
}

#[tokio::test]
async fn a_failed_branch_lookup_is_an_error_not_a_missing_branch() {
    let h = H::new().await;
    h.runner
        .fail_next_git(RunnerError::Unavailable("git is down".into()));
    let (st, v) = h.import(one_root().tar()).await;
    assert_eq!(st, StatusCode::SERVICE_UNAVAILABLE, "{v}");
    assert!(h.worktree_adds().is_empty());
    assert!(h.import_ops().is_empty());
    assert_eq!(h.session_count().await, 0);
}

#[tokio::test]
async fn the_same_thread_twice_gets_409_and_changes_nothing() {
    let h = H::new().await;
    let tar = one_root().tar();
    let (st, first) = h.import(tar.clone()).await;
    assert_eq!(st, StatusCode::CREATED, "{first}");
    let calls = h.calls().len();
    let (st, v) = h.import(tar).await;
    assert_eq!(st, StatusCode::CONFLICT, "{v}");
    assert_eq!(v["code"], "already_imported");
    assert!(
        v["message"]
            .as_str()
            .unwrap()
            .contains(first["sessions"][0]["session_id"].as_str().unwrap())
    );
    assert_eq!(h.calls().len(), calls, "the runner was not called");
    assert_eq!(h.session_count().await, 1);
}

#[tokio::test]
async fn two_imports_at_the_same_time_make_one_session() {
    let h = H::new().await;
    let tar = one_root().tar();
    let (a, b) = tokio::join!(h.import(tar.clone()), h.import(tar));
    let mut statuses = [a.0, b.0];
    statuses.sort();
    assert_eq!(statuses, [StatusCode::CREATED, StatusCode::CONFLICT]);
    assert_eq!(h.session_count().await, 1);
    assert_eq!(h.worktree_adds().len(), 1);
}

#[tokio::test]
async fn the_identity_is_the_app_and_the_source_id() {
    let h = H::new().await;
    let (st, v) = h.import(one_root().tar()).await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    // Another source app with the same source id is another thread.
    let other_app = one_root().edit(|m| m["source"]["app"] = json!("other-app"));
    let (st, v) = h.import(other_app.tar()).await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    // The same app with another source id is another thread.
    let other_id = one_root().edit(|m| m["threads"][0]["source_id"] = json!("src-other"));
    let (st, v) = h.import(other_id.tar()).await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    assert_eq!(h.session_count().await, 3);
}

#[tokio::test]
async fn a_thread_without_source_id_imports_each_time_with_a_warning() {
    let h = H::new().await;
    let bundle = || one_root().edit(|m| m["threads"][0]["source_id"] = Value::Null);
    let (st, v) = h.import(bundle().tar()).await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    assert!(v["warnings"][0].as_str().unwrap().contains("source_id"));
    let (st, v) = h.import(bundle().tar()).await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    assert_eq!(h.session_count().await, 2);
}

#[tokio::test]
async fn rights_follow_the_workspace_roles() {
    let h = H::new().await;
    let tar = one_root().tar();
    let viewer = h.viewer.clone();
    let stranger = h.stranger.clone();
    let owner = h.owner.clone();
    let (st, _) = h.import_as(Some(&viewer), tar.clone()).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = h.import_as(Some(&stranger), tar.clone()).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = h.import_as(None, tar.clone()).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    assert!(h.import_ops().is_empty());
    assert_eq!(h.session_count().await, 0);
    let (st, v) = h.import_as(Some(&owner), tar).await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    // An archived workspace takes no import.
    let h = H::new().await;
    let (st, v) = h
        .request(
            Some(&h.owner),
            Method::PATCH,
            &format!("/workspaces/{}", h.ws),
            "application/json",
            Body::from(json!({"archived": true}).to_string()),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let (st, _) = h.import(one_root().tar()).await;
    assert_eq!(st, StatusCode::CONFLICT);
}

#[tokio::test]
async fn a_root_whose_project_is_not_in_the_workspace_refuses_the_whole_request() {
    let h = H::new().await;
    // The second thread has a project that the workspace does not have.
    let bundle = two_roots().edit(|m| {
        m["projects"].as_array_mut().unwrap().push(
            json!({"key": "lost", "name": "lost", "git_remote": "https://git.example.org/team/lost",
                          "default_branch": null, "source_id": null}),
        );
        m["counts"]["projects"] = json!(2);
        m["threads"][1]["project_key"] = json!("lost");
    });
    let (st, v) = h.import(bundle.tar()).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{v}");
    assert_eq!(v["code"], "project_not_found");
    assert!(v["message"].as_str().unwrap().contains("other"));
    // Nothing was made, also for the first thread.
    assert!(h.import_ops().is_empty());
    assert!(h.worktree_adds().is_empty());
    assert_eq!(h.session_count().await, 0);
}

#[tokio::test]
async fn a_project_without_a_remote_is_refused_and_no_project_is_made() {
    let h = H::new().await;
    let bundle = one_root().edit(|m| m["projects"][0]["git_remote"] = Value::Null);
    let (st, v) = h.import(bundle.tar()).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{v}");
    assert_eq!(v["code"], "project_not_found");
    let (_, projects) = h
        .get(&h.owner, &format!("/workspaces/{}/projects", h.ws))
        .await;
    assert_eq!(projects["items"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn another_spelling_of_the_remote_matches() {
    let h = H::new().await;
    let bundle = one_root()
        .edit(|m| m["projects"][0]["git_remote"] = json!("git@GIT.example.org:team/example"));
    let (st, v) = h.import(bundle.tar()).await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
}

#[tokio::test]
async fn two_projects_with_the_same_remote_are_ambiguous() {
    let h = H::new().await;
    h.add_project("copy", Some("ssh://git@git.example.org/team/example"))
        .await;
    let (st, v) = h.import(one_root().tar()).await;
    assert_eq!(st, StatusCode::CONFLICT, "{v}");
    assert_eq!(v["code"], "ambiguous_project");
    assert_eq!(h.session_count().await, 0);
}

/// The parent file that each commit got, by import id.
fn parent_files(ops: &[ImportOp]) -> Vec<Option<String>> {
    ops.iter()
        .filter_map(|op| match op {
            ImportOp::Commit {
                parent_session_file,
                ..
            } => Some(parent_session_file.clone()),
            _ => None,
        })
        .collect()
}

/// The rows of the answer by thread key.
async fn rows_by_key(
    h: &H,
    v: &Value,
) -> std::collections::HashMap<String, perry_server::db::Session> {
    let mut map = std::collections::HashMap::new();
    for item in v["sessions"].as_array().unwrap() {
        let row =
            h.db.get_session(item["session_id"].as_str().unwrap())
                .await
                .unwrap()
                .unwrap();
        map.insert(item["key"].as_str().unwrap().to_owned(), row);
    }
    map
}

async fn all_rows(h: &H) -> usize {
    h.db.list_sessions(perry_server::db::SessionFilter {
        workspace_id: Some(h.ws.clone()),
        ..Default::default()
    })
    .await
    .unwrap()
    .len()
}

#[tokio::test]
async fn a_delegate_and_a_side_chat_link_to_the_root_and_share_its_directory() {
    let h = H::new().await;
    let (st, v) = h.import(fixture("valid-tree")).await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    let keys: Vec<&str> = v["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["key"].as_str().unwrap())
        .collect();
    assert_eq!(keys, ["root", "delegate", "side"]);
    let rows = rows_by_key(&h, &v).await;
    let (root, delegate, side) = (&rows["root"], &rows["delegate"], &rows["side"]);

    assert!(root.parent_session_id.is_none());
    assert!(root.worktree_id.is_some());
    assert_eq!(root.child_count, 2);

    assert_eq!(delegate.trigger.to_string(), "delegate");
    assert_eq!(
        delegate.parent_session_id.as_deref(),
        Some(root.id.as_str())
    );
    assert_eq!(
        delegate.delegate_key.as_deref(),
        Some(format!("{}/deleg-1", root.id).as_str())
    );
    assert_eq!(delegate.title.as_deref(), Some("Docs check"));
    assert_eq!(delegate.cwd, root.cwd);
    assert!(delegate.worktree_id.is_none());
    assert_eq!(delegate.status.to_string(), "stopped");
    assert_eq!(
        delegate.imported_from.as_deref(),
        Some(r#"["example-app","src-delegate"]"#)
    );
    assert_eq!(delegate.created_at, "2026-11-01T10:00:00.000Z");

    assert_eq!(side.trigger.to_string(), "side_chat");
    assert_eq!(side.parent_session_id.as_deref(), Some(root.id.as_str()));
    let entry = side.fork_entry_id.as_deref().unwrap();
    assert_eq!(entry.len(), 8);
    assert!(delegate.fork_entry_id.is_none());
    assert_eq!(side.cwd, root.cwd);
    assert!(side.worktree_id.is_none());
    assert!(side.pi_session_file.is_some());
    assert_eq!(side.status.to_string(), "stopped");

    // One worktree only: the one of the root.
    assert_eq!(h.worktree_adds().len(), 1);
    // The files of all three threads are sent, and the commits come in the order of the
    // manifest. The side chat gets the installed file of the root as its parent. The root and
    // the delegate get none.
    let ops = h.import_ops();
    assert_eq!(commits(&ops).len(), 3);
    assert_eq!(
        parent_files(&ops),
        vec![None, None, root.pi_session_file.clone()]
    );
    assert!(aborts(&ops).is_empty());
    // No warning about skipped threads.
    assert!(!v["warnings"].to_string().contains("not imported"));
}

#[tokio::test]
async fn a_fork_is_a_top_level_session_with_its_own_worktree() {
    let h = H::new().await;
    let (st, v) = h.import(fixture("valid-fork")).await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    let rows = rows_by_key(&h, &v).await;
    let (root, fork) = (&rows["root"], &rows["forked"]);
    assert_eq!(fork.forked_from.as_deref(), Some(root.id.as_str()));
    assert!(fork.parent_session_id.is_none());
    assert!(fork.delegate_key.is_none());
    assert_eq!(fork.trigger.to_string(), "manual");
    assert_eq!(root.child_count, 0);
    assert!(fork.worktree_id.is_some());
    assert_ne!(fork.worktree_id, root.worktree_id);
    assert_ne!(fork.cwd, root.cwd);
    assert_eq!(h.worktree_adds().len(), 2);
    let ops = h.import_ops();
    assert_eq!(parent_files(&ops), vec![None, root.pi_session_file.clone()]);
    // The commit of the fork has the cwd of its own worktree.
    assert_eq!(commits(&ops)[1].1, fork.cwd);
}

/// A root, a fork of it and a side chat of the fork. A fork can be a parent.
fn fork_with_side_chat() -> Bundle {
    let mut root = Session::new("sess-root", 0x1000);
    root.session_info("Fix the build");
    root.user("Please run the tests.");
    let last = root.text("The tests pass.");
    let mut fork = root.fork("sess-fork", &last, 0x4000);
    fork.user("Try another way.");
    let fork_last = fork.text("I will try another way.");
    let mut side = fork.fork("sess-side", &fork_last, 0x5000);
    side.user("A question.");
    side.text("An answer.");
    let mut fork_thread = thread("forked", "fork", "Fix the build (fork)");
    fork_thread["parent_key"] = json!("root");
    fork_thread["fork_entry_id"] = json!(last);
    let mut side_thread = thread("side", "side_chat", "Side chat");
    side_thread["parent_key"] = json!("forked");
    side_thread["fork_entry_id"] = json!(fork_last);
    Bundle::new(vec![
        thread("root", "root", "Fix the build"),
        fork_thread,
        side_thread,
    ])
    .session("root", &root)
    .session("forked", &fork)
    .session("side", &side)
}

#[tokio::test]
async fn a_side_chat_of_a_fork_links_to_the_fork() {
    let h = H::new().await;
    let (st, v) = h.import(fork_with_side_chat().tar()).await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    let rows = rows_by_key(&h, &v).await;
    let (root, fork, side) = (&rows["root"], &rows["forked"], &rows["side"]);
    assert_eq!(side.parent_session_id.as_deref(), Some(fork.id.as_str()));
    assert_eq!(side.cwd, fork.cwd);
    assert_eq!(fork.child_count, 1);
    assert_eq!(root.child_count, 0);
    assert_eq!(
        parent_files(&h.import_ops()),
        vec![
            None,
            root.pi_session_file.clone(),
            fork.pi_session_file.clone()
        ]
    );
}

#[tokio::test]
async fn the_children_of_an_archived_parent_are_archived_with_a_warning() {
    let h = H::new().await;
    let bundle = builder_tree().edit(|m| m["threads"][0]["archived"] = json!(true));
    let (st, v) = h.import(bundle.tar()).await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    let rows = rows_by_key(&h, &v).await;
    let (root, delegate, side) = (&rows["root"], &rows["delegate"], &rows["side"]);
    for row in [root, delegate, side] {
        assert!(row.archived_at.is_some());
        assert_eq!(row.status.to_string(), "stopped");
        assert!(row.worktree_id.is_none());
    }
    assert_eq!(root.child_count, 0);
    assert_eq!(delegate.cwd, root.cwd);
    assert!(h.worktree_adds().is_empty());
    let warnings = v["warnings"].as_array().unwrap();
    let forced: Vec<_> = warnings
        .iter()
        .filter(|w| w.as_str().unwrap().contains("parent `root` is archived"))
        .collect();
    assert_eq!(forced.len(), 2, "{v}");
}

#[tokio::test]
async fn an_archived_child_of_an_active_parent_stays_archived_and_is_not_counted() {
    let h = H::new().await;
    let bundle = builder_tree().edit(|m| m["threads"][1]["archived"] = json!(true));
    let (st, v) = h.import(bundle.tar()).await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    let rows = rows_by_key(&h, &v).await;
    assert!(rows["delegate"].archived_at.is_some());
    assert!(rows["side"].archived_at.is_none());
    assert!(rows["root"].archived_at.is_none());
    assert_eq!(rows["root"].child_count, 1);
    // No warning: the writer said that the delegate is archived.
    assert!(!v["warnings"].to_string().contains("is archived"));
}

#[tokio::test]
async fn an_archived_fork_of_an_active_root_does_not_archive_the_root() {
    let h = H::new().await;
    let bundle = fork_bundle_with(|m| m["threads"][1]["archived"] = json!(true));
    let (st, v) = h.import(bundle.tar()).await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    let rows = rows_by_key(&h, &v).await;
    assert!(rows["forked"].archived_at.is_some());
    assert!(rows["forked"].worktree_id.is_none());
    assert!(rows["root"].archived_at.is_none());
    assert_eq!(h.worktree_adds().len(), 1);
}

#[tokio::test]
async fn a_fork_of_an_archived_root_gets_its_own_state() {
    let h = H::new().await;
    let bundle = fork_bundle_with(|m| m["threads"][0]["archived"] = json!(true));
    let (st, v) = h.import(bundle.tar()).await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    let rows = rows_by_key(&h, &v).await;
    assert!(rows["root"].archived_at.is_some());
    assert!(rows["forked"].archived_at.is_none());
    assert!(rows["forked"].worktree_id.is_some());
    assert_eq!(
        rows["forked"].forked_from.as_deref(),
        Some(rows["root"].id.as_str())
    );
}

/// A root whose delegate calls are at the end of its file, with call ids that a converter
/// made (`t3-link-`). The second delegate has the first one as its old parent, so it is
/// flattened: a plain delegate of the root with no copied history.
fn flattened_delegates() -> Bundle {
    let mut root = Session::new("sess-root", 0x1000);
    root.session_info("Fix the build");
    root.user("Please run the tests.");
    root.text("The tests pass.");
    for (call, text) in [
        ("t3-link-a", "First helper."),
        ("t3-link-b", "Second helper."),
    ] {
        root.call(call, "delegate", json!({ "task": text }));
        root.result(call, "delegate", text);
    }
    let mut first = Session::new("sess-first", 0x2000);
    first.session_info("First helper");
    first.user("Do it");
    first.text("Done");
    let mut second = Session::new("sess-second", 0x3000);
    second.session_info("Second helper (of First helper)");
    second.user("Do more");
    second.text("Done");
    let mut a = thread("first", "delegate", "First helper");
    a["parent_key"] = json!("root");
    a["parent_tool_call_id"] = json!("t3-link-a");
    let mut b = thread("second", "delegate", "Second helper (of First helper)");
    b["parent_key"] = json!("root");
    b["parent_tool_call_id"] = json!("t3-link-b");
    Bundle::new(vec![thread("root", "root", "Fix the build"), a, b])
        .session("root", &root)
        .session("first", &first)
        .session("second", &second)
}

#[tokio::test]
async fn flattened_delegates_with_calls_at_the_end_of_the_parent_file_import() {
    let h = H::new().await;
    let (st, v) = h.import(flattened_delegates().tar()).await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    let rows = rows_by_key(&h, &v).await;
    let root = &rows["root"];
    assert_eq!(root.child_count, 2);
    for (key, call) in [("first", "t3-link-a"), ("second", "t3-link-b")] {
        let row = &rows[key];
        assert_eq!(row.parent_session_id.as_deref(), Some(root.id.as_str()));
        assert_eq!(
            row.delegate_key.as_deref(),
            Some(format!("{}/{call}", root.id).as_str())
        );
        assert_eq!(row.cwd, root.cwd);
    }
    assert_eq!(
        rows["second"].title.as_deref(),
        Some("Second helper (of First helper)")
    );
    assert_eq!(h.worktree_adds().len(), 1);
}

/// A root, a fork of the root and a fork of that fork.
fn fork_of_fork() -> Bundle {
    let mut root = Session::new("sess-root", 0x1000);
    root.session_info("Fix the build");
    root.user("Please run the tests.");
    let last = root.text("The tests pass.");
    let mut one = root.fork("sess-one", &last, 0x4000);
    one.user("Try another way.");
    let one_last = one.text("Another way.");
    let mut two = one.fork("sess-two", &one_last, 0x5000);
    two.user("And a third way.");
    two.text("A third way.");
    let mut t1 = thread("one", "fork", "Fork one");
    t1["parent_key"] = json!("root");
    t1["fork_entry_id"] = json!(last);
    let mut t2 = thread("two", "fork", "Fork two");
    t2["parent_key"] = json!("one");
    t2["fork_entry_id"] = json!(one_last);
    Bundle::new(vec![thread("root", "root", "Fix the build"), t1, t2])
        .session("root", &root)
        .session("one", &one)
        .session("two", &two)
}

#[tokio::test]
async fn a_fork_of_a_fork_links_to_the_fork_and_has_its_own_worktree() {
    let h = H::new().await;
    let (st, v) = h.import(fork_of_fork().tar()).await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    let rows = rows_by_key(&h, &v).await;
    let (root, one, two) = (&rows["root"], &rows["one"], &rows["two"]);
    assert_eq!(one.forked_from.as_deref(), Some(root.id.as_str()));
    assert_eq!(two.forked_from.as_deref(), Some(one.id.as_str()));
    for fork in [one, two] {
        assert!(fork.parent_session_id.is_none());
        assert!(fork.worktree_id.is_some());
    }
    assert_eq!(h.worktree_adds().len(), 3);
    assert_eq!(
        parent_files(&h.import_ops()),
        vec![
            None,
            root.pi_session_file.clone(),
            one.pi_session_file.clone()
        ]
    );
}

/// A root with an attachment and a fork. `parent_text` and `fork_text` are the text of the
/// line that comes before the fork point, in the parent file and in the fork file.
fn attachment_in_copied_part(parent_text: &str, fork_text: &str) -> Bundle {
    let mut root = Session::new("sess-root", 0x1000);
    root.session_info("Fix the build");
    let mut fork_base = root.clone();
    root.user(parent_text);
    let last = root.text("Seen.");
    // The fork file has the same lines as the parent file up to `last`, except when the test
    // gives other text for the fork.
    fork_base.user(fork_text);
    fork_base.text("Seen.");
    let mut fork = fork_base.fork("sess-fork", &last, 0x4000);
    fork.user("More.");
    fork.text("Ok.");
    let mut t = thread("forked", "fork", "Fork");
    t["parent_key"] = json!("root");
    t["fork_entry_id"] = json!(last);
    Bundle::new(vec![thread("root", "root", "Fix the build"), t])
        .session("root", &root)
        .session("forked", &fork)
        .attachment("root", "notes.txt", b"notes\n")
}

#[tokio::test]
async fn an_attachment_reference_in_the_copied_part_of_a_fork_follows_the_spec() {
    let h = H::new().await;
    let reference = "See <perry-import://attachments/root/notes.txt> please.";
    let note = "See the attachment notes.txt (not in this copy) please.";
    // The fork copies the line with the reference. The reference names the thread `root`. It
    // is valid in the parent line, so it is valid in the copy (spec 4.8).
    let (st, v) = h
        .import(attachment_in_copied_part(reference, reference).tar())
        .await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    assert_eq!(all_rows(&h).await, 2);
    // The attachment is staged one time, for the root. The commit of the fork names the
    // import of the root, so the runner uses the same installed file.
    let ops = h.import_ops();
    let root_commit = ops
        .iter()
        .find_map(|op| match op {
            ImportOp::Commit { import_id, .. } => Some(import_id.clone()),
            _ => None,
        })
        .expect("the root has a plain commit");
    let attachment_puts = |id: &str| {
        ops.iter()
            .filter(|op| {
                matches!(op, ImportOp::Put { import_id, file: ImportFile::Attachment { .. }, .. }
                    if import_id == id)
            })
            .count()
    };
    assert_eq!(attachment_puts(&root_commit), 1);
    let linked: Vec<_> = ops
        .iter()
        .filter_map(|op| match op {
            ImportOp::CommitLinked {
                import_id,
                linked,
                parent_session_file,
                ..
            } => Some((
                import_id.clone(),
                linked.clone(),
                parent_session_file.clone(),
            )),
            _ => None,
        })
        .collect();
    assert_eq!(linked.len(), 1, "{ops:?}");
    assert_eq!(
        attachment_puts(&linked[0].0),
        0,
        "the file is not sent again"
    );
    assert_eq!(
        linked[0].1,
        std::collections::BTreeMap::from([("root".to_owned(), root_commit)])
    );
    assert!(linked[0].2.is_some());

    // The fork has a text note and the parent has the reference: the lines differ (spec 4.5).
    let (st, v) = h
        .import(attachment_in_copied_part(reference, note).tar())
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{v}");
    assert!(
        v["message"].as_str().unwrap().contains("invalid_fork"),
        "{v}"
    );
    // The reference names the fork itself, in a line that the fork copies: refused.
    let own = "See <perry-import://attachments/forked/notes.txt> please.";
    let bundle = attachment_in_copied_part(own, own).attachment("forked", "notes.txt", b"x");
    let (st, v) = h.import(bundle.tar()).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{v}");
    assert!(
        v["message"]
            .as_str()
            .unwrap()
            .contains("invalid_attachment_ref"),
        "{v}"
    );
    assert_eq!(all_rows(&h).await, 2);
    // Both files have the text note: the bundle is valid. The attachment stays with the root.
    let h = H::new().await;
    let (st, v) = h.import(attachment_in_copied_part(note, note).tar()).await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    assert_eq!(all_rows(&h).await, 2);
    assert!(
        h.import_ops()
            .iter()
            .all(|op| !matches!(op, ImportOp::CommitLinked { .. }))
    );
}

#[tokio::test]
async fn a_failed_linked_commit_removes_the_fork_and_the_parent() {
    let h = H::new().await;
    h.runner.fail_import_after(
        "commit",
        1,
        RunnerError::Rejected {
            code: "not_found".into(),
            message: "an attachment that the session file names does not exist".into(),
        },
    );
    let reference = "See <perry-import://attachments/root/notes.txt> please.";
    let (st, v) = h
        .import(attachment_in_copied_part(reference, reference).tar())
        .await;
    assert!(!st.is_success(), "{v}");
    assert_eq!(all_rows(&h).await, 0);
    // The fork aborts first, then the root with its installed file.
    let aborted = aborts(&h.import_ops());
    assert_eq!(aborted.len(), 2);
    assert!(aborted[0].1.is_none());
    assert!(aborted[1].1.is_some());
}

#[tokio::test]
async fn forks_that_copy_a_large_parent_stream_in_chunks_with_exact_offsets() {
    let h = H::new().await;
    // A parent of about 6 MiB (6 lines of 1 MiB) and two forks that copy all of it.
    let mut root = Session::new("sess-root", 0x1000);
    root.session_info("Big");
    let chunk = "x".repeat(1024 * 1024);
    root.user("start");
    let mut last = String::new();
    for _ in 0..6 {
        last = root.text(&chunk);
    }
    let mut threads = vec![thread("root", "root", "Big")];
    let mut bundle_files = Vec::new();
    for (i, key) in ["fork-a", "fork-b"].iter().enumerate() {
        let mut fork = root.fork(&format!("sess-{key}"), &last, 0x4000 + 0x100 * i as u32);
        fork.user("More.");
        fork.text("Ok.");
        let mut t = thread(key, "fork", key);
        t["parent_key"] = json!("root");
        t["fork_entry_id"] = json!(last);
        threads.push(t);
        bundle_files.push((key.to_string(), fork));
    }
    let mut bundle = Bundle::new(threads).session("root", &root);
    for (key, fork) in &bundle_files {
        bundle = bundle.session(key, fork);
    }
    let (st, v) = h.import(bundle.tar()).await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    let ops = h.import_ops();
    let ids: Vec<String> = commits(&ops).into_iter().map(|(id, _)| id).collect();
    assert_eq!(ids.len(), 3);
    assert_eq!(staged(&ops, &ids[0], &ImportFile::Session), root.bytes());
    for (id, (_, fork)) in ids[1..].iter().zip(&bundle_files) {
        assert_eq!(staged(&ops, id, &ImportFile::Session), fork.bytes());
    }
}

#[tokio::test]
async fn a_repeat_of_a_child_identity_gets_409_and_changes_nothing() {
    let h = H::new().await;
    let (st, v) = h.import(fixture("valid-tree")).await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    let rows_before = all_rows(&h).await;
    let ops_before = h.import_ops().len();
    // The roots have a new identity. The delegate keeps its identity.
    let bundle = builder_tree().edit(|m| m["threads"][0]["source_id"] = json!("src-root-2"));
    let (st, v) = h.import(bundle.tar()).await;
    assert_eq!(st, StatusCode::CONFLICT, "{v}");
    assert_eq!(v["code"], "already_imported");
    assert!(v["message"].as_str().unwrap().contains("delegate"), "{v}");
    assert_eq!(all_rows(&h).await, rows_before);
    assert_eq!(h.import_ops().len(), ops_before, "nothing is sent");
    // The same identity twice in one bundle is refused too.
    let bundle = builder_tree().edit(|m| {
        m["threads"][0]["source_id"] = json!("src-root-2");
        m["threads"][1]["source_id"] = json!("src-new");
        m["threads"][2]["source_id"] = json!("src-new");
    });
    let (st, v) = h.import(bundle.tar()).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{v}");
}

#[tokio::test]
async fn a_failed_commit_of_a_child_removes_the_whole_tree() {
    let h = H::new().await;
    h.runner.fail_import_after(
        "commit",
        2,
        RunnerError::Rejected {
            code: "io_error".into(),
            message: "disk full".into(),
        },
    );
    let (st, v) = h.import(fixture("valid-tree")).await;
    assert_eq!(st, StatusCode::BAD_GATEWAY, "{v}");
    assert_eq!(all_rows(&h).await, 0);
    assert_eq!(h.worktree_removes(), 1);
    // All three imports are aborted. The two that have an installed file say its name.
    let aborted = aborts(&h.import_ops());
    assert_eq!(aborted.len(), 3);
    assert_eq!(aborted.iter().filter(|(_, file)| file.is_some()).count(), 2);
    // Nothing blocks a new import.
    let (st, v) = h.import(fixture("valid-tree")).await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    assert_eq!(all_rows(&h).await, 3);
}

#[tokio::test]
async fn a_refused_parent_file_of_a_side_chat_removes_the_whole_tree() {
    let h = H::new().await;
    h.runner.fail_import_after(
        "commit",
        2,
        RunnerError::Rejected {
            code: "not_found".into(),
            message: "the parent file does not exist".into(),
        },
    );
    let (st, _) = h.import(fixture("valid-tree")).await;
    assert!(!st.is_success());
    assert_eq!(all_rows(&h).await, 0);
    assert_eq!(h.worktree_removes(), 1);
}

#[tokio::test]
async fn an_archived_thread_makes_an_archived_stopped_session_without_a_worktree() {
    let h = H::new().await;
    let bundle = one_root().edit(|m| m["threads"][0]["archived"] = json!(true));
    let (st, v) = h.import(bundle.tar()).await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    let id = v["sessions"][0]["session_id"].as_str().unwrap();
    let row = h.db.get_session(id).await.unwrap().unwrap();
    assert!(row.archived_at.is_some());
    assert_eq!(row.status.to_string(), "stopped");
    assert!(row.worktree_id.is_none());
    assert!(h.worktree_adds().is_empty());
    assert_eq!(row.created_at, "2026-11-01T10:00:00.000Z");
    // The commit has the project directory as cwd, and the file is installed.
    let ops = h.import_ops();
    assert_eq!(commits(&ops).len(), 1);
    assert!(row.pi_session_file.is_some());
}

#[tokio::test]
async fn an_invalid_bundle_gets_400_with_the_code_and_the_runner_is_not_called() {
    let h = H::new().await;
    let before = h.calls().len();
    for (name, code) in [
        ("bad-missing-session", "missing_session"),
        ("bad-path-traversal", "invalid_path"),
        ("bad-symlink", "invalid_entry_type"),
        ("bad-count", "count_mismatch"),
        ("bad-attachment-ref", "invalid_attachment_ref"),
    ] {
        let (st, v) = h.import(fixture(name)).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{name}: {v}");
        assert_eq!(v["code"], "invalid_bundle", "{name}");
        assert!(v["message"].as_str().unwrap().contains(code), "{name}: {v}");
    }
    let (st, v) = h.import(b"this is not a tar file".to_vec()).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{v}");
    let (st, _) = h.import(Vec::new()).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(h.calls().len(), before, "the runner was not called");
    assert_eq!(h.session_count().await, 0);
}

#[tokio::test]
async fn a_bundle_over_the_size_setting_gets_413() {
    let tar = one_root().tar();
    let tar_len = tar.len();
    let h = H::with_config(ApiConfig {
        max_import_bytes: tar_len as u64,
        ..ApiConfig::default()
    })
    .await;
    let (st, v) = h.import(tar.clone()).await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    let mut longer = tar;
    longer.extend([0u8; 512]);
    let (st, v) = h.import_as(Some(&h.editor.clone()), longer).await;
    assert_eq!(st, StatusCode::PAYLOAD_TOO_LARGE, "{v}");
    assert_eq!(v["code"], "too_large");
    // The message names the limit and the setting.
    let message = v["message"].as_str().unwrap_or_default();
    assert!(message.contains(&tar_len.to_string()), "{message}");
    assert!(message.contains("api.max_import_bytes"), "{message}");
    assert!(message.contains("PERRY_API_MAX_IMPORT_BYTES"), "{message}");
    assert_eq!(h.session_count().await, 1);
}

/// The limits of the session file that the route sends (WI-135).
fn session_limits(ops: &[ImportOp]) -> Vec<Option<u64>> {
    ops.iter()
        .filter_map(|op| match op {
            ImportOp::Put {
                file: ImportFile::Session,
                max_session_bytes,
                ..
            } => Some(*max_session_bytes),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn the_default_limit_sends_no_session_limit_to_the_runner() {
    let h = H::new().await;
    let (st, v) = h.import(one_root().tar()).await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    let limits = session_limits(&h.import_ops());
    assert!(!limits.is_empty());
    assert!(limits.iter().all(Option::is_none), "{limits:?}");
}

#[tokio::test]
async fn a_bundle_over_the_default_limit_passes_with_a_larger_setting() {
    let mut s = Session::new("sess-huge", 0x3000);
    s.session_info("Huge");
    // 257 lines of 1 MiB: the session file is larger than 256 MiB.
    for _ in 0..257 {
        s.user(&"x".repeat(1024 * 1024));
    }
    let tar = Bundle::new(vec![thread("root", "root", "Huge")])
        .session("root", &s)
        .tar();
    let default_limit = 256 * 1024 * 1024;
    assert!(tar.len() as u64 > default_limit);
    // The default setting refuses it.
    let h = H::new().await;
    let (st, v) = h.import(tar.clone()).await;
    assert_eq!(st, StatusCode::PAYLOAD_TOO_LARGE, "{v}");
    assert_eq!(h.session_count().await, 0);
    drop(h);
    // A larger setting accepts it, and the runner gets the limit with each chunk.
    let limit = 300 * 1024 * 1024;
    let h = H::with_config(ApiConfig {
        max_import_bytes: limit,
        ..ApiConfig::default()
    })
    .await;
    let (st, v) = h.import(tar).await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    let ops = h.import_ops();
    let limits = session_limits(&ops);
    assert!(limits.len() > 1);
    assert!(limits.iter().all(|l| *l == Some(limit)), "{limits:?}");
    let (import_id, _) = commits(&ops).remove(0);
    assert_eq!(
        staged(&ops, &import_id, &ImportFile::Session).len(),
        s.bytes().len()
    );
}

#[tokio::test]
async fn large_files_and_attachments_go_in_chunks_with_exact_offsets() {
    let h = H::new().await;
    let mut s = Session::new("sess-big", 0x3000);
    s.session_info("Big");
    // About 9 MiB in lines of 1 MiB: more than two chunks of 4 MiB.
    for _ in 0..9 {
        s.user(&"x".repeat(1024 * 1024));
    }
    s.user("Read <perry-import://attachments/root/notes.txt> now.");
    let attachment = vec![7u8; 5 * 1024 * 1024];
    let bundle = Bundle::new(vec![thread("root", "root", "Big")])
        .session("root", &s)
        .attachment("root", "notes.txt", &attachment)
        .attachment("root", "empty.txt", b"");
    let (st, v) = h.import(bundle.tar()).await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    let ops = h.import_ops();
    let (import_id, _) = commits(&ops).remove(0);
    let file = staged(&ops, &import_id, &ImportFile::Session);
    assert_eq!(file, s.bytes());
    let puts = ops
        .iter()
        .filter(|op| {
            matches!(
                op,
                ImportOp::Put {
                    file: ImportFile::Session,
                    ..
                }
            )
        })
        .count();
    assert!(puts >= 3, "{puts} chunks");
    assert_eq!(
        staged(
            &ops,
            &import_id,
            &ImportFile::Attachment {
                name: "notes.txt".into()
            }
        ),
        attachment
    );
    assert!(
        staged(
            &ops,
            &import_id,
            &ImportFile::Attachment {
                name: "empty.txt".into()
            }
        )
        .is_empty()
    );
    // All puts come before the commit.
    let commit_at = ops
        .iter()
        .position(|op| matches!(op, ImportOp::Commit { .. }))
        .unwrap();
    assert!(
        ops[commit_at..]
            .iter()
            .all(|op| !matches!(op, ImportOp::Put { .. }))
    );
}

#[tokio::test]
async fn an_old_runner_gives_501_and_nothing_stays() {
    let h = H::new().await;
    h.runner.fail_next_import(
        "put",
        RunnerError::Rejected {
            code: "unsupported".into(),
            message: "unknown request".into(),
        },
    );
    let (st, v) = h.import(one_root().tar()).await;
    assert_eq!(st, StatusCode::NOT_IMPLEMENTED, "{v}");
    assert_eq!(v["code"], "runner_outdated");
    assert!(h.worktree_adds().is_empty());
    assert_eq!(h.session_count().await, 0);
    // The staged files are removed.
    assert_eq!(aborts(&h.import_ops()).len(), 1);
}

#[tokio::test]
async fn a_failure_of_the_worktree_removes_the_staged_files() {
    let h = H::new().await;
    // No branch in the bundle: the first git call is the worktree.
    let bundle = one_root().edit(|m| m["threads"][0]["branch"] = Value::Null);
    h.runner
        .fail_next_git(RunnerError::Unavailable("no git".into()));
    let (st, v) = h.import(bundle.tar()).await;
    assert_eq!(st, StatusCode::SERVICE_UNAVAILABLE, "{v}");
    let ops = h.import_ops();
    assert!(commits(&ops).is_empty());
    assert_eq!(aborts(&ops).len(), 1);
    // The worktree can exist when its answer is lost, so the rollback removes it too.
    assert_eq!(h.worktree_removes(), 1);
    assert_eq!(h.session_count().await, 0);
}

#[tokio::test]
async fn a_failed_commit_removes_the_worktree_and_the_staged_files() {
    let h = H::new().await;
    h.runner.fail_next_import(
        "commit",
        RunnerError::Rejected {
            code: "io_error".into(),
            message: "disk full".into(),
        },
    );
    let (st, v) = h.import(one_root().tar()).await;
    assert_eq!(st, StatusCode::BAD_GATEWAY, "{v}");
    assert_eq!(h.worktree_adds().len(), 1);
    assert_eq!(h.worktree_removes(), 1);
    assert_eq!(aborts(&h.import_ops()).len(), 1);
    assert_eq!(h.session_count().await, 0);
    // The thread can be imported again.
    let (st, v) = h.import(one_root().tar()).await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
}

#[tokio::test]
async fn an_invalid_session_file_in_the_runner_gets_400() {
    let h = H::new().await;
    h.runner.fail_next_import(
        "commit",
        RunnerError::Rejected {
            code: "invalid_session".into(),
            message: "the header is not valid".into(),
        },
    );
    let (st, v) = h.import(one_root().tar()).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{v}");
    assert_eq!(v["code"], "invalid_bundle");
    assert_eq!(h.worktree_removes(), 1);
}

#[tokio::test]
async fn a_failure_of_the_second_root_removes_both_roots() {
    let h = H::new().await;
    h.runner.fail_import_after(
        "commit",
        1,
        RunnerError::Rejected {
            code: "io_error".into(),
            message: "disk full".into(),
        },
    );
    let (st, v) = h.import(two_roots().tar()).await;
    assert_eq!(st, StatusCode::BAD_GATEWAY, "{v}");
    assert_eq!(h.worktree_adds().len(), 2);
    assert_eq!(h.worktree_removes(), 2);
    // Both imports are aborted, and the first one with its installed file.
    let aborted = aborts(&h.import_ops());
    assert_eq!(aborted.len(), 2);
    assert_eq!(aborted.iter().filter(|(_, file)| file.is_some()).count(), 1);
    assert_eq!(h.session_count().await, 0);
    // Nothing blocks a new import.
    let (st, v) = h.import(two_roots().tar()).await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    assert_eq!(v["sessions"].as_array().unwrap().len(), 2);
    assert_eq!(h.session_count().await, 2);
}

#[tokio::test]
async fn an_import_does_not_touch_the_sessions_of_an_earlier_import() {
    let h = H::new().await;
    let (st, first) = h.import(one_root().tar()).await;
    assert_eq!(st, StatusCode::CREATED, "{first}");
    h.runner.fail_next_import(
        "commit",
        RunnerError::Rejected {
            code: "io_error".into(),
            message: "disk full".into(),
        },
    );
    let other = one_root().edit(|m| m["threads"][0]["source_id"] = json!("src-new"));
    let (st, _) = h.import(other.tar()).await;
    assert_eq!(st, StatusCode::BAD_GATEWAY);
    assert_eq!(h.session_count().await, 1);
    let id = first["sessions"][0]["session_id"].as_str().unwrap();
    assert!(h.db.get_session(id).await.unwrap().is_some());
}

#[tokio::test]
async fn the_imported_session_has_no_pi_process_until_the_first_prompt() {
    let h = H::new().await;
    let (st, v) = h.import(one_root().tar()).await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    assert!(
        h.calls()
            .iter()
            .all(|c| !matches!(c, Call::StartSession { .. })),
        "the import starts no pi process"
    );
    let id = v["sessions"][0]["session_id"].as_str().unwrap();
    let (st, s) = h.get(&h.owner, &format!("/sessions/{id}")).await;
    assert_eq!(st, StatusCode::OK, "{s}");
    assert_eq!(s["status"], "stopped");
    assert_eq!(s["title"], "Fix the build");
    assert_eq!(s["created_at"], "2026-11-01T10:00:00.000Z");
}

#[tokio::test]
async fn a_read_of_the_entries_of_an_imported_session_starts_it_with_the_installed_file() {
    let h = H::new().await;
    let (st, v) = h.import(one_root().tar()).await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    let id = v["sessions"][0]["session_id"].as_str().unwrap().to_owned();
    let installed =
        h.db.get_session(&id)
            .await
            .unwrap()
            .expect("the session exists")
            .pi_session_file
            .expect("the import stores the file");

    let row = h.db.get_session(&id).await.unwrap().unwrap();
    assert!(row.interrupted_at.is_none(), "no interrupted mark");
    assert!(
        h.db.claim_continue(&id, true).await.unwrap().is_none(),
        "an imported session has no continue"
    );

    let (st, e) = h.get(&h.owner, &format!("/sessions/{id}/entries")).await;
    assert_eq!(st, StatusCode::OK, "{e}");
    let starts: Vec<_> = h
        .calls()
        .into_iter()
        .filter_map(|c| match c {
            Call::StartSession { request, .. } => Some(request),
            _ => None,
        })
        .collect();
    assert_eq!(starts.len(), 1, "one start");
    assert_eq!(
        starts[0].pi_session_file.as_deref(),
        Some(installed.as_str())
    );
    let (_, s) = h.get(&h.owner, &format!("/sessions/{id}")).await;
    assert_eq!(s["status"], "idle");
    assert!(s["interrupted_at"].is_null(), "no interrupted mark: {s}");
}

#[tokio::test]
async fn a_prompt_to_an_imported_session_starts_it_with_the_installed_file() {
    let h = H::new().await;
    let (_, v) = h.import(one_root().tar()).await;
    let id = v["sessions"][0]["session_id"].as_str().unwrap().to_owned();
    let installed =
        h.db.get_session(&id)
            .await
            .unwrap()
            .expect("the session exists")
            .pi_session_file
            .unwrap();
    let editor = h.editor.clone();
    let (st, r) = h
        .json(
            &editor,
            &format!("/sessions/{id}/prompt"),
            json!({"text": "go on", "behavior": "follow_up"}),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{r}");
    let calls = h.calls();
    assert!(calls.iter().any(|c| matches!(c,
        Call::StartSession { request, .. }
            if request.pi_session_file.as_deref() == Some(installed.as_str()))));
    assert!(
        calls
            .iter()
            .any(|c| matches!(c, Call::Rpc { command, .. } if command["type"] == "prompt"))
    );
}

#[tokio::test]
async fn the_strict_fake_runner_refuses_a_session_that_it_did_not_start() {
    let runner = FakeRunner::new();
    runner.set_strict_sessions(true);
    let uuid = |n: &str| uuid::Uuid::parse_str(n).unwrap();
    let err = perry_server::api::runner::RunnerClient::rpc(
        &runner,
        perry_protocol::WorkspaceId::from_uuid(uuid("01900000-0000-7000-8000-000000000001"))
            .unwrap(),
        perry_protocol::SessionId::from_uuid(uuid("01900000-0000-7000-8000-000000000002")).unwrap(),
        json!({"type": "get_entries"}),
    )
    .await
    .unwrap_err();
    assert!(matches!(err, RunnerError::Rejected { code, .. } if code == "unknown_session"));
}

// ---- replace mode (WI-153) ----

impl H {
    async fn import_replace(&self, tar: Vec<u8>) -> (StatusCode, Value) {
        let editor = self.editor.clone();
        self.request(
            Some(&editor),
            Method::POST,
            &format!("/workspaces/{}/imports?replace=unchanged", self.ws),
            "application/x-tar",
            Body::from(tar),
        )
        .await
    }

    async fn row(&self, id: &str) -> perry_server::db::Session {
        self.db.get_session(id).await.unwrap().unwrap()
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
}

fn session_id_of(v: &Value, list: &str, key: &str) -> String {
    v[list]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["key"] == key)
        .unwrap_or_else(|| panic!("no `{key}` in `{list}`: {v}"))["session_id"]
        .as_str()
        .unwrap()
        .to_owned()
}

fn ops_named(ops: &[ImportOp], name: &str) -> Vec<ImportOp> {
    ops.iter()
        .filter(|op| match op {
            ImportOp::Put { .. } => name == "put",
            ImportOp::Commit { .. } | ImportOp::CommitLinked { .. } => name == "commit",
            ImportOp::Abort { .. } => name == "abort",
            ImportOp::CheckUnchanged { .. } => name == "check",
            ImportOp::Replace { .. } => name == "replace",
        })
        .cloned()
        .collect()
}

#[tokio::test]
async fn an_unknown_value_of_replace_gives_400_and_changes_nothing() {
    let h = H::new().await;
    let editor = h.editor.clone();
    let calls = h.calls().len();
    let (st, v) = h
        .request(
            Some(&editor),
            Method::POST,
            &format!("/workspaces/{}/imports?replace=all", h.ws),
            "application/x-tar",
            Body::from(one_root().tar()),
        )
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{v}");
    assert_eq!(h.calls().len(), calls);
    assert_eq!(h.session_count().await, 0);
}

#[tokio::test]
async fn without_replace_a_second_import_still_gives_409() {
    let h = H::new().await;
    let (st, _) = h.import(one_root().tar()).await;
    assert_eq!(st, StatusCode::CREATED);
    let (st, v) = h.import(one_root().tar()).await;
    assert_eq!(st, StatusCode::CONFLICT, "{v}");
    assert_eq!(v["code"], "already_imported");
    assert!(v.get("replaced").is_none());
}

#[tokio::test]
async fn an_unchanged_root_with_its_children_gets_the_new_file() {
    let h = H::new().await;
    let (st, first) = h.import(builder_tree().tar()).await;
    assert_eq!(st, StatusCode::CREATED, "{first}");
    let before: Vec<_> = {
        let mut rows = Vec::new();
        for key in ["root", "delegate", "side"] {
            rows.push(h.row(&session_id_of(&first, "sessions", key)).await);
        }
        rows
    };
    let worktrees = h.worktree_adds().len();
    let ops_before = h.import_ops().len();

    let again = builder_tree().edit(|m| m["threads"][0]["title"] = json!("Fix the build, again"));
    let (st, v) = h.import_replace(again.tar()).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["sessions"], json!([]));
    assert_eq!(v["skipped"], json!([]));
    assert_eq!(v["replaced"].as_array().unwrap().len(), 3);
    for (key, old) in ["root", "delegate", "side"].iter().zip(&before) {
        assert_eq!(session_id_of(&v, "replaced", key), old.id);
        let now = h.row(&old.id).await;
        // The file, the links and the identity stay.
        assert_eq!(now.pi_session_file, old.pi_session_file);
        assert_eq!(now.pi_session_id, old.pi_session_id);
        assert_eq!(now.imported_from, old.imported_from);
        assert_eq!(now.parent_session_id, old.parent_session_id);
        assert_eq!(now.delegate_key, old.delegate_key);
        assert_eq!(now.fork_entry_id, old.fork_entry_id);
        assert_eq!(now.worktree_id, old.worktree_id);
        assert_eq!(now.cwd, old.cwd);
        assert!(now.rev > old.rev);
    }
    assert_eq!(
        h.row(&before[0].id).await.title.as_deref(),
        Some("Fix the build, again")
    );
    // The route changed no worktree and made no new session.
    assert_eq!(h.worktree_adds().len(), worktrees);
    assert_eq!(all_rows(&h).await, 3);
    let ops = h.import_ops()[ops_before..].to_vec();
    assert_eq!(ops_named(&ops, "commit").len(), 0);
    let checks = ops_named(&ops, "check");
    let replaces = ops_named(&ops, "replace");
    assert_eq!((checks.len(), replaces.len()), (3, 3));
    // A check comes before the first replace.
    let first_replace = ops
        .iter()
        .position(|op| matches!(op, ImportOp::Replace { .. }))
        .unwrap();
    assert!(
        ops[..first_replace]
            .iter()
            .filter(|op| matches!(op, ImportOp::CheckUnchanged { .. }))
            .count()
            == 3
    );
    // The side chat names the file of its parent.
    let Some(ImportOp::Replace {
        parent_session_file,
        pi_session_file,
        ..
    }) = replaces.iter().find(|op| {
        matches!(op, ImportOp::Replace { pi_session_file, .. }
            if Some(pi_session_file) == before[2].pi_session_file.as_ref())
    })
    else {
        panic!("no replace of the side chat");
    };
    assert_eq!(parent_session_file, &before[0].pi_session_file);
    assert_eq!(Some(pi_session_file), before[2].pi_session_file.as_ref());
    // No replace import was aborted.
    assert!(ops_named(&ops, "abort").is_empty());
}

#[tokio::test]
async fn a_changed_session_skips_its_whole_unit() {
    let h = H::new().await;
    let (_, first) = h.import(builder_tree().tar()).await;
    let ids: Vec<String> = ["root", "delegate", "side"]
        .iter()
        .map(|k| session_id_of(&first, "sessions", k))
        .collect();
    let files: Vec<_> = {
        let mut f = Vec::new();
        for id in &ids {
            f.push(h.row(id).await.pi_session_file);
        }
        f
    };
    // The runner finds a new entry in the file of the delegate (the second check).
    h.runner.fail_import_after(
        "check",
        1,
        RunnerError::Rejected {
            code: "changed".into(),
            message: "changed".into(),
        },
    );
    let ops_before = h.import_ops().len();
    let (st, v) = h.import_replace(builder_tree().tar()).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["replaced"], json!([]));
    let skipped = v["skipped"].as_array().unwrap();
    assert_eq!(skipped.len(), 3, "{v}");
    for key in ["root", "delegate", "side"] {
        let item = skipped.iter().find(|s| s["key"] == key).unwrap();
        assert_eq!(item["reason"], "changed_since_import");
    }
    let ops = h.import_ops()[ops_before..].to_vec();
    assert!(ops_named(&ops, "replace").is_empty());
    assert!(ops_named(&ops, "commit").is_empty());
    // The staged files of the unit are removed, and no attachment of the old files.
    assert_eq!(ops_named(&ops, "abort").len(), 3);
    for (id, file) in ids.iter().zip(&files) {
        assert_eq!(&h.row(id).await.pi_session_file, file);
    }
}

#[tokio::test]
async fn a_session_with_a_live_process_is_skipped_with_its_unit() {
    let h = H::new().await;
    let (_, first) = h.import(builder_tree().tar()).await;
    let delegate = session_id_of(&first, "sessions", "delegate");
    h.set_status(&delegate, perry_server::db::SessionStatus::Running)
        .await;
    let ops_before = h.import_ops().len();
    let (st, v) = h.import_replace(builder_tree().tar()).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let skipped = v["skipped"].as_array().unwrap();
    assert_eq!(skipped.len(), 3);
    let reason = |key: &str| {
        skipped.iter().find(|s| s["key"] == key).unwrap()["reason"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    assert_eq!(reason("delegate"), "session_active");
    // The other sessions of the unit get the reason of the first failure.
    assert_eq!(reason("root"), "session_active");
    // The runner was not asked to check or to replace, and received no file.
    let ops = h.import_ops()[ops_before..].to_vec();
    assert!(ops.is_empty(), "{ops:?}");
}

#[tokio::test]
async fn a_new_thread_in_the_same_bundle_is_imported() {
    let h = H::new().await;
    let (_, first) = h.import(one_root().tar()).await;
    let root_id = session_id_of(&first, "sessions", "root");
    let (st, v) = h.import_replace(two_roots().tar()).await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    assert_eq!(session_id_of(&v, "replaced", "root"), root_id);
    assert_eq!(v["sessions"].as_array().unwrap().len(), 1);
    assert_eq!(v["sessions"][0]["key"], "other");
    assert_eq!(v["skipped"], json!([]));
    assert_eq!(h.session_count().await, 2);
}

#[tokio::test]
async fn a_new_child_of_a_replaced_root_becomes_a_child_of_the_old_session() {
    let h = H::new().await;
    // The first import has the root only.
    let (_, first) = h.import(one_root().tar()).await;
    let root_id = session_id_of(&first, "sessions", "root");
    let (st, v) = h.import_replace(builder_tree().tar()).await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    assert_eq!(session_id_of(&v, "replaced", "root"), root_id);
    assert_eq!(v["sessions"].as_array().unwrap().len(), 2);
    let delegate = h.row(&session_id_of(&v, "sessions", "delegate")).await;
    assert_eq!(
        delegate.parent_session_id.as_deref(),
        Some(root_id.as_str())
    );
    assert_eq!(
        delegate.delegate_key.as_deref(),
        Some(format!("{root_id}/deleg-1").as_str())
    );
}

#[tokio::test]
async fn a_new_child_of_a_skipped_root_is_not_imported() {
    let h = H::new().await;
    let (_, first) = h.import(one_root().tar()).await;
    let root_id = session_id_of(&first, "sessions", "root");
    h.set_status(&root_id, perry_server::db::SessionStatus::Idle)
        .await;
    let (st, v) = h.import_replace(builder_tree().tar()).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["sessions"], json!([]));
    assert_eq!(v["skipped"].as_array().unwrap().len(), 1);
    assert_eq!(v["skipped"][0]["key"], "root");
    let warnings = v["warnings"].to_string();
    assert!(
        warnings.contains("`delegate`") && warnings.contains("`side`"),
        "{warnings}"
    );
    assert_eq!(h.session_count().await, 1);
}

#[tokio::test]
async fn a_fork_that_perry_made_keeps_its_own_file() {
    let h = H::new().await;
    let (_, first) = h.import(one_root().tar()).await;
    let root_id = session_id_of(&first, "sessions", "root");
    let root = h.row(&root_id).await;
    // A fork of the session that was made in Perry: not in the bundle.
    let fork =
        h.db.create_session(perry_server::db::NewSession {
            workspace_id: h.ws.clone(),
            project_id: Some(h.project.clone()),
            title: Some("A fork".into()),
            cwd: root.cwd.clone(),
            worktree_id: None,
            model: None,
            trigger: perry_server::db::SessionTrigger::Manual,
            schedule_run_id: None,
            created_by: h.owner.clone(),
            client_request_id: None,
            private: false,
        })
        .await
        .unwrap();
    h.db.update_session(
        &fork.id,
        perry_server::db::UpdateSession {
            pi_session_file: Some(Some("/ws/sessions/perry-fork.jsonl".into())),
            forked_from: Some(Some(root_id.clone())),
            status: Some(perry_server::db::SessionStatus::Stopped),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let (st, v) = h.import_replace(one_root().tar()).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["replaced"].as_array().unwrap().len(), 1);
    let after = h.row(&fork.id).await;
    assert_eq!(
        after.pi_session_file.as_deref(),
        Some("/ws/sessions/perry-fork.jsonl")
    );
    assert_eq!(after.forked_from.as_deref(), Some(root_id.as_str()));
    assert_eq!(after.title.as_deref(), Some("A fork"));
    // The runner replaced the file of the root only, and never the file of the fork.
    for op in h.import_ops() {
        match op {
            ImportOp::Replace {
                pi_session_file, ..
            }
            | ImportOp::CheckUnchanged {
                pi_session_file, ..
            } => {
                assert_eq!(Some(&pi_session_file), root.pi_session_file.as_ref());
            }
            _ => {}
        }
    }
}

#[tokio::test]
async fn an_old_runner_gives_409_and_changes_nothing() {
    let h = H::new().await;
    let (_, first) = h.import(builder_tree().tar()).await;
    let root_id = session_id_of(&first, "sessions", "root");
    let before = h.row(&root_id).await;
    h.runner.fail_next_import(
        "check",
        RunnerError::Rejected {
            code: "unsupported".into(),
            message: "unknown operation".into(),
        },
    );
    let ops_before = h.import_ops().len();
    let (st, v) = h.import_replace(builder_tree().tar()).await;
    assert_eq!(st, StatusCode::CONFLICT, "{v}");
    assert_eq!(v["code"], "runner_too_old");
    let ops = h.import_ops()[ops_before..].to_vec();
    assert!(ops_named(&ops, "replace").is_empty());
    assert!(ops_named(&ops, "commit").is_empty());
    // The staged files are removed.
    assert_eq!(ops_named(&ops, "abort").len(), 3);
    let after = h.row(&root_id).await;
    assert_eq!(after.rev, before.rev);
    assert_eq!(all_rows(&h).await, 3);
}

#[tokio::test]
async fn a_failure_in_the_middle_keeps_each_session_whole() {
    let h = H::new().await;
    let (_, first) = h.import(builder_tree().tar()).await;
    let files: Vec<_> = {
        let mut f = Vec::new();
        for key in ["root", "delegate", "side"] {
            f.push(
                h.row(&session_id_of(&first, "sessions", key))
                    .await
                    .pi_session_file,
            );
        }
        f
    };
    // The replace of the second session fails.
    h.runner.fail_import_after(
        "replace",
        1,
        RunnerError::Unavailable("the runner stopped".into()),
    );
    let ops_before = h.import_ops().len();
    let (st, v) = h.import_replace(builder_tree().tar()).await;
    assert!(!st.is_success(), "{v}");
    let ops = h.import_ops()[ops_before..].to_vec();
    let replaces = ops_named(&ops, "replace");
    assert_eq!(replaces.len(), 2);
    let ImportOp::Replace {
        import_id: done, ..
    } = &replaces[0]
    else {
        unreachable!()
    };
    // The import of the session that has its new file is never aborted: the new file names
    // its attachments. The other staged imports are.
    let aborted: Vec<String> = ops_named(&ops, "abort")
        .into_iter()
        .map(|op| match op {
            ImportOp::Abort { import_id, .. } => import_id,
            _ => unreachable!(),
        })
        .collect();
    assert!(!aborted.contains(done), "{aborted:?}");
    assert_eq!(aborted.len(), 2);
    // No row was deleted or made, and each row still has its file.
    assert_eq!(all_rows(&h).await, 3);
    for (key, file) in ["root", "delegate", "side"].iter().zip(&files) {
        let id = session_id_of(&first, "sessions", key);
        assert_eq!(&h.row(&id).await.pi_session_file, file);
    }
}

#[tokio::test]
async fn a_thread_with_another_kind_than_its_session_is_skipped() {
    let h = H::new().await;
    // First: the thread `forked` is a root.
    let plain = Bundle::new(vec![
        thread("root", "root", "Fix the build"),
        thread("forked", "root", "Fix the build (fork)"),
    ])
    .session("root", &root_session())
    .session("forked", &root_session_named("sess-fork"));
    let (st, first) = h.import(plain.tar()).await;
    assert_eq!(st, StatusCode::CREATED, "{first}");
    // Now the bundle says it is a fork of `root`.
    let (st, v) = h.import_replace(fork_bundle_with(|_| {}).tar()).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let skipped = v["skipped"].as_array().unwrap();
    assert_eq!(skipped.len(), 2, "{v}");
    let forked = skipped.iter().find(|s| s["key"] == "forked").unwrap();
    assert_eq!(forked["reason"], "kind_changed");
    assert_eq!(v["replaced"], json!([]));
}

fn root_session_named(id: &str) -> Session {
    let mut s = Session::new(id, 0x5000);
    s.session_info("Fix the build (fork)");
    s.user("Other.");
    s.text("Done.");
    s
}

#[tokio::test]
async fn a_thread_with_another_parent_than_its_session_is_skipped() {
    let h = H::new().await;
    // First: the delegate and the side chat are children of `root`; import the tree.
    let (_, first) = h.import(builder_tree().tar()).await;
    assert!(first["sessions"].as_array().unwrap().len() == 3);
    // The same threads again, but the delegate now has the side chat's parent: `root` is the
    // only possible parent, so make `root` a thread that is new (another source id).
    let moved = builder_tree().edit(|m| m["threads"][0]["source_id"] = json!("src-root-2"));
    let (st, v) = h.import_replace(moved.tar()).await;
    // `root` is new; its children had another parent session. The unit is skipped, so the
    // new root is not imported either.
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["sessions"], json!([]));
    assert!(v["warnings"].to_string().contains("`root` is not imported"));
    let skipped = v["skipped"].as_array().unwrap();
    assert_eq!(skipped.len(), 2, "{v}");
    assert!(skipped.iter().all(|s| s["reason"] == "parent_changed"));
}

#[tokio::test]
async fn replace_mode_without_an_earlier_session_imports_as_before() {
    let h = H::new().await;
    let (st, v) = h.import_replace(one_root().tar()).await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    assert_eq!(v["sessions"].as_array().unwrap().len(), 1);
    assert_eq!(v["replaced"], json!([]));
    assert_eq!(v["skipped"], json!([]));
    let ops = h.import_ops();
    assert!(ops_named(&ops, "check").is_empty());
    assert_eq!(ops_named(&ops, "commit").len(), 1);
}
