//! Tests of the pi settings endpoints (WI-057): rights, redaction, merged values, the schema
//! cache and the error mapping.

use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::extract::Request;
use axum::http::{Method, StatusCode};
use axum::middleware::{Next, from_fn};
use axum::response::Response;
use http_body_util::BodyExt;
use perry_protocol::runner::PiSchemas;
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

impl Team {
    async fn put_global(&self, content: &str) {
        self.h
            .db
            .put_config_file(
                ConfigScope::Global,
                None,
                "settings.json",
                content,
                &self.admin,
            )
            .await
            .unwrap();
    }

    async fn put_ws(&self, content: &str) {
        self.h
            .db
            .put_config_file(
                ConfigScope::Workspace,
                Some(&self.ws),
                "settings.json",
                content,
                &self.owner,
            )
            .await
            .unwrap();
    }

    fn schema_path(&self) -> String {
        format!("/workspaces/{}/pi/settings-schema", self.ws)
    }

    fn values_path(&self) -> String {
        format!("/workspaces/{}/pi/settings", self.ws)
    }
}

fn schema_calls(h: &H) -> usize {
    h.runner
        .calls()
        .into_iter()
        .filter(|c| matches!(c, Call::PiSchemas { .. }))
        .count()
}

#[tokio::test]
async fn schema_for_a_viewer_with_perry_notes() {
    let t = team().await;
    let (st, v) = t.h.get(&t.viewer, &t.schema_path()).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["pi_version"], "1.7.0");
    assert_eq!(v["schema"]["type"], "object");
    // A note for each top-level key of the schema.
    let perry = v["perry"].as_object().unwrap();
    let keys: Vec<_> = v["schema"]["properties"]
        .as_object()
        .unwrap()
        .keys()
        .collect();
    assert_eq!(perry.len(), keys.len());
    assert_eq!(perry["defaultProjectTrust"]["forced"], "always");
    assert_eq!(perry["defaultProjectTrust"]["group"], "Interaction");
    assert_eq!(perry["defaultModel"]["group"], "Model");
    assert_eq!(perry["defaultModel"]["hidden"], false);
    assert!(perry["defaultModel"]["warning"].is_string());
    assert_eq!(perry["retry"]["group"], "Network and retries");
    assert_eq!(perry["extensions"]["group"], "Resources");
}

#[tokio::test]
async fn schema_rights() {
    let t = team().await;
    let (st, _) = t.h.get(&t.outsider, &t.schema_path()).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = t.h.call(None, Method::GET, &t.schema_path(), None).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    assert_eq!(schema_calls(&t.h), 0, "no call reached the runner");
    let (st, _) = t.h.get(&t.editor, &t.schema_path()).await;
    assert_eq!(st, StatusCode::OK);
}

