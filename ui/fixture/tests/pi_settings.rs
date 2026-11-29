//! The pi settings routes of the fixture (WI-057).

use perry_fixture::{FixtureServer, TOKEN};
use serde_json::{Value, json};

async fn get(fx: &FixtureServer, path: &str) -> (u16, Value) {
    let resp = reqwest::Client::new()
        .get(format!("{}/api/v1{path}", fx.url()))
        .bearer_auth(TOKEN)
        .send()
        .await
        .unwrap();
    let status = resp.status().as_u16();
    let text = resp.text().await.unwrap();
    (status, serde_json::from_str(&text).unwrap_or(Value::Null))
}

fn ws() -> String {
    // The fixture workspace has the ID number 1.
    format!("/workspaces/{}", FixtureServer::session_id(1))
}

#[tokio::test]
async fn the_schema_is_the_real_pi_schema_with_notes() {
    let fx = FixtureServer::start("pi", 0).await;
    let (st, v) = get(&fx, &format!("{}/pi/settings-schema", ws())).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["pi_version"], "1.7.0");
    assert_eq!(
        v["schema"]["$schema"],
        "https://json-schema.org/draft/2020-12/schema"
    );
    let props = v["schema"]["properties"].as_object().unwrap();
    assert!(props.contains_key("defaultThinkingLevel"));
    assert!(props.contains_key("compaction"));
    assert_eq!(v["perry"].as_object().unwrap().len(), props.len());
    assert_eq!(v["perry"]["defaultProjectTrust"]["forced"], "always");
    assert_eq!(v["perry"]["theme"]["hidden"], true);
    assert_eq!(v["perry"]["retry"]["group"], "Network and retries");
    assert_eq!(fx.pi_schema_requests(), 1);
    fx.set_pi_schema_unsupported(true);
    let (st, v) = get(&fx, &format!("{}/pi/settings-schema", ws())).await;
    assert_eq!(st, 501, "{v}");
}

#[tokio::test]
async fn values_follow_the_layers_and_the_role() {
    let fx = FixtureServer::start("pi", 0).await;
    fx.change_config_file(
        "global",
        "settings.json",
        r#"{"defaultModel": "g", "retry": {"maxRetries": 5}, "apiKeyHelper": "x", "other": 1}"#,
    );
    fx.change_config_file(
        "workspace",
        "settings.json",
        r#"{"retry": {"enabled": false}, "authToken": "t"}"#,
    );
    let path = format!("{}/pi/settings", ws());
    let (st, v) = get(&fx, &path).await;
    assert_eq!(st, 200, "{v}");
    let values = &v["values"];
    assert_eq!(
        values["defaultModel"],
        json!({"global": "g", "merged": "g"})
    );
    assert_eq!(
        values["retry"]["merged"],
        json!({"maxRetries": 5, "enabled": false})
    );
    assert_eq!(values["authToken"]["workspace"], "<redacted>");
    assert_eq!(values["defaultProjectTrust"]["merged"], "always");
    assert!(values.get("other").is_none());
    assert!(values.get("apiKeyHelper").is_none(), "not a schema key");
    // A viewer has no access.
    fx.set_role(Some("viewer"));
    let (st, _) = get(&fx, &path).await;
    assert_eq!(st, 403);
    fx.set_role(Some("editor"));
    assert_eq!(get(&fx, &path).await.0, 200);
}

#[tokio::test]
async fn global_values_are_for_admins() {
    let fx = FixtureServer::start("pi", 0).await;
    fx.change_config_file("global", "settings.json", r#"{"apiKeyHelper": "x"}"#);
    assert_eq!(get(&fx, "/pi/settings").await.0, 403);
    fx.set_admin(true);
    let (st, v) = get(&fx, "/pi/settings").await;
    assert_eq!(st, 200);
    assert_eq!(v["settings"], json!({"apiKeyHelper": "x"}));
}
