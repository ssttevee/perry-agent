//! Tests of the Files API (WI-037): rights, the runner calls, error mapping.

use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::extract::Request;
use axum::http::{Method, StatusCode};
use axum::middleware::{Next, from_fn};
use axum::response::Response;
use http_body_util::BodyExt;
use perry_protocol::rest::{ChangeStatus, FileChange};
use perry_protocol::runner::{FsOp, FsResult};
use perry_server::api::fake::{Call, FakeRunner};
use perry_server::api::runner::RunnerError;
use perry_server::api::{ApiConfig, AppState, router};
use perry_server::db::{Db, OidcLogin, SecretsKey, SessionStatus, UpdateSession};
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
    app: Router,
}

async fn harness() -> H {
    let db = Db::open_memory(SecretsKey::from_slice(&[7u8; 32]).unwrap())
        .await
        .unwrap();
    db.migrate().await.unwrap();
    let runner = Arc::new(FakeRunner::new());
    let state = AppState::new(db.clone(), runner.clone(), &ApiConfig::default());
    let app = router(state).layer(from_fn(test_auth));
    H { db, runner, app }
}

impl H {
    async fn user(&self, name: &str) -> String {
        self.db
            .upsert_user_from_oidc(OidcLogin {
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

    async fn call(
        &self,
        who: Option<&str>,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let mut req = Request::builder()
            .method(method)
            .uri(format!("/api/v1{path}"));
        if let Some(id) = who {
            req = req.header("x-test-user", id);
        }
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

    async fn get(&self, who: &str, path: &str) -> (StatusCode, Value) {
        self.call(Some(who), Method::GET, path, None).await
    }

    async fn post(&self, who: &str, path: &str, body: Value) -> (StatusCode, Value) {
        self.call(Some(who), Method::POST, path, Some(body)).await
    }
}

struct Setup {
    h: H,
    owner: String,
    viewer: String,
    outsider: String,
    session: String,
    workspace: String,
}

async fn setup() -> Setup {
    let h = harness().await;
    let owner = h.user("owner").await;
    let viewer = h.user("viewer").await;
    let outsider = h.user("outsider").await;
    let (st, v) = h
        .post(
            &owner,
            "/workspaces",
            json!({"slug": "team", "name": "team"}),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    let workspace = v["id"].as_str().unwrap().to_owned();
    let (st, v) = h
        .post(
            &owner,
            &format!("/workspaces/{workspace}/members"),
            json!({"user_id": viewer, "role": "viewer"}),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    let (st, v) = h
        .post(
            &owner,
            &format!("/workspaces/{workspace}/projects"),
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
    Setup {
        h,
        owner,
        viewer,
        outsider,
        session,
        workspace,
    }
}

fn fs_calls(h: &H) -> Vec<(String, FsOp)> {
    h.runner
        .calls()
        .into_iter()
        .filter_map(|c| match c {
            Call::Fs { cwd, op, .. } => Some((cwd, op)),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn four_endpoints_pass_the_cwd_and_path_to_the_runner() {
    let s = setup().await;
    let cwd = s.h.db.get_session(&s.session).await.unwrap().unwrap().cwd;
    let sid = &s.session;

    let (st, v) =
        s.h.get(&s.owner, &format!("/sessions/{sid}/files?path=src%20dir"))
            .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v, json!({"items": [], "truncated": false}));
    let (st, v) = s.h.get(&s.owner, &format!("/sessions/{sid}/files")).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let (st, v) =
        s.h.get(
            &s.owner,
            &format!("/sessions/{sid}/files/content?path=a%26b.rs"),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["path"], "a&b.rs");
    let (st, v) = s.h.get(&s.owner, &format!("/sessions/{sid}/changes")).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v, json!({"items": []}));
    let (st, v) =
        s.h.get(&s.owner, &format!("/sessions/{sid}/changes/diff?path=x.rs"))
            .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v, json!({"path": "x.rs", "diff": "", "truncated": false}));

    let calls = fs_calls(&s.h);
    let path = |p: &str| p.to_owned();
    assert_eq!(
        calls,
        vec![
            (
                cwd.clone(),
                FsOp::List {
                    path: path("src dir")
                }
            ),
            (cwd.clone(), FsOp::List { path: path("") }),
            (
                cwd.clone(),
                FsOp::Read {
                    path: path("a&b.rs")
                }
            ),
            (cwd.clone(), FsOp::Changes),
            (cwd, FsOp::Diff { path: path("x.rs") }),
        ]
    );
}

#[tokio::test]
async fn a_changes_answer_has_the_wire_shape() {
    let s = setup().await;
    s.h.runner.set_fs_reply(FsResult::Changes {
        items: vec![FileChange {
            path: "b.rs".to_owned(),
            status: ChangeStatus::Renamed,
            old_path: Some("a.rs".to_owned()),
            additions: Some(1),
            deletions: Some(2),
            binary: false,
        }],
    });
    let (st, v) =
        s.h.get(&s.viewer, &format!("/sessions/{}/changes", s.session))
            .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["items"][0]["status"], "renamed");
    assert_eq!(v["items"][0]["old_path"], "a.rs");
}

#[tokio::test]
async fn rights_are_checked_for_all_endpoints() {
    let s = setup().await;
    let sid = &s.session;
    let paths = [
        format!("/sessions/{sid}/files"),
        format!("/sessions/{sid}/files/content?path=a"),
        format!("/sessions/{sid}/changes"),
        format!("/sessions/{sid}/changes/diff?path=a"),
    ];
    for path in &paths {
        // A viewer has the View right.
        let (st, v) = s.h.get(&s.viewer, path).await;
        assert_eq!(st, StatusCode::OK, "{path}: {v}");
        // A user outside of the workspace must not learn that the session exists.
        let (st, v) = s.h.get(&s.outsider, path).await;
        assert_eq!(st, StatusCode::NOT_FOUND, "{path}: {v}");
        assert_eq!(v["code"], "not_found");
        let (st, _) = s.h.call(None, Method::GET, path, None).await;
        assert_eq!(st, StatusCode::UNAUTHORIZED, "{path}");
    }
    let before = fs_calls(&s.h).len();
    assert_eq!(before, paths.len(), "only the viewer reached the runner");
    let _ = &s.workspace;
    // An unknown session.
    let (st, _) =
        s.h.get(
            &s.owner,
            "/sessions/018f6b2e-7c3c-7000-8000-000000000002/files",
        )
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn bad_queries_are_400() {
    let s = setup().await;
    let (st, v) =
        s.h.get(&s.owner, &format!("/sessions/{}/files/content", s.session))
            .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{v}");
    let (st, _) =
        s.h.get(&s.owner, &format!("/sessions/{}/changes/diff", s.session))
            .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn runner_errors_are_mapped() {
    let s = setup().await;
    let url = format!("/sessions/{}/files/content?path=a", s.session);
    let rejected = |code: &str| RunnerError::Rejected {
        code: code.to_owned(),
        message: "m".to_owned(),
    };
    let cases = [
        (
            rejected("invalid_path"),
            StatusCode::BAD_REQUEST,
            "invalid_path",
        ),
        (
            rejected("not_a_file"),
            StatusCode::BAD_REQUEST,
            "invalid_path",
        ),
        (rejected("not_found"), StatusCode::NOT_FOUND, "not_found"),
        (
            rejected("not_a_repository"),
            StatusCode::CONFLICT,
            "not_a_repository",
        ),
        (
            rejected("git_failed"),
            StatusCode::BAD_GATEWAY,
            "runner_error",
        ),
        (
            RunnerError::Unavailable("x".to_owned()),
            StatusCode::SERVICE_UNAVAILABLE,
            "runner_unavailable",
        ),
        (
            RunnerError::Timeout,
            StatusCode::GATEWAY_TIMEOUT,
            "runner_timeout",
        ),
    ];
    for (err, status, code) in cases {
        s.h.runner.fail_next_fs(err.clone());
        let (st, v) = s.h.get(&s.owner, &url).await;
        assert_eq!(st, status, "{err:?}: {v}");
        assert_eq!(v["code"], code, "{err:?}");
    }
}

#[tokio::test]
async fn a_wrong_answer_is_a_bad_gateway() {
    let s = setup().await;
    s.h.runner
        .set_fs_reply(FsResult::Changes { items: Vec::new() });
    let (st, v) =
        s.h.get(&s.owner, &format!("/sessions/{}/files", s.session))
            .await;
    assert_eq!(st, StatusCode::BAD_GATEWAY, "{v}");
    assert_eq!(v["code"], "runner_error");
}

#[tokio::test]
async fn a_stopped_session_works_while_the_runner_is_up() {
    let s = setup().await;
    s.h.db
        .update_session(
            &s.session,
            UpdateSession {
                status: Some(SessionStatus::Stopped),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let starts_before =
        s.h.runner
            .calls()
            .iter()
            .filter(|c| matches!(c, Call::StartSession { .. }))
            .count();
    for path in [
        format!("/sessions/{}/files", s.session),
        format!("/sessions/{}/changes", s.session),
    ] {
        let (st, v) = s.h.get(&s.viewer, &path).await;
        assert_eq!(st, StatusCode::OK, "{v}");
    }
    let starts_after =
        s.h.runner
            .calls()
            .iter()
            .filter(|c| matches!(c, Call::StartSession { .. }))
            .count();
    assert_eq!(starts_before, starts_after, "no pi process starts");
    // A runner that is down gives 503.
    s.h.runner.set_unavailable(true);
    let (st, v) =
        s.h.get(&s.viewer, &format!("/sessions/{}/files", s.session))
            .await;
    assert_eq!(st, StatusCode::SERVICE_UNAVAILABLE, "{v}");
}
