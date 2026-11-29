//! The extension discovery routes of the fixture (WI-059).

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
    format!("/workspaces/{}", FixtureServer::session_id(1))
}

#[tokio::test]
async fn discovery_has_flags_a_schema_a_bundled_extension_and_the_layer_packages() {
    let fx = FixtureServer::start("ext", 0).await;
    fx.change_config_file(
        "workspace",
        "settings.json",
        r#"{"packages": ["/opt/ext/a", {"source": "npm:ok-b@1"}, "npm:missing@1"]}"#,
    );
    let (st, v) = get(&fx, &format!("{}/extensions", ws())).await;
    assert_eq!(st, 200, "{v}");
    let exts = v["extensions"].as_array().unwrap();
    assert_eq!(exts.len(), 3);
    assert_eq!(exts[0]["flags"][0]["type"], "boolean");
    assert_eq!(exts[0]["flags"][1]["type"], "string");
    assert_eq!(exts[1]["settings"]["key"], "perryOptionsExample");
    assert_eq!(exts[2]["bundled"], true);
    let installed: Vec<_> = v["packages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| {
            (
                p["source"].as_str().unwrap(),
                p["installed"].as_bool().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        installed,
        [
            ("/opt/ext/a", true),
            ("npm:ok-b@1", true),
            ("npm:missing@1", false)
        ]
    );
    assert_eq!(fx.extension_requests(), 1);
}

#[tokio::test]
async fn an_old_runner_and_a_failed_discovery() {
    let fx = FixtureServer::start("ext", 0).await;
    fx.set_extensions_unsupported(true);
    let (st, v) = get(&fx, &format!("{}/extensions", ws())).await;
    assert_eq!(st, 501, "{v}");
    assert_eq!(v["code"], "runner_outdated");
    fx.set_extensions_unsupported(false);
    fx.set_extensions_failure(Some("did not end in 20 s"));
    let (st, v) = get(&fx, &format!("{}/extensions", ws())).await;
    assert_eq!(st, 200);
    assert_eq!(v["errors"][0]["message"], "did not end in 20 s");
    assert_eq!(v["extensions"], json!([]));
}

#[tokio::test]
async fn the_global_view_needs_an_admin_and_a_workspace() {
    let fx = FixtureServer::start("ext", 0).await;
    let path = format!("/extensions?workspace={}", FixtureServer::session_id(1));
    fx.set_admin(false);
    let (st, _) = get(&fx, &path).await;
    assert_eq!(st, 403);
    fx.set_admin(true);
    let (st, _) = get(&fx, "/extensions").await;
    assert_eq!(st, 400);
    let (st, v) = get(&fx, &path).await;
    assert_eq!(st, 200, "{v}");
}
