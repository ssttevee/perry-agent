//! Tests of the model list endpoint (WI-045): rights, the runner call, the default model,
//! error mapping.

use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::extract::Request;
use axum::http::{Method, StatusCode};
use axum::middleware::{Next, from_fn};
use axum::response::Response;
use http_body_util::BodyExt;
use perry_server::api::fake::{Call, FakeRunner};
use perry_server::api::runner::RunnerError;
use perry_server::api::{ApiConfig, AppState, router};
use perry_server::db::{ConfigScope, Db, OidcLogin, SecretsKey};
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

struct Team {
    h: H,
    owner: String,
    viewer: String,
    outsider: String,
    ws: String,
}

async fn team() -> Team {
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
    let ws = v["id"].as_str().unwrap().to_owned();
    let (st, v) = h
        .post(
            &owner,
            &format!("/workspaces/{ws}/members"),
            json!({"user_id": viewer, "role": "viewer"}),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    Team {
        h,
        owner,
        viewer,
        outsider,
        ws,
    }
}

fn model_calls(h: &H) -> Vec<String> {
    h.runner
        .calls()
        .into_iter()
        .filter_map(|c| match c {
            Call::Models { cwd, .. } => Some(cwd),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn models_list_for_a_viewer_with_the_workspace_root() {
    let t = team().await;
    let path = format!("/workspaces/{}/models", t.ws);
    let (st, v) = t.h.get(&t.viewer, &path).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let items = v["items"].as_array().unwrap();
    assert_eq!(items.len(), 3);
    assert_eq!(items[0]["provider"], "fast");
    assert_eq!(items[0]["reasoning"], false);
    assert_eq!(items[0]["thinking_levels"], json!(["off"]));
    assert_eq!(items[1]["thinking_levels"], json!(["off", "low", "high"]));
    assert!(v.get("default").is_none(), "{v}");
    assert_eq!(model_calls(&t.h), ["/ws"]);
}

#[tokio::test]
async fn models_rights() {
    let t = team().await;
    let path = format!("/workspaces/{}/models", t.ws);
    let (st, v) = t.h.get(&t.outsider, &path).await;
    assert_eq!(st, StatusCode::NOT_FOUND, "{v}");
    let (st, _) = t.h.call(None, Method::GET, &path, None).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    assert!(model_calls(&t.h).is_empty(), "no call reached the runner");
    let (st, _) = t.h.get(&t.owner, &path).await;
    assert_eq!(st, StatusCode::OK);
}

#[tokio::test]
async fn models_default_comes_from_the_merged_settings() {
    let t = team().await;
    let path = format!("/workspaces/{}/models", t.ws);
    t.h.db
        .put_config_file(
            ConfigScope::Global,
            None,
            "settings.json",
            r#"{"defaultProvider": "fast", "defaultModel": "f1", "defaultThinkingLevel": "off"}"#,
            &t.owner,
        )
        .await
        .unwrap();
    let (_, v) = t.h.get(&t.viewer, &path).await;
    assert_eq!(
        v["default"],
        json!({"provider": "fast", "id": "f1", "thinking": "off"})
    );
    // The workspace layer wins for each key.
    t.h.db
        .put_config_file(
            ConfigScope::Workspace,
            Some(&t.ws),
            "settings.json",
            r#"{"defaultProvider": "deep", "defaultModel": "d1"}"#,
            &t.owner,
        )
        .await
        .unwrap();
    let (_, v) = t.h.get(&t.viewer, &path).await;
    assert_eq!(
        v["default"],
        json!({"provider": "deep", "id": "d1", "thinking": "off"})
    );
    // A default that is not in the list is still reported. The UI shows "not found".
    t.h.db
        .put_config_file(
            ConfigScope::Workspace,
            Some(&t.ws),
            "settings.json",
            r#"{"defaultProvider": "gone", "defaultModel": "x"}"#,
            &t.owner,
        )
        .await
        .unwrap();
    let (_, v) = t.h.get(&t.viewer, &path).await;
    assert_eq!(v["default"]["provider"], "gone");
}

#[tokio::test]
async fn models_runner_errors_are_mapped() {
    let t = team().await;
    let path = format!("/workspaces/{}/models", t.ws);
    t.h.runner.fail_next_models(RunnerError::Rejected {
        code: "models_failed".to_owned(),
        message: "pi `get_available_models` failed: No API key".to_owned(),
    });
    let (st, v) = t.h.get(&t.viewer, &path).await;
    assert_eq!(st, StatusCode::BAD_GATEWAY, "{v}");
    assert!(v["message"].as_str().unwrap().contains("No API key"), "{v}");
    t.h.runner
        .fail_next_models(RunnerError::Unavailable("down".to_owned()));
    let (st, _) = t.h.get(&t.viewer, &path).await;
    assert_eq!(st, StatusCode::SERVICE_UNAVAILABLE);
    t.h.runner.fail_next_models(RunnerError::Timeout);
    let (st, _) = t.h.get(&t.viewer, &path).await;
    assert_eq!(st, StatusCode::GATEWAY_TIMEOUT);
}