#[tokio::test]
async fn schema_is_cached_for_each_image_and_errors_are_not() {
    let t = team().await;
    t.h.runner.fail_next_pi_schemas(RunnerError::Timeout);
    let (st, _) = t.h.get(&t.viewer, &t.schema_path()).await;
    assert_eq!(st, StatusCode::GATEWAY_TIMEOUT);
    for _ in 0..3 {
        let (st, _) = t.h.get(&t.viewer, &t.schema_path()).await;
        assert_eq!(st, StatusCode::OK);
    }
    // One failed call and one call that worked: the other two came from the cache.
    assert_eq!(schema_calls(&t.h), 2);
    // A workspace with another image has its own entry.
    t.h.db
        .update_workspace(
            &t.ws,
            perry_server::db::UpdateWorkspace {
                runner_image: Some(Some("img:2".to_owned())),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    t.h.runner.set_pi_schemas(PiSchemas {
        pi_version: "1.8.0".to_owned(),
        settings: json!({"type": "object", "properties": {"newKey": {"type": "string"}}}),
        models: None,
    });
    let (_, v) = t.h.get(&t.viewer, &t.schema_path()).await;
    assert_eq!(v["pi_version"], "1.8.0");
    assert!(v["perry"]["newKey"].is_object());
    assert_eq!(v["perry"]["newKey"]["group"], "Other");
    assert_eq!(schema_calls(&t.h), 3);
}

#[tokio::test]
async fn schema_from_an_old_runner_is_501() {
    let t = team().await;
    t.h.runner.fail_next_pi_schemas(RunnerError::Rejected {
        code: "unsupported".to_owned(),
        message: "unknown variant `pi_schemas`".to_owned(),
    });
    let (st, v) = t.h.get(&t.viewer, &t.schema_path()).await;
    assert_eq!(st, StatusCode::NOT_IMPLEMENTED, "{v}");
    assert!(v["message"].as_str().unwrap().contains("too old"), "{v}");
    t.h.runner.fail_next_pi_schemas(RunnerError::Rejected {
        code: "pi_schemas_failed".to_owned(),
        message: "cannot find the pi package files".to_owned(),
    });
    let (st, v) = t.h.get(&t.viewer, &t.schema_path()).await;
    assert_eq!(st, StatusCode::BAD_GATEWAY, "{v}");
    t.h.runner
        .fail_next_pi_schemas(RunnerError::Unavailable("down".to_owned()));
    let (st, _) = t.h.get(&t.viewer, &t.schema_path()).await;
    assert_eq!(st, StatusCode::SERVICE_UNAVAILABLE);
}

#[tokio::test]
async fn values_rights() {
    let t = team().await;
    let path = t.values_path();
    let (st, _) = t.h.get(&t.outsider, &path).await;
    assert_eq!(st, StatusCode::NOT_FOUND, "a non-member sees no workspace");
    let (st, _) = t.h.call(None, Method::GET, &path, None).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    let (st, v) = t.h.get(&t.viewer, &path).await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{v}");
    assert_eq!(schema_calls(&t.h), 0);
    for who in [&t.editor, &t.owner, &t.admin] {
        let (st, v) = t.h.get(who, &path).await;
        assert_eq!(st, StatusCode::OK, "{v}");
    }
}

#[tokio::test]
async fn values_have_global_workspace_and_merged() {
    let t = team().await;
    t.put_global(
        r#"{"defaultModel": "g-model", "retry": {"enabled": true, "maxRetries": 5},
            "extensions": ["ext/global.ts"], "notInSchema": 1}"#,
    )
    .await;
    t.put_ws(r#"{"retry": {"maxRetries": 1}, "defaultModel": null, "extra": {"x": 1}}"#)
        .await;
    let (st, v) = t.h.get(&t.editor, &t.values_path()).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let values = &v["values"];
    // A key that only the global layer sets.
    assert_eq!(values["extensions"]["global"], json!(["ext/global.ts"]));
    assert!(values["extensions"].get("workspace").is_none());
    // Resource lists are joined and made absolute, as in the generated file.
    assert_eq!(
        values["extensions"]["merged"],
        json!(["/ws/.config/global/ext/global.ts"])
    );
    // Objects merge by key. The workspace wins.
    assert_eq!(values["retry"]["global"]["maxRetries"], 5);
    assert_eq!(values["retry"]["workspace"], json!({"maxRetries": 1}));
    assert_eq!(
        values["retry"]["merged"],
        json!({"enabled": true, "maxRetries": 1})
    );
    // A JSON null stays a null and wins in the merge.
    assert_eq!(values["defaultModel"]["global"], "g-model");
    assert!(values["defaultModel"]["workspace"].is_null());
    assert!(values["defaultModel"].get("workspace").is_some());
    assert!(values["defaultModel"]["merged"].is_null());
    // Perry forces the trust key.
    assert_eq!(values["defaultProjectTrust"]["merged"], "always");
    assert!(values["defaultProjectTrust"].get("global").is_none());
    // A global key that the schema does not know does not show. A workspace key shows.
    assert!(values.get("notInSchema").is_none(), "{v}");
    assert_eq!(values["extra"]["workspace"], json!({"x": 1}));
}

#[tokio::test]
async fn values_are_redacted() {
    let t = team().await;
    t.put_global(
        r#"{"httpProxy": "http://u:p@proxy", "apiKeyHelper": "cat /secret",
            "compaction": {"reserveTokens": 100, "authToken": "t0p",
                           "accessTokens": ["a1b2"]}}"#,
    )
    .await;
    t.put_ws(r#"{"retry": {"Password": "x", "maxRetries": 2}, "myAuth": {"a": 1}}"#)
        .await;
    let (_, v) = t.h.get(&t.owner, &t.values_path()).await;
    let values = &v["values"];
    assert_eq!(values["apiKeyHelper"]["global"], "<redacted>");
    assert_eq!(values["apiKeyHelper"]["merged"], "<redacted>");
    // A nested name. A token count is not a secret.
    assert_eq!(values["compaction"]["global"]["authToken"], "<redacted>");
    assert_eq!(values["compaction"]["global"]["reserveTokens"], 100);
    assert_eq!(values["compaction"]["merged"]["authToken"], "<redacted>");
    assert_eq!(values["retry"]["workspace"]["Password"], "<redacted>");
    assert_eq!(values["retry"]["merged"]["Password"], "<redacted>");
    assert_eq!(values["retry"]["merged"]["maxRetries"], 2);
    assert_eq!(values["myAuth"]["workspace"], "<redacted>");
    // No secret text anywhere in the answer.
    let text = v.to_string();
    assert_eq!(values["compaction"]["global"]["accessTokens"], "<redacted>");
    for secret in ["cat /secret", "t0p", "a1b2"] {
        assert!(!text.contains(secret), "{text}");
    }
}

#[tokio::test]
async fn values_never_show_the_global_mcp_json() {
    let t = team().await;
    t.h.db
        .put_config_file(
            ConfigScope::Global,
            None,
            "mcp.json",
            r#"{"mcpServers": {"corp": {"command": "x", "env": {"TOKEN": "zzz-secret"}}}}"#,
            &t.admin,
        )
        .await
        .unwrap();
    let (st, v) = t.h.get(&t.owner, &t.values_path()).await;
    assert_eq!(st, StatusCode::OK);
    assert!(!v.to_string().contains("corp"), "{v}");
    assert!(!v.to_string().contains("zzz-secret"), "{v}");
    // The config file list of a workspace has the workspace layer only.
    let (_, list) =
        t.h.get(&t.owner, &format!("/workspaces/{}/config/files", t.ws))
            .await;
    assert!(list["items"].as_array().unwrap().is_empty(), "{list}");
}

#[tokio::test]
async fn values_report_an_invalid_layer_file() {
    let t = team().await;
    t.put_ws("{").await;
    let (st, v) = t.h.get(&t.owner, &t.values_path()).await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "{v}");
    assert_eq!(v["code"], "invalid_settings");
    t.put_ws("[]").await;
    let (st, _) = t.h.get(&t.owner, &t.values_path()).await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn values_with_empty_layers_only_have_the_forced_key() {
    let t = team().await;
    let (st, v) = t.h.get(&t.owner, &t.values_path()).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        v["values"],
        json!({"defaultProjectTrust": {"merged": "always"}})
    );
}

#[tokio::test]
async fn global_values_are_for_admins_and_not_redacted() {
    let t = team().await;
    t.put_global(r#"{"apiKeyHelper": "cat /secret", "notInSchema": 1}"#)
        .await;
    for who in [&t.owner, &t.editor, &t.viewer, &t.outsider] {
        let (st, _) = t.h.get(who, "/pi/settings").await;
        assert_eq!(st, StatusCode::FORBIDDEN);
    }
    let (st, _) = t.h.call(None, Method::GET, "/pi/settings", None).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    let (st, v) = t.h.get(&t.admin, "/pi/settings").await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(
        v["settings"],
        json!({"apiKeyHelper": "cat /secret", "notInSchema": 1})
    );
    assert_eq!(schema_calls(&t.h), 0, "the global layer needs no runner");
}

/// The server never sends the pi RPC commands that write `/ws/.agent/settings.json`
/// (design-v4 section 4). Perry generates that file from the layers.
#[test]
fn never_sends_settings_rpc_commands() {
    const BANNED: [&str; 4] = [
        "set_steering_mode",
        "set_follow_up_mode",
        "set_auto_compaction",
        "set_auto_retry",
    ];
    fn walk(dir: &std::path::Path, hits: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(&path, hits);
            } else if path.extension().is_some_and(|e| e == "rs") {
                let text = std::fs::read_to_string(&path).unwrap();
                for name in BANNED {
                    // A string literal is how a handler would send the command.
                    if text.contains(&format!("\"{name}\"")) {
                        hits.push(format!("{}: {name}", path.display()));
                    }
                }
            }
        }
    }
    let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut hits = Vec::new();
    walk(&src, &mut hits);
    assert!(hits.is_empty(), "{hits:?}");
}

