//! Tests of the extension discovery endpoints (WI-059): rights, the project path, the global
//! view, the old runner, a failed discovery and the removal of credentials.

use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::extract::Request;
use axum::http::{Method, StatusCode};
use axum::middleware::{Next, from_fn};
use axum::response::Response;
use http_body_util::BodyExt;
use perry_protocol::{ExtensionsInfo, PackageInfo};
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
    async fn admin(&self, name: &str) -> String {
        self.db
            .upsert_user_from_oidc(OidcLogin {
                issuer: "test".to_owned(),
                sub: name.to_owned(),
                email: Some(format!("{name}@example.test")),
                display_name: Some(name.to_owned()),
                is_admin: true,
            })
            .await
            .unwrap()
            .id
    }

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

struct Team {
    h: H,
    owner: String,
    editor: String,
    viewer: String,
    outsider: String,
    admin: String,
    ws: String,
}

async fn team() -> Team {
    let h = harness().await;
    let admin = h.admin("admin").await;
    let owner = h.user("owner").await;
    let editor = h.user("editor").await;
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
    let ws = v["id"].as_str().unwrap().to_owned();
    for (user, role) in [(&editor, "editor"), (&viewer, "viewer")] {
        let (st, v) = h
            .post(
                &owner,
                &format!("/workspaces/{ws}/members"),
                json!({"user_id": user, "role": role}),
            )
            .await;
        assert_eq!(st, StatusCode::CREATED, "{v}");
    }
    Team {
        h,
        owner,
        editor,
        viewer,
        outsider,
        admin,
        ws,
    }
}

fn extension_calls(h: &H) -> Vec<String> {
    h.runner
        .calls()
        .into_iter()
        .filter_map(|c| match c {
            Call::Extensions { cwd, .. } => Some(cwd),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn a_viewer_reads_the_discovery() {
    let t = team().await;
    let path = format!("/workspaces/{}/extensions", t.ws);
    let (st, v) = t.h.get(&t.viewer, &path).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["extensions"][0]["flags"][0]["name"], "plan");
    assert_eq!(v["extensions"][0]["flags"][0]["type"], "boolean");
    assert_eq!(v["packages"][0]["installed"], true);
    assert_eq!(extension_calls(&t.h), ["/ws"]);
}

#[tokio::test]
async fn rights() {
    let t = team().await;
    let path = format!("/workspaces/{}/extensions", t.ws);
    let (st, _) = t.h.get(&t.outsider, &path).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = t.h.call(None, Method::GET, &path, None).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    assert!(
        extension_calls(&t.h).is_empty(),
        "no call reached the runner"
    );
    let (st, _) = t.h.get(&t.editor, &path).await;
    assert_eq!(st, StatusCode::OK);
}

#[tokio::test]
async fn a_project_gives_its_path_and_a_foreign_project_does_not_exist() {
    let t = team().await;
    let (st, v) =
        t.h.post(
            &t.owner,
            &format!("/workspaces/{}/projects", t.ws),
            json!({"slug": "p", "name": "p"}),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    let project = v["id"].as_str().unwrap().to_owned();
    let path = format!("/workspaces/{}/extensions", t.ws);
    let (st, _) =
        t.h.get(&t.viewer, &format!("{path}?project={project}"))
            .await;
    assert_eq!(st, StatusCode::OK);
    let cwds = extension_calls(&t.h);
    assert!(cwds[0].starts_with("/ws/projects/"), "{cwds:?}");
    let missing = "018f6b2e-7c3a-7b1e-8a4d-0000000000ff";
    let (st, _) =
        t.h.get(&t.viewer, &format!("{path}?project={missing}"))
            .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    // A project of another workspace is not found through this workspace.
    let (st, v) =
        t.h.post(
            &t.outsider,
            "/workspaces",
            json!({"slug": "other", "name": "other"}),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    let other = v["id"].as_str().unwrap().to_owned();
    let (st, v) =
        t.h.post(
            &t.outsider,
            &format!("/workspaces/{other}/projects"),
            json!({"slug": "q", "name": "q"}),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    let foreign = v["id"].as_str().unwrap().to_owned();
    let (st, _) =
        t.h.get(&t.owner, &format!("{path}?project={foreign}"))
            .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn an_old_runner_gives_501() {
    let t = team().await;
    t.h.runner.fail_next_extensions(RunnerError::Rejected {
        code: "unsupported".to_owned(),
        message: "unknown request".to_owned(),
    });
    let (st, v) =
        t.h.get(&t.viewer, &format!("/workspaces/{}/extensions", t.ws))
            .await;
    assert_eq!(st, StatusCode::NOT_IMPLEMENTED);
    assert_eq!(v["code"], "runner_outdated", "{v}");
}

#[tokio::test]
async fn a_failed_discovery_is_an_answer_with_the_error_text() {
    let t = team().await;
    t.h.runner.fail_next_extensions(RunnerError::Rejected {
        code: "extensions_failed".to_owned(),
        message: "the extension discovery did not end in 20 s".to_owned(),
    });
    let path = format!("/workspaces/{}/extensions", t.ws);
    let (st, v) = t.h.get(&t.viewer, &path).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["extensions"], json!([]));
    assert!(
        v["errors"][0]["message"]
            .as_str()
            .unwrap()
            .contains("did not end"),
        "{v}"
    );
    // The text of a failure does not carry a credential either.
    t.h.runner.fail_next_extensions(RunnerError::Rejected {
        code: "extensions_failed".to_owned(),
        message: "cannot install https://u:secret-token@host/x".to_owned(),
    });
    let (_, v) = t.h.get(&t.viewer, &path).await;
    assert!(!v.to_string().contains("secret-token"), "{v}");
    // A runner that is not connected stays an HTTP error.
    t.h.runner.fail_next_extensions(RunnerError::Timeout);
    let (st, _) = t.h.get(&t.viewer, &path).await;
    assert_eq!(st, StatusCode::GATEWAY_TIMEOUT);
}

#[tokio::test]
async fn credentials_in_sources_do_not_reach_a_viewer() {
    let t = team().await;
    let mut info = ExtensionsInfo::default();
    info.packages.push(PackageInfo {
        source: "git:https://user:secret-token@github.com/a/b.git@v1".to_owned(),
        scope: "user".to_owned(),
        installed: false,
        version: None,
    });
    t.h.runner.set_extensions(info);
    let (st, v) =
        t.h.get(&t.viewer, &format!("/workspaces/{}/extensions", t.ws))
            .await;
    assert_eq!(st, StatusCode::OK);
    let text = v.to_string();
    assert!(!text.contains("secret-token"), "{text}");
    assert!(text.contains("github.com/a/b.git@v1"), "{text}");
}

#[tokio::test]
async fn the_global_view_is_for_instance_admins() {
    let t = team().await;
    let path = format!("/extensions?workspace={}", t.ws);
    for who in [&t.owner, &t.editor, &t.viewer, &t.outsider] {
        let (st, _) = t.h.get(who, &path).await;
        assert_eq!(st, StatusCode::FORBIDDEN);
    }
    let (st, _) = t.h.call(None, Method::GET, &path, None).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    let (st, v) = t.h.get(&t.admin, &path).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["extensions"][0]["path"], "/ext/index.ts");
    // The view needs a workspace that exists.
    let (st, _) = t.h.get(&t.admin, "/extensions").await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) =
        t.h.get(
            &t.admin,
            "/extensions?workspace=018f6b2e-7c3a-7b1e-8a4d-0000000000ff",
        )
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
}
