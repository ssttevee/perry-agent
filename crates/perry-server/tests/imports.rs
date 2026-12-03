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
            ImportOp::Commit { import_id, cwd } => Some((import_id.clone(), cwd.clone())),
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
async fn a_root_becomes_an_idle_session_with_its_file_worktree_and_times() {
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
    assert_eq!(row.status.to_string(), "idle");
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

#[tokio::test]
async fn children_are_skipped_with_a_warning_each() {
    for (name, children) in [("valid-tree", 2), ("valid-fork", 1)] {
        let h = H::new().await;
        let (st, v) = h.import(fixture(name)).await;
        assert_eq!(st, StatusCode::CREATED, "{name}: {v}");
        let sessions = v["sessions"].as_array().unwrap();
        assert_eq!(sessions.len(), 1, "{name}: only the root");
        assert_eq!(sessions[0]["key"], "root");
        // One warning for each child (the other warning is about the branch of the root).
        let skipped: Vec<_> = v["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|w| w.as_str().unwrap().contains("not imported"))
            .collect();
        assert_eq!(skipped.len(), children, "{name}: {v}");
        assert_eq!(h.session_count().await, 1, "{name}");
        // Only the file of the root is sent.
        let ops = h.import_ops();
        assert_eq!(commits(&ops).len(), 1, "{name}");
    }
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
    let h = H::with_config(ApiConfig {
        max_import_bytes: tar.len() as u64,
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
    assert_eq!(h.session_count().await, 1);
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
    assert_eq!(s["status"], "idle");
    assert_eq!(s["title"], "Fix the build");
    assert_eq!(s["created_at"], "2026-11-01T10:00:00.000Z");
}