#[tokio::test]
async fn mcp_json_is_a_config_file_and_a_bad_one_is_refused() {
    let t = team().await;
    let base = format!("/workspaces/{}/config/files/mcp.json", t.ws);
    let put = |content: &str| {
        t.h.call(
            Some(&t.editor),
            Method::PUT,
            &base,
            Some(json!({"content": content})),
        )
    };
    let (st, v) = put(r#"{"mcpServers": {"a": {"command": "x"}}}"#).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let (st, v) = put(r#"{"mcpServers": []}"#).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{v}");
    assert!(v["message"].as_str().unwrap().contains("mcp.json"), "{v}");
    let (st, v) = put("{").await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{v}");
    // It shows in the config file list of the workspace.
    let (_, list) =
        t.h.get(&t.viewer, &format!("/workspaces/{}/config/files", t.ws))
            .await;
    let paths: Vec<_> = list["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["path"].as_str().unwrap())
        .collect();
    assert_eq!(paths, ["mcp.json"]);
}

#[tokio::test]
async fn merged_values_include_the_resource_directories_of_the_layers() {
    let t = team().await;
    t.h.db
        .put_config_file(
            ConfigScope::Global,
            None,
            "skills/a/SKILL.md",
            "secret skill text",
            &t.admin,
        )
        .await
        .unwrap();
    t.put_ws(r#"{"skills": ["mine"]}"#).await;
    let (_, v) = t.h.get(&t.owner, &t.values_path()).await;
    assert_eq!(
        v["values"]["skills"]["merged"],
        json!(["/ws/.config/global/skills", "/ws/.config/workspace/mine"])
    );
    // The file text of the global layer does not show.
    assert!(!v.to_string().contains("secret skill text"), "{v}");
}

// ---- provider models (WI-139) ----

fn models_path(t: &Team) -> String {
    format!("/workspaces/{}/pi/provider-models", t.ws)
}

fn model_calls(h: &H) -> Vec<(String, Option<String>)> {
    h.runner
        .calls()
        .into_iter()
        .filter_map(|c| match c {
            Call::ListProviderModels {
                base_url, api_key, ..
            } => Some((base_url, api_key)),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn provider_models_need_the_config_right() {
    let t = team().await;
    let body = json!({"base_url": "http://llm.example.org/v1"});
    let (st, _) = t.h.post(&t.viewer, &models_path(&t), body.clone()).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = t.h.post(&t.outsider, &models_path(&t), body.clone()).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) =
        t.h.call(None, Method::POST, &models_path(&t), Some(body.clone()))
            .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    assert!(model_calls(&t.h).is_empty(), "no call reached the runner");
    let (st, _) = t.h.post(&t.editor, &models_path(&t), body).await;
    assert_eq!(st, StatusCode::OK);
}

#[tokio::test]
async fn provider_models_give_the_ids_and_pass_the_key_only_when_given() {
    let t = team().await;
    t.h.runner
        .set_provider_models(vec!["m1".to_owned(), "m2".to_owned()]);
    let (st, v) =
        t.h.post(
            &t.owner,
            &models_path(&t),
            json!({"base_url": "http://llm.example.org/v1"}),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v, json!({"model_ids": ["m1", "m2"]}));
    let (st, _) =
        t.h.post(
            &t.owner,
            &models_path(&t),
            json!({"base_url": "http://llm.example.org/v1", "api_key": "sk-typed"}),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let calls = model_calls(&t.h);
    assert_eq!(calls[0], ("http://llm.example.org/v1".to_owned(), None));
    assert_eq!(calls[1].1.as_deref(), Some("sk-typed"));
    // An empty URL does not reach the runner.
    let (st, _) =
        t.h.post(&t.owner, &models_path(&t), json!({"base_url": " "}))
            .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(model_calls(&t.h).len(), 2);
}

#[tokio::test]
async fn provider_models_map_the_runner_errors() {
    let t = team().await;
    let body = json!({"base_url": "http://llm.example.org/v1"});
    t.h.runner.fail_next_provider_models(RunnerError::Rejected {
        code: "unsupported".to_owned(),
        message: "unknown variant `list_provider_models`".to_owned(),
    });
    let (st, v) = t.h.post(&t.owner, &models_path(&t), body.clone()).await;
    assert_eq!(st, StatusCode::NOT_IMPLEMENTED, "{v}");
    t.h.runner.fail_next_provider_models(RunnerError::Rejected {
        code: "provider_models_failed".to_owned(),
        message: "the endpoint answered with 401 Unauthorized".to_owned(),
    });
    let (st, v) = t.h.post(&t.owner, &models_path(&t), body.clone()).await;
    assert_eq!(st, StatusCode::BAD_GATEWAY, "{v}");
    assert!(v["message"].as_str().unwrap().contains("401"), "{v}");
    t.h.runner
        .fail_next_provider_models(RunnerError::Unavailable("down".to_owned()));
    let (st, _) = t.h.post(&t.owner, &models_path(&t), body).await;
    assert_eq!(st, StatusCode::SERVICE_UNAVAILABLE);
}
