//! Tests of the environment settings API and of its push to the runner (WI-149).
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
use perry_protocol::WorkspaceId;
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
    sync: Option<String>,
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
        let mut req = Request::builder()
            .method(method)
            .uri(format!("/api/v1{path}"));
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
        let sync = resp
            .headers()
            .get("x-perry-sync")
            .map(|v| v.to_str().unwrap().to_owned());
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        let text = String::from_utf8_lossy(&bytes).into_owned();
        let body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        Reply {
            status,
            body,
            text,
            sync,
        }
    }

    async fn get(&self, who: &U, path: &str) -> Reply {
        self.call(Some(who), Method::GET, path, None).await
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

    /// The environment of each `sync_config` call, in call order.
    fn envs(
        &self,
    ) -> Vec<(
        WorkspaceId,
        Option<std::collections::BTreeMap<String, String>>,
    )> {
        self.runner
            .calls()
            .into_iter()
            .filter_map(|c| match c {
                Call::SyncConfig { workspace, env, .. } => Some((workspace, env)),
                _ => None,
            })
            .collect()
    }
}

struct Team {
    h: H,
    owner: U,
    editor: U,
    viewer: U,
    stranger: U,
    admin: U,
    ws: String,
}

async fn team() -> Team {
    let h = harness().await;
    let owner = h.user("owner", false).await;
    let editor = h.user("editor", false).await;
    let viewer = h.user("viewer", false).await;
    let stranger = h.user("stranger", false).await;
    let admin = h.user("admin", true).await;
    let ws = h.workspace(&owner, "w").await;
    h.member(&owner, &ws, &editor, "editor").await;
    h.member(&owner, &ws, &viewer, "viewer").await;
    Team {
        h,
        owner,
        editor,
        viewer,
        stranger,
        admin,
        ws,
    }
}

fn item(name: &str, value: &str) -> Value {
    json!({"name": name, "value": value})
}

/// A row of the own list as the server answers it: `unset` is always there.
fn own_item(name: &str, value: &str) -> Value {
    json!({"name": name, "value": value, "unset": false})
}

fn unset(name: &str) -> Value {
    json!({"name": name, "unset": true})
}

#[tokio::test]
async fn the_instance_level_is_for_admins_and_starts_with_the_default() {
    let t = team().await;
    for who in [&t.owner, &t.editor, &t.viewer, &t.stranger] {
        assert_eq!(
            t.h.get(who, "/config/global/env").await.status,
            StatusCode::FORBIDDEN
        );
        let r =
            t.h.put(
                who,
                "/config/global/env",
                json!({"items": [], "revision": 0}),
            )
            .await;
        assert_eq!(r.status, StatusCode::FORBIDDEN);
    }
    let r =
        t.h.call(None, Method::GET, "/config/global/env", None)
            .await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    let r = t.h.get(&t.admin, "/config/global/env").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    assert_eq!(
        r.body,
        json!({"items": [item("XDG_CACHE_HOME", "${PERRY_CACHE_DIR}/xdg")], "revision": 0})
    );
}

#[tokio::test]
async fn a_change_needs_the_current_revision() {
    let t = team().await;
    let put = |items: Vec<Value>, revision: u64| {
        t.h.put(
            &t.admin,
            "/config/global/env",
            json!({"items": items, "revision": revision}),
        )
    };
    let r = put(vec![item("B", "2"), item("A", "1")], 0).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    assert_eq!(
        r.body,
        json!({"items": [item("A", "1"), item("B", "2")], "revision": 1})
    );
    let r = put(vec![], 0).await;
    assert_eq!(r.status, StatusCode::CONFLICT);
    assert_eq!(r.body["code"], "revision_conflict");
    // An empty list keeps the revision.
    let r = put(vec![], 1).await;
    assert_eq!(r.body, json!({"items": [], "revision": 2}));
    assert_eq!(put(vec![], 1).await.status, StatusCode::CONFLICT);
    let r = t.h.get(&t.admin, "/config/global/env").await;
    assert_eq!(r.body["revision"], 2);
}

