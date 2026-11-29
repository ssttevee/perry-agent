//! The Files routes of the fixture.

use perry_fixture::{FixtureServer, TOKEN};
use serde_json::{Value, json};

async fn get(fx: &FixtureServer, path: &str, token: bool) -> (u16, Value) {
    let mut req = reqwest::Client::new().get(format!(
        "{}/api/v1/sessions/{}{path}",
        fx.url(),
        FixtureServer::session_id(10)
    ));
    if token {
        req = req.bearer_auth(TOKEN);
    }
    let resp = req.send().await.unwrap();
    let status = resp.status().as_u16();
    let text = resp.text().await.unwrap();
    (status, serde_json::from_str(&text).unwrap_or(Value::Null))
}

#[tokio::test]
async fn the_four_files_routes_answer_with_a_small_tree() {
    let fx = FixtureServer::start("files", 0).await;
    let (st, v) = get(&fx, "/files", true).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["truncated"], false);
    assert_eq!(
        v["items"][0],
        json!({"name": "src", "kind": "dir", "size": 96})
    );
    let (_, v) = get(&fx, "/files?path=src", true).await;
    assert_eq!(v["items"][1]["name"], "main.rs");

    let (_, v) = get(&fx, "/files/content?path=src/main.rs", true).await;
    assert!(v["text"].as_str().unwrap().contains("changed"));
    let (_, v) = get(&fx, "/files/content?path=logo.png", true).await;
    assert_eq!(v["binary"], true);
    let (_, v) = get(&fx, "/files/content?path=big.log", true).await;
    assert_eq!(v["too_large"], true);

    let (_, v) = get(&fx, "/changes", true).await;
    assert_eq!(v["items"].as_array().unwrap().len(), 1);
    assert_eq!(v["items"][0]["status"], "modified");
    let (_, v) = get(&fx, "/changes/diff?path=src/main.rs", true).await;
    assert!(
        v["diff"]
            .as_str()
            .unwrap()
            .contains("+    println!(\"changed\");")
    );
}

#[tokio::test]
async fn errors_follow_the_real_server() {
    let fx = FixtureServer::start("files-err", 0).await;
    let (st, v) = get(&fx, "/files/content?path=../x", true).await;
    assert_eq!((st, v["code"].as_str()), (400, Some("invalid_path")));
    let (st, v) = get(&fx, "/files/content?path=nope.rs", true).await;
    assert_eq!((st, v["code"].as_str()), (404, Some("not_found")));
    let (st, _) = get(&fx, "/files/content", true).await;
    assert_eq!(st, 400);
    let (st, _) = get(&fx, "/changes", false).await;
    assert_eq!(st, 401);
}
