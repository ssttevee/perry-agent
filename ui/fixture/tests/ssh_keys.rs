//! The SSH key routes of the fixture (WI-165). All keys are synthetic.

use perry_fixture::{FixtureServer, TOKEN, TOKEN_SECOND};
use serde_json::{Value, json};

async fn http(
    server: &FixtureServer,
    token: &str,
    method: &str,
    path: &str,
    body: Value,
) -> (u16, Option<String>, Value) {
    let method = reqwest::Method::from_bytes(method.as_bytes()).unwrap();
    let response = reqwest::Client::new()
        .request(method, format!("http://{}{path}", server.addr))
        .bearer_auth(token)
        .json(&body)
        .send()
        .await
        .unwrap();
    let status = response.status().as_u16();
    let sync = response
        .headers()
        .get("x-perry-sync")
        .map(|v| v.to_str().unwrap().to_owned());
    (status, sync, response.json().await.unwrap_or(Value::Null))
}

const KEY: &str = "-----BEGIN OPENSSH PRIVATE KEY-----\nAAAAtestonly\n";

#[tokio::test]
async fn each_user_has_own_keys_and_no_answer_has_a_secret() {
    let server = FixtureServer::start("A", 0).await;
    let base = "/api/v1/users/me/ssh-keys";
    let (status, sync, made) = http(
        &server,
        TOKEN,
        "POST",
        &format!("{base}/generate"),
        json!({"name": "mine", "passphrase": "test-pass-phrase"}),
    )
    .await;
    assert_eq!(status, 201);
    assert_eq!(sync, None, "a user key has no sync header");
    assert_eq!(made["scope"], "user");
    assert_eq!(made["has_passphrase"], true);
    assert!(!made.to_string().contains("test-pass-phrase"));
    let (_, _, imported) = http(
        &server,
        TOKEN,
        "POST",
        &format!("{base}/import"),
        json!({"name": "imp", "private_key": KEY}),
    )
    .await;
    assert!(!imported.to_string().contains("AAAAtestonly"));
    // The second user sees none of them.
    let (_, _, list) = http(&server, TOKEN_SECOND, "GET", base, Value::Null).await;
    assert_eq!(list["items"], json!([]));
    let (_, _, list) = http(&server, TOKEN, "GET", base, Value::Null).await;
    assert_eq!(list["items"].as_array().unwrap().len(), 2);
    // A name that exists gives 409, a bad key 400 without the key.
    let (status, _, _) = http(
        &server,
        TOKEN,
        "POST",
        &format!("{base}/generate"),
        json!({"name": "mine"}),
    )
    .await;
    assert_eq!(status, 409);
    let (status, _, body) = http(
        &server,
        TOKEN,
        "POST",
        &format!("{base}/import"),
        json!({"name": "x", "private_key": "-----BEGIN RSA PRIVATE KEY-----\nAAAAtestonly"}),
    )
    .await;
    assert_eq!(status, 400);
    assert!(!body.to_string().contains("AAAAtestonly"));
    // Delete, and a second delete gives 404.
    let (status, _, _) = http(
        &server,
        TOKEN,
        "DELETE",
        &format!("{base}/mine"),
        Value::Null,
    )
    .await;
    assert_eq!(status, 204);
    let (status, _, _) = http(
        &server,
        TOKEN,
        "DELETE",
        &format!("{base}/mine"),
        Value::Null,
    )
    .await;
    assert_eq!(status, 404);
}

#[tokio::test]
async fn the_instance_and_workspace_levels_check_the_rights_and_set_the_sync_header() {
    let server = FixtureServer::start("A", 0).await;
    let global = "/api/v1/config/global/ssh-keys";
    let ws = format!(
        "/api/v1/workspaces/{}/ssh-keys",
        FixtureServer::workspace_id(1)
    );
    // Not an admin: read yes, write no.
    let (status, _, _) = http(&server, TOKEN, "GET", global, Value::Null).await;
    assert_eq!(status, 200);
    let (status, _, _) = http(
        &server,
        TOKEN,
        "POST",
        &format!("{global}/generate"),
        json!({"name": "g"}),
    )
    .await;
    assert_eq!(status, 403);
    // An owner writes the workspace level.
    server.set_sync_pending(true);
    let (status, sync, _) = http(
        &server,
        TOKEN,
        "POST",
        &format!("{ws}/generate"),
        json!({"name": "w"}),
    )
    .await;
    assert_eq!((status, sync.as_deref()), (201, Some("pending")));
    // A viewer reads and cannot write.
    server.set_role(Some("viewer"));
    let (status, _, list) = http(&server, TOKEN, "GET", &ws, Value::Null).await;
    assert_eq!(status, 200);
    assert_eq!(list["items"].as_array().unwrap().len(), 1);
    let (status, _, _) = http(&server, TOKEN, "DELETE", &format!("{ws}/w"), Value::Null).await;
    assert_eq!(status, 403);
    // An admin writes the instance level.
    server.set_admin(true);
    server.set_sync_pending(false);
    let (status, sync, _) = http(
        &server,
        TOKEN,
        "POST",
        &format!("{global}/generate"),
        json!({"name": "g"}),
    )
    .await;
    assert_eq!((status, sync.as_deref()), (201, Some("ok")));
    // Another workspace is not found.
    let (status, _, _) = http(
        &server,
        TOKEN,
        "GET",
        "/api/v1/workspaces/0190b000-0000-7000-8000-0000000000ff/ssh-keys",
        Value::Null,
    )
    .await;
    assert_eq!(status, 404);
}

#[tokio::test]
async fn a_level_has_at_most_32_keys() {
    let server = FixtureServer::start("A", 0).await;
    let base = "/api/v1/users/me/ssh-keys";
    for i in 0..32 {
        let (status, _, _) = http(
            &server,
            TOKEN,
            "POST",
            &format!("{base}/generate"),
            json!({"name": format!("k{i}")}),
        )
        .await;
        assert_eq!(status, 201);
    }
    let (status, _, body) = http(
        &server,
        TOKEN,
        "POST",
        &format!("{base}/generate"),
        json!({"name": "one-more"}),
    )
    .await;
    assert_eq!((status, body["code"].as_str()), (409, Some("limit")));
}