#[tokio::test]
async fn bad_lists_get_the_codes_of_the_design() {
    let t = team().await;
    let code = |items: Vec<Value>| {
        let t = &t;
        async move {
            let r =
                t.h.put(
                    &t.admin,
                    "/config/global/env",
                    json!({"items": items, "revision": 0}),
                )
                .await;
            assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.text);
            r.body["code"].as_str().unwrap().to_owned()
        }
    };
    assert_eq!(code(vec![item("1A", "x")]).await, "invalid_name");
    assert_eq!(code(vec![item("A-B", "x")]).await, "invalid_name");
    assert_eq!(code(vec![item("", "x")]).await, "invalid_name");
    for name in [
        "PERRY_CACHE_DIR",
        "PI_OFFLINE",
        "PATH",
        "HOME",
        "USER",
        "SHELL",
        "PWD",
    ] {
        assert_eq!(code(vec![item(name, "x")]).await, "reserved_name", "{name}");
    }
    assert_eq!(
        code(vec![item("A", &"x".repeat(4097))]).await,
        "value_too_long"
    );
    let many: Vec<Value> = (0..201).map(|i| item(&format!("V{i}"), "x")).collect();
    assert_eq!(code(many).await, "too_many");
    assert_eq!(
        code(vec![item("A", "1"), item("A", "2")]).await,
        "invalid_request"
    );
    // The limits themselves pass.
    let max: Vec<Value> = (0..200)
        .map(|i| item(&format!("V{i}"), &"x".repeat(4096)))
        .collect();
    let r =
        t.h.put(
            &t.admin,
            "/config/global/env",
            json!({"items": max, "revision": 0}),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    // A refused list changed nothing.
    assert_eq!(
        t.h.get(&t.admin, "/config/global/env").await.body["revision"],
        1
    );
}

#[tokio::test]
async fn the_workspace_level_has_rights_and_a_view_with_the_sources() {
    let t = team().await;
    let path = format!("/workspaces/{}/env", t.ws);
    t.h.put(
        &t.admin,
        "/config/global/env",
        json!({"items": [item("A", "inst"), item("B", "/ws/{WORKSPACE}"), item("C", "{{WORKSPACE}}")], "revision": 0}),
    )
    .await;
    assert_eq!(
        t.h.get(&t.stranger, &path).await.status,
        StatusCode::NOT_FOUND
    );
    for who in [&t.viewer, &t.editor, &t.owner, &t.admin] {
        assert_eq!(t.h.get(who, &path).await.status, StatusCode::OK);
    }
    let own = json!({"items": [item("A", "own"), unset("C"), item("D", "d")], "revision": 0});
    assert_eq!(
        t.h.put(&t.viewer, &path, own.clone()).await.status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        t.h.put(&t.editor, &path, own.clone()).await.status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        t.h.put(&t.stranger, &path, own.clone()).await.status,
        StatusCode::NOT_FOUND
    );
    let r = t.h.put(&t.owner, &path, own).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    let ws = &t.ws;
    assert_eq!(r.body["revision"], 1);
    assert_eq!(
        r.body["items"],
        json!([own_item("A", "own"), unset("C"), own_item("D", "d")])
    );
    assert_eq!(
        r.body["inherited"],
        json!([
            item("A", "inst"),
            item("B", &format!("/ws/{ws}")),
            item("C", "{WORKSPACE}"),
        ])
    );
    assert_eq!(
        r.body["effective"],
        json!([
            {"name": "A", "value": "own", "source": "workspace"},
            {"name": "B", "value": format!("/ws/{ws}"), "source": "instance"},
            {"name": "D", "value": "d", "source": "workspace"},
        ])
    );
    // The admin can write too. The revision of the workspace is its own.
    let r =
        t.h.put(&t.admin, &path, json!({"items": [], "revision": 1}))
            .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.body["revision"], 2);
    let r =
        t.h.put(&t.owner, &path, json!({"items": [], "revision": 1}))
            .await;
    assert_eq!(r.status, StatusCode::CONFLICT);
    assert_eq!(r.body["code"], "revision_conflict");
}

