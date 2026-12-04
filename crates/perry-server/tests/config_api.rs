//! Tests of the config layer and secrets API, and of the push to the runner (WI-018).
//!
//! The tests use an in-memory database, the fake runner and a test-only auth layer.

use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::Request;
use axum::http::{Method, StatusCode};
use axum::middleware::{Next, from_fn};
use axum::response::Response;
use http_body_util::BodyExt;
use perry_protocol::WorkspaceId;
use perry_protocol::runner::LayerFile;
use perry_server::api::fake::{Call, FakeRunner};
use perry_server::api::runner::RunnerError;
use perry_server::api::{ApiConfig, AppState, router};
use perry_server::db::{Db, OidcLogin, SecretScope, SecretsKey};
use perry_server::identity::{AuthMethod, AuthenticatedUser};
use perry_server::layers;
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
    async fn delete(&self, who: &U, path: &str) -> Reply {
        self.call(Some(who), Method::DELETE, path, None).await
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

    fn syncs(
        &self,
    ) -> Vec<(
        WorkspaceId,
        Vec<LayerFile>,
        perry_protocol::runner::RunnerSecrets,
    )> {
        self.runner
            .calls()
            .into_iter()
            .filter_map(|c| match c {
                Call::SyncConfig {
                    workspace,
                    layers,
                    secrets,
                    ..
                } => Some((workspace, layers, secrets)),
                _ => None,
            })
            .collect()
    }
}

