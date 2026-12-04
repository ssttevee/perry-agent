//! Tests of the git author of a pi process (WI-166, design-v11 section 4): the variables of the acting
//! user for a shared and a private session, and the override by the environment settings.
//!
//! The tests use an in-memory database, the fake runner and a test-only auth layer.

use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::extract::Request;
use axum::http::{Method, StatusCode};
use axum::middleware::{Next, from_fn};
use axum::response::Response;
use http_body_util::BodyExt;
use perry_server::api::fake::{Call, FakeRunner};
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
        let is_admin = req.headers().contains_key("x-test-admin");
        req.extensions_mut().insert(AuthenticatedUser {
            user_id,
            is_admin,
            method: AuthMethod::Dev,
        });
    }
    next.run(req).await
}

#[derive(Clone)]
struct U {
    id: String,
    admin: bool,
}

struct H {
    db: Db,
    runner: Arc<FakeRunner>,
    app: Router,
}

struct Reply {
    status: StatusCode,
    body: Value,
    text: String,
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
    async fn user(&self, name: &str, admin: bool) -> U {
        let row = self
            .db
            .upsert_user_from_oidc(OidcLogin {
                issuer: "test".to_owned(),
                sub: name.to_owned(),
                email: Some(format!("{name}@example.test")),
                display_name: Some(name.to_owned()),
                is_admin: admin,
            })
            .await
            .unwrap();
        U { id: row.id, admin }
    }

    async fn call(
        &self,
        who: Option<&U>,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> Reply {
        self.call_with(who, method, path, body, &[]).await
    }

    async fn call_with(
        &self,
        who: Option<&U>,
        method: Method,
        path: &str,
        body: Option<Value>,
        headers: &[(&str, &str)],
    ) -> Reply {
        let mut req = Request::builder()
            .method(method)
            .uri(format!("/api/v1{path}"));
        for (k, v) in headers {
            req = req.header(*k, *v);
        }
        if let Some(u) = who {
            req = req.header("x-test-user", &u.id);
            if u.admin {
                req = req.header("x-test-admin", "1");
            }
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
        let text = String::from_utf8_lossy(&bytes).into_owned();
        let body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        Reply { status, body, text }
    }

    async fn put(&self, who: &U, path: &str, body: Value) -> Reply {
        self.call(Some(who), Method::PUT, path, Some(body)).await
    }

    /// Make a workspace with an owner, an editor and a viewer.
    async fn workspace(&self, owner: &U, slug: &str) -> String {
        let r = self
            .call(
                Some(owner),
                Method::POST,
                "/workspaces",
                Some(json!({"slug": slug, "name": slug})),
            )
            .await;
        assert_eq!(r.status, StatusCode::CREATED, "{}", r.text);
        r.body["id"].as_str().unwrap().to_owned()
    }

    async fn member(&self, owner: &U, ws: &str, who: &U, role: &str) {
        let r = self
            .call(
                Some(owner),
                Method::POST,
                &format!("/workspaces/{ws}/members"),
                Some(json!({"user_id": who.id, "role": role})),
            )
            .await;
        assert_eq!(r.status, StatusCode::CREATED, "{}", r.text);
    }

    /// The environment of each `start_session` call, in call order.
    fn start_envs(&self) -> Vec<std::collections::BTreeMap<String, String>> {
        self.runner
            .calls()
            .into_iter()
            .filter_map(|c| match c {
                Call::StartSession { request, .. } => Some(request.env),
                _ => None,
            })
            .collect()
    }

    async fn chat(&self, who: &U, ws: &str, private: bool) -> Value {
        let r = self
            .call(
                Some(who),
                Method::POST,
                &format!("/workspaces/{ws}/sessions"),
                Some(json!({"title": "Chat", "private": private})),
            )
            .await;
        assert_eq!(r.status, StatusCode::CREATED, "{}", r.text);
        r.body
    }
}

async fn setup() -> (H, U, U, String) {
    let h = harness().await;
    let owner = h.user("owner", false).await;
    let editor = h.user("editor", false).await;
    let ws = h.workspace(&owner, "w").await;
    h.member(&owner, &ws, &editor, "editor").await;
    (h, owner, editor, ws)
}

#[tokio::test]
async fn a_shared_session_has_the_author_of_its_creator() {
    let (h, _owner, editor, ws) = setup().await;
    h.chat(&editor, &ws, false).await;
    let envs = h.start_envs();
    assert_eq!(envs.len(), 1);
    assert_eq!(envs[0]["GIT_AUTHOR_NAME"], "editor");
    assert_eq!(envs[0]["GIT_COMMITTER_NAME"], "editor");
    assert_eq!(envs[0]["GIT_AUTHOR_EMAIL"], "editor@example.test");
    assert_eq!(envs[0]["GIT_COMMITTER_EMAIL"], "editor@example.test");
}

#[tokio::test]
async fn a_private_session_has_the_author_of_its_owner() {
    let (h, owner, editor, ws) = setup().await;
    h.chat(&owner, &ws, true).await;
    h.chat(&editor, &ws, true).await;
    let envs = h.start_envs();
    assert_eq!(envs[0]["GIT_AUTHOR_NAME"], "owner");
    assert_eq!(envs[0]["GIT_COMMITTER_EMAIL"], "owner@example.test");
    assert_eq!(envs[1]["GIT_AUTHOR_NAME"], "editor");
}

#[tokio::test]
async fn the_environment_settings_win_for_each_variable() {
    let (h, owner, editor, ws) = setup().await;
    // A workspace setting for one name, and an instance setting for another.
    let admin = h.user("admin", true).await;
    let r = h
        .put(
            &owner,
            &format!("/workspaces/{ws}/env"),
            json!({"items": [{"name": "GIT_AUTHOR_NAME", "value": "Bot"}], "revision": 0}),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    let r = h
        .put(
            &admin,
            "/config/global/env",
            json!({"items": [
                {"name": "GIT_COMMITTER_EMAIL", "value": "bot@example.test"},
                {"name": "XDG_CACHE_HOME", "value": "x"}
            ], "revision": 0}),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    h.chat(&editor, &ws, false).await;
    let env = &h.start_envs()[0];
    assert!(!env.contains_key("GIT_AUTHOR_NAME"));
    assert!(!env.contains_key("GIT_COMMITTER_EMAIL"));
    assert_eq!(env["GIT_COMMITTER_NAME"], "editor");
    assert_eq!(env["GIT_AUTHOR_EMAIL"], "editor@example.test");
}

#[tokio::test]
async fn a_user_without_a_profile_gets_no_made_up_author() {
    let (h, owner, _editor, ws) = setup().await;
    sqlx_clear_profile(&h, &owner).await;
    h.chat(&owner, &ws, false).await;
    assert!(h.start_envs()[0].is_empty());
}

async fn sqlx_clear_profile(h: &H, who: &U) {
    sqlx::query("UPDATE users SET display_name = NULL, email = NULL WHERE id = ?")
        .bind(&who.id)
        .execute(h.db.pool())
        .await
        .unwrap();
}