#[tokio::test]
async fn an_instance_change_does_not_change_the_workspace_revision() {
    let t = team().await;
    let path = format!("/workspaces/{}/env", t.ws);
    t.h.put(
        &t.admin,
        "/config/global/env",
        json!({"items": [], "revision": 0}),
    )
    .await;
    let r = t.h.get(&t.owner, &path).await;
    assert_eq!(r.body["revision"], 0);
    let r =
        t.h.put(
            &t.owner,
            &path,
            json!({"items": [item("A", "1")], "revision": 0}),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
}

#[tokio::test]
async fn workspace_rows_are_checked_like_instance_rows() {
    let t = team().await;
    let path = format!("/workspaces/{}/env", t.ws);
    let code = |items: Vec<Value>| {
        let (t, path) = (&t, &path);
        async move {
            let r =
                t.h.put(&t.owner, path, json!({"items": items, "revision": 0}))
                    .await;
            assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.text);
            r.body["code"].as_str().unwrap().to_owned()
        }
    };
    assert_eq!(code(vec![item("PERRY_X", "x")]).await, "reserved_name");
    assert_eq!(code(vec![unset("PATH")]).await, "reserved_name");
    assert_eq!(
        code(vec![item("A", &"x".repeat(4097))]).await,
        "value_too_long"
    );
    assert_eq!(code(vec![json!({"name": "A"})]).await, "invalid_request");
    assert_eq!(code(vec![item("A", "a\u{0}b")]).await, "invalid_request");
    // The case does not matter for the reserved names (Windows).
    assert_eq!(code(vec![item("Path", "x")]).await, "reserved_name");
    assert_eq!(code(vec![item("perry_x", "x")]).await, "reserved_name");
    assert_eq!(
        code(vec![json!({"name": "A", "value": "1", "unset": true})]).await,
        "invalid_request"
    );
}

#[tokio::test]
async fn a_workspace_change_pushes_that_workspace_with_its_effective_environment() {
    let t = team().await;
    let ws2 = t.h.workspace(&t.stranger, "w2").await;
    t.h.put(
        &t.admin,
        "/config/global/env",
        json!({"items": [item("A", "/ws/{WORKSPACE}")], "revision": 0}),
    )
    .await;
    let before = t.h.envs().len();
    let r =
        t.h.put(
            &t.owner,
            &format!("/workspaces/{}/env", t.ws),
            json!({"items": [item("B", "${PERRY_CACHE_DIR}/b")], "revision": 0}),
        )
        .await;
    assert_eq!(r.sync.as_deref(), Some("ok"));
    let envs = t.h.envs();
    assert_eq!(envs.len(), before + 1);
    let (ws, env) = envs.last().unwrap();
    assert_eq!(ws.to_string(), t.ws);
    let env = env.clone().unwrap();
    // `${NAME}` stays for the runner. `{WORKSPACE}` is replaced.
    assert_eq!(env["A"], format!("/ws/{}", t.ws));
    assert_eq!(env["B"], "${PERRY_CACHE_DIR}/b");
    assert!(envs[before..].iter().all(|(w, _)| w.to_string() != ws2));
}

#[tokio::test]
async fn an_instance_change_pushes_all_workspaces() {
    let t = team().await;
    let ws2 = t.h.workspace(&t.stranger, "w2").await;
    let before = t.h.envs().len();
    let r =
        t.h.put(
            &t.admin,
            "/config/global/env",
            json!({"items": [item("A", "{WORKSPACE}")], "revision": 0}),
        )
        .await;
    assert_eq!(r.sync.as_deref(), Some("ok"));
    let envs = t.h.envs();
    let pushed: std::collections::BTreeMap<String, String> = envs[before..]
        .iter()
        .map(|(w, e)| (w.to_string(), e.clone().unwrap()["A"].clone()))
        .collect();
    assert_eq!(pushed.len(), 2);
    assert_eq!(pushed[&t.ws], t.ws);
    assert_eq!(pushed[&ws2], ws2);
}

#[tokio::test]
async fn a_failed_push_keeps_the_change_and_marks_it_pending() {
    let t = team().await;
    t.h.runner.set_unavailable(true);
    let r =
        t.h.put(
            &t.admin,
            "/config/global/env",
            json!({"items": [item("A", "1")], "revision": 0}),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.sync.as_deref(), Some("pending"));
    t.h.runner.set_unavailable(false);
    assert_eq!(
        t.h.get(&t.admin, "/config/global/env").await.body["items"],
        json!([item("A", "1")])
    );
    // The next push of the workspace (for example after a reconnect) has the state.
    let ws: WorkspaceId = t.ws.parse().unwrap();
    perry_server::layers::push_workspace(&t.h.db, t.h.runner.as_ref(), ws)
        .await
        .unwrap();
    let envs = t.h.envs();
    assert_eq!(envs.last().unwrap().1.as_ref().unwrap()["A"], "1");
}