fn body(content: &str) -> Value {
    json!({ "content": content })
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

#[tokio::test]
async fn workspace_config_roles() {
    let t = team().await;
    let path = format!("/workspaces/{}/config/files/AGENTS.md", t.ws);
    let list = format!("/workspaces/{}/config/files", t.ws);

    let r = t.h.call(None, Method::GET, &list, None).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        t.h.put(&t.viewer, &path, body("x")).await.status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        t.h.put(&t.stranger, &path, body("x")).await.status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        t.h.get(&t.stranger, &list).await.status,
        StatusCode::NOT_FOUND
    );

    let r = t.h.put(&t.editor, &path, body("# one")).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    assert_eq!(r.body["content"], "# one");
    assert_eq!(r.body["scope"], "workspace");
    assert_eq!(r.body["workspace_id"], t.ws);
    assert_eq!(r.body["updated_by"], t.editor.id);
    assert_eq!(
        t.h.put(&t.owner, &path, body("# two")).await.status,
        StatusCode::OK
    );
    assert_eq!(
        t.h.put(&t.admin, &path, body("# three")).await.status,
        StatusCode::OK
    );

    // Every member can read.
    for who in [&t.viewer, &t.editor, &t.owner, &t.admin] {
        let r = t.h.get(who, &path).await;
        assert_eq!(r.status, StatusCode::OK);
        assert_eq!(r.body["content"], "# three");
        let r = t.h.get(who, &list).await;
        assert_eq!(r.body["items"].as_array().unwrap().len(), 1);
    }
    assert_eq!(
        t.h.delete(&t.viewer, &path).await.status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        t.h.delete(&t.editor, &path).await.status,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        t.h.get(&t.editor, &path).await.status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        t.h.delete(&t.editor, &path).await.status,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn archived_workspace_rejects_writes() {
    let t = team().await;
    t.h.db.archive_workspace(&t.ws).await.unwrap();
    let r =
        t.h.put(
            &t.owner,
            &format!("/workspaces/{}/config/files/a.md", t.ws),
            body("x"),
        )
        .await;
    assert_eq!(r.status, StatusCode::CONFLICT);
    let r =
        t.h.put(
            &t.owner,
            &format!("/workspaces/{}/secrets/provider.a", t.ws),
            json!({"value": "k"}),
        )
        .await;
    assert_eq!(r.status, StatusCode::CONFLICT);
}

#[tokio::test]
async fn global_config_is_for_admins() {
    let t = team().await;
    let ws2 = t.h.workspace(&t.stranger, "w2").await;
    for who in [&t.owner, &t.editor, &t.viewer, &t.stranger] {
        assert_eq!(
            t.h.get(who, "/config/global/files").await.status,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            t.h.get(who, "/config/global/files/a.md").await.status,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            t.h.put(who, "/config/global/files/a.md", body("x"))
                .await
                .status,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            t.h.delete(who, "/config/global/files/a.md").await.status,
            StatusCode::FORBIDDEN
        );
    }
    assert!(t.h.syncs().is_empty());

    let r =
        t.h.put(&t.admin, "/config/global/files/AGENTS.md", body("# global"))
            .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    assert_eq!(r.body["scope"], "global");
    assert!(r.body["workspace_id"].is_null());
    assert_eq!(r.sync.as_deref(), Some("ok"));

    // The change reaches the runners of all workspaces.
    let syncs = t.h.syncs();
    let targets: std::collections::BTreeSet<String> =
        syncs.iter().map(|(w, _, _)| w.to_string()).collect();
    assert_eq!(targets, [t.ws.clone(), ws2.clone()].into_iter().collect());
    for (_, layers, _) in &syncs {
        assert!(layers.iter().any(|f| f.path == "AGENTS.md"
            && f.content.as_deref() == Some("# global")
            && f.scope == perry_protocol::ConfigScope::Global));
    }
    let r = t.h.get(&t.admin, "/config/global/files").await;
    assert_eq!(r.body["items"].as_array().unwrap().len(), 1);
    assert_eq!(
        t.h.delete(&t.admin, "/config/global/files/AGENTS.md")
            .await
            .status,
        StatusCode::NO_CONTENT
    );
    let last = t.h.syncs().pop().unwrap();
    assert!(last.1.is_empty());
}

#[tokio::test]
async fn paths_are_validated() {
    let t = team().await;
    let base = format!("/workspaces/{}/config/files", t.ws);
    let ok =
        t.h.put(&t.owner, &format!("{base}/skills/a/SKILL.md"), body("s"))
            .await;
    assert_eq!(ok.status, StatusCode::OK, "{}", ok.text);
    assert_eq!(ok.body["path"], "skills/a/SKILL.md");
    assert_eq!(
        t.h.get(&t.owner, &format!("{base}/skills/a/SKILL.md"))
            .await
            .body["content"],
        "s"
    );
    let before = t.h.syncs().len();
    for bad in [
        "%2e%2e/x",
        "a/%2e%2e/x",
        "a/../x",
        "a/./x",
        "a//x",
        "%2Fetc/passwd",
        "a%5Cb",
        "a%00b",
        "auth.json",
        "sub/auth.json",
        ".x.perry-tmp",
        "skills/a", // conflicts with the file skills/a/SKILL.md
        "skills/a/SKILL.md/deeper",
    ] {
        let r = t.h.put(&t.owner, &format!("{base}/{bad}"), body("x")).await;
        assert!(
            r.status == StatusCode::BAD_REQUEST || r.status == StatusCode::NOT_FOUND,
            "{bad}: {} {}",
            r.status,
            r.text
        );
        assert_ne!(r.status, StatusCode::OK, "{bad}");
        let r = t.h.delete(&t.owner, &format!("{base}/{bad}")).await;
        assert_ne!(r.status, StatusCode::NO_CONTENT, "{bad}");
    }
    // The bad requests changed nothing and pushed nothing.
    assert_eq!(t.h.syncs().len(), before);
    let list = t.h.get(&t.owner, &base).await;
    assert_eq!(list.body["items"].as_array().unwrap().len(), 1);
    // The same rules apply to the global layer.
    let r =
        t.h.put(&t.admin, "/config/global/files/auth.json", body("{}"))
            .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    let r =
        t.h.put(&t.admin, "/config/global/files/a/%2e%2e/b", body("{}"))
            .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn settings_and_sizes_are_checked() {
    let t = team().await;
    let base = format!("/workspaces/{}/config/files", t.ws);
    let r =
        t.h.put(
            &t.owner,
            &format!("{base}/settings.json"),
            body("{not json"),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.text);
    let r =
        t.h.put(
            &t.owner,
            &format!("{base}/settings.json"),
            body("{\"a\":1}"),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let big = "x".repeat(1024 * 1024 + 1);
    let r =
        t.h.put(&t.owner, &format!("{base}/big.txt"), body(&big))
            .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    let long = "a".repeat(600);
    let r =
        t.h.put(&t.owner, &format!("{base}/{long}"), body("x"))
            .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    let r =
        t.h.call(
            Some(&t.owner),
            Method::PUT,
            &format!("{base}/a.md"),
            Some(json!({"nope": 1})),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn workspace_change_pushes_a_full_snapshot() {
    let t = team().await;
    let other = t.h.workspace(&t.stranger, "other").await;
    let base = format!("/workspaces/{}/config/files", t.ws);
    t.h.put(&t.admin, "/config/global/files/AGENTS.md", body("# g"))
        .await;
    let before = t.h.syncs().len();
    let r =
        t.h.put(&t.editor, &format!("{base}/AGENTS.md"), body("# w"))
            .await;
    assert_eq!(r.sync.as_deref(), Some("ok"));
    let syncs = t.h.syncs();
    assert_eq!(syncs.len(), before + 1, "one push, for this workspace only");
    let (ws, layers, _) = syncs.last().unwrap();
    assert_eq!(ws.to_string(), t.ws);
    assert_eq!(layers.len(), 2);
    assert!(layers.iter().all(|f| f.content.is_some()));
    // A file of another workspace does not leak into this snapshot.
    t.h.put(
        &t.stranger,
        &format!("/workspaces/{other}/config/files/secret.md"),
        body("no"),
    )
    .await;
    t.h.put(&t.editor, &format!("{base}/b.md"), body("b")).await;
    let (_, layers, _) = t.h.syncs().pop().unwrap();
    assert!(layers.iter().all(|f| f.path != "secret.md"));
    assert_eq!(layers.len(), 3);
}

#[tokio::test]
async fn a_failed_push_keeps_the_change_and_marks_it_pending() {
    let t = team().await;
    let path = format!("/workspaces/{}/config/files/a.md", t.ws);
    t.h.runner.set_unavailable(true);
    let r = t.h.put(&t.owner, &path, body("kept")).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.sync.as_deref(), Some("pending"));
    t.h.runner.set_unavailable(false);
    assert_eq!(t.h.get(&t.owner, &path).await.body["content"], "kept");
    // The next push (for example after a reconnect) sends the state.
    let ws: WorkspaceId = t.ws.parse().unwrap();
    layers::push_workspace(&t.h.db, t.h.runner.as_ref(), ws)
        .await
        .unwrap();
    let (_, layers, _) = t.h.syncs().pop().unwrap();
    assert_eq!(layers.len(), 1);
    // A timeout counts as pending too.
    t.h.runner.fail_next_sync(RunnerError::Timeout);
    let r = t.h.put(&t.owner, &path, body("again")).await;
    assert_eq!(r.sync.as_deref(), Some("pending"));
}

#[tokio::test]
async fn secrets_roles_and_no_values() {
    let t = team().await;
    let base = format!("/workspaces/{}/secrets", t.ws);
    let name = format!("{base}/provider.anthropic");
    for who in [&t.editor, &t.viewer] {
        assert_eq!(t.h.get(who, &base).await.status, StatusCode::FORBIDDEN);
        assert_eq!(
            t.h.put(who, &name, json!({"value": "k"})).await.status,
            StatusCode::FORBIDDEN
        );
        assert_eq!(t.h.delete(who, &name).await.status, StatusCode::FORBIDDEN);
    }
    assert_eq!(
        t.h.get(&t.stranger, &base).await.status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        t.h.put(&t.stranger, &name, json!({"value": "k"}))
            .await
            .status,
        StatusCode::NOT_FOUND
    );

    let r =
        t.h.put(&t.owner, &name, json!({"value": "sk-VERY-SECRET"}))
            .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    assert_eq!(r.sync.as_deref(), Some("ok"));
    assert!(!r.text.contains("VERY-SECRET"));
    assert_eq!(r.body["name"], "provider.anthropic");
    assert_eq!(r.body["scope"], "workspace");
    let r =
        t.h.put(
            &t.admin,
            &format!("{base}/git.github.com"),
            json!({"value": "ghp_TOKEN"}),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);

    for path in [base.clone(), name.clone()] {
        let r = t.h.get(&t.owner, &path).await;
        assert_eq!(r.status, StatusCode::OK);
        assert!(
            !r.text.contains("VERY-SECRET") && !r.text.contains("ghp_TOKEN"),
            "{}",
            r.text
        );
    }
    let list = t.h.get(&t.owner, &base).await;
    let names: Vec<&str> = list.body["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["git.github.com", "provider.anthropic"]);

    // The value is stored encrypted, and the runner gets it.
    let (_, _, secrets) = t.h.syncs().pop().unwrap();
    assert_eq!(secrets.provider_keys["anthropic"], "sk-VERY-SECRET");
    assert_eq!(secrets.git_credentials.len(), 1);
    assert_eq!(secrets.git_credentials[0].host, "github.com");
    assert_eq!(secrets.git_credentials[0].username, "x-access-token");
    assert_eq!(secrets.git_credentials[0].password, "ghp_TOKEN");
    assert!(!format!("{secrets:?}").contains("VERY-SECRET"));

    assert_eq!(
        t.h.delete(&t.owner, &name).await.status,
        StatusCode::NO_CONTENT
    );
    assert_eq!(t.h.get(&t.owner, &name).await.status, StatusCode::NOT_FOUND);
    assert_eq!(
        t.h.delete(&t.owner, &name).await.status,
        StatusCode::NOT_FOUND
    );
    let (_, _, secrets) = t.h.syncs().pop().unwrap();
    assert!(secrets.provider_keys.is_empty());
}

#[tokio::test]
async fn secret_names_and_values_are_checked() {
    let t = team().await;
    let base = format!("/workspaces/{}/secrets", t.ws);
    for bad in [
        "perry.runner_token",
        "perry.x",
        "plain",
        "provider.",
        "git.",
        "git.GitHub.com",
        "git.foo_bar",
        "provider.a%20b",
        "provider.a%2Fb",
    ] {
        let r =
            t.h.put(&t.owner, &format!("{base}/{bad}"), json!({"value": "k"}))
                .await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{bad}: {}", r.text);
    }
    for bad in ["", "a\nb", "a\u{0}b", &"x".repeat(70_000)] {
        let r =
            t.h.put(
                &t.owner,
                &format!("{base}/provider.a"),
                json!({"value": bad}),
            )
            .await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST);
    }
    let r =
        t.h.put(
            &t.owner,
            &format!("{base}/git.example.org"),
            json!({"value": "user:"}),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    let r =
        t.h.put(
            &t.owner,
            &format!("{base}/git.example.org"),
            json!({"value": "bob:pa:ss"}),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let (_, _, secrets) = t.h.syncs().pop().unwrap();
    assert_eq!(secrets.git_credentials[0].username, "bob");
    assert_eq!(secrets.git_credentials[0].password, "pa:ss");
}

#[tokio::test]
async fn reserved_secrets_stay_hidden_and_never_reach_the_runner() {
    let t = team().await;
    let base = format!("/workspaces/{}/secrets", t.ws);
    t.h.db
        .put_secret(
            SecretScope::Workspace,
            Some(&t.ws),
            "perry.runner_token",
            b"RUNNER-TOKEN",
        )
        .await
        .unwrap();
    let list = t.h.get(&t.owner, &base).await;
    assert_eq!(list.body["items"].as_array().unwrap().len(), 0);
    assert!(!list.text.contains("runner_token"));
    assert_eq!(
        t.h.get(&t.owner, &format!("{base}/perry.runner_token"))
            .await
            .status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        t.h.delete(&t.admin, &format!("{base}/perry.runner_token"))
            .await
            .status,
        StatusCode::BAD_REQUEST
    );
    // The row is still there.
    assert!(
        t.h.db
            .get_secret_value(SecretScope::Workspace, Some(&t.ws), "perry.runner_token")
            .await
            .unwrap()
            .is_some()
    );
    let ws: WorkspaceId = t.ws.parse().unwrap();
    layers::push_workspace(&t.h.db, t.h.runner.as_ref(), ws)
        .await
        .unwrap();
    let (_, _, secrets) = t.h.syncs().pop().unwrap();
    assert!(secrets.provider_keys.is_empty() && secrets.git_credentials.is_empty());
    assert!(!format!("{secrets:?}").contains("RUNNER-TOKEN"));
}

#[tokio::test]
async fn global_secrets_are_for_admins_and_show_no_values() {
    let t = team().await;
    let name = "/config/global/secrets/provider.llm";
    for who in [&t.owner, &t.editor, &t.stranger] {
        assert_eq!(
            t.h.get(who, "/config/global/secrets").await.status,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            t.h.put(who, name, json!({"value": "k"})).await.status,
            StatusCode::FORBIDDEN
        );
        assert_eq!(t.h.delete(who, name).await.status, StatusCode::FORBIDDEN);
    }
    let r =
        t.h.put(&t.admin, name, json!({"value": "sk-GLOBAL-KEY"}))
            .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    assert_eq!(r.body["scope"], "global");
    assert_eq!(r.body["name"], "provider.llm");
    assert!(!r.text.contains("GLOBAL-KEY"));
    let list = t.h.get(&t.admin, "/config/global/secrets").await;
    assert_eq!(list.status, StatusCode::OK);
    assert_eq!(list.body["items"][0]["name"], "provider.llm");
    assert!(!list.text.contains("GLOBAL-KEY"));
    // The runner gets the key of the global secret.
    let (_, _, secrets) = t.h.syncs().pop().unwrap();
    assert_eq!(secrets.provider_keys["llm"], "sk-GLOBAL-KEY");
    // A bad name and a reserved name are refused.
    let r =
        t.h.put(
            &t.admin,
            "/config/global/secrets/perry.x",
            json!({"value": "k"}),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert_eq!(
        t.h.delete(&t.admin, name).await.status,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        t.h.delete(&t.admin, name).await.status,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn workspace_secret_replaces_a_global_secret() {
    let t = team().await;
    for (name, value) in [
        ("provider.openai", "g-openai"),
        ("provider.anthropic", "g-anthropic"),
    ] {
        t.h.db
            .put_secret(SecretScope::Global, None, name, value.as_bytes())
            .await
            .unwrap();
    }
    t.h.put(
        &t.owner,
        &format!("/workspaces/{}/secrets/provider.anthropic", t.ws),
        json!({"value": "w-anthropic"}),
    )
    .await;
    let (_, _, secrets) = t.h.syncs().pop().unwrap();
    assert_eq!(secrets.provider_keys["anthropic"], "w-anthropic");
    assert_eq!(secrets.provider_keys["openai"], "g-openai");
}

#[tokio::test]
async fn pushes_of_one_workspace_keep_their_order() {
    let t = team().await;
    let ws: WorkspaceId = t.ws.parse().unwrap();
    let base = format!("/workspaces/{}/config/files/a.md", t.ws);
    t.h.runner.set_sync_delay(Duration::from_millis(150));
    t.h.put(&t.owner, &base, body("old")).await;
    let before = t.h.syncs().len();
    let db = t.h.db.clone();
    let runner = t.h.runner.clone();
    let first = tokio::spawn(async move { layers::push_workspace(&db, runner.as_ref(), ws).await });
    tokio::time::sleep(Duration::from_millis(40)).await;
    // The first push is in the runner call. Change the state and push again.
    t.h.db
        .put_config_file(
            perry_server::db::ConfigScope::Workspace,
            Some(&t.ws),
            "a.md",
            "new",
            &t.owner.id,
        )
        .await
        .unwrap();
    layers::push_workspace(&t.h.db, t.h.runner.as_ref(), ws)
        .await
        .unwrap();
    first.await.unwrap().unwrap();
    let syncs = t.h.syncs();
    assert_eq!(syncs.len(), before + 2);
    assert_eq!(syncs[before].1[0].content.as_deref(), Some("old"));
    assert_eq!(syncs[before + 1].1[0].content.as_deref(), Some("new"));
}

#[tokio::test]
async fn push_all_reports_the_failed_workspaces() {
    let t = team().await;
    let _ws2 = t.h.workspace(&t.stranger, "w2").await;
    let none = layers::push_all(&t.h.db, t.h.runner.as_ref())
        .await
        .unwrap();
    assert!(none.is_empty());
    t.h.runner.fail_next_sync(RunnerError::Timeout);
    let failed = layers::push_all(&t.h.db, t.h.runner.as_ref())
        .await
        .unwrap();
    assert_eq!(failed.len(), 1);
    t.h.runner.set_unavailable(true);
    let failed = layers::push_all(&t.h.db, t.h.runner.as_ref())
        .await
        .unwrap();
    assert_eq!(failed.len(), 2);
    assert!(
        failed
            .iter()
            .all(|(_, e)| matches!(e, layers::PushError::Runner(RunnerError::Unavailable(_))))
    );
}

#[tokio::test]
async fn archived_workspaces_get_no_global_push() {
    let t = team().await;
    t.h.db.archive_workspace(&t.ws).await.unwrap();
    let r =
        t.h.put(&t.admin, "/config/global/files/a.md", body("x"))
            .await;
    assert_eq!(r.status, StatusCode::OK);
    assert!(t.h.syncs().is_empty());
}

#[tokio::test]
async fn concurrent_conflicting_writes_cannot_both_succeed() {
    let t = team().await;
    let base = format!("/workspaces/{}/config/files", t.ws);
    for i in 0..10 {
        let a = format!("{base}/d{i}/foo");
        let b = format!("{base}/d{i}/foo/bar");
        let (ra, rb) = tokio::join!(
            t.h.put(&t.owner, &a, body("a")),
            t.h.put(&t.owner, &b, body("b"))
        );
        let oks = [ra.status, rb.status]
            .iter()
            .filter(|s| **s == StatusCode::OK)
            .count();
        assert_eq!(oks, 1, "{} {}", ra.status, rb.status);
    }
    // The saved layer is valid, so a push works.
    let ws: WorkspaceId = t.ws.parse().unwrap();
    layers::push_workspace(&t.h.db, t.h.runner.as_ref(), ws)
        .await
        .unwrap();
}
