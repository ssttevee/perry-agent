//! Thread links in the fixture: the prompt follows the rules of the server. The calls use plain
//! HTTP, so the test needs no client library.

use perry_fixture::{FixtureServer, TOKEN};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

async fn http(
    server: &FixtureServer,
    method: &str,
    path: &str,
    body: Option<Value>,
) -> (u16, Value) {
    let mut stream = tokio::net::TcpStream::connect(server.addr).await.unwrap();
    let body = body.map(|b| b.to_string()).unwrap_or_default();
    let request = format!(
        "{method} {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\nAuthorization: Bearer {TOKEN}\r\n\
         Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).await.unwrap();
    let text = String::from_utf8(raw).unwrap();
    let (head, body) = text.split_once("\r\n\r\n").unwrap();
    let status = head.split(' ').nth(1).unwrap().parse().unwrap();
    let json = match (body.find('{'), body.rfind('}')) {
        (Some(a), Some(b)) => serde_json::from_str(&body[a..=b]).unwrap_or(Value::Null),
        _ => Value::Null,
    };
    (status, json)
}

/// The session in the list of its workspace (the fixture has no route for one session).
async fn session_row(server: &FixtureServer, id: &str) -> Value {
    let ws = FixtureServer::session_id(1);
    let (st, list) = http(
        server,
        "GET",
        &format!("/api/v1/workspaces/{ws}/sessions"),
        None,
    )
    .await;
    assert_eq!(st, 200, "{list}");
    list["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == id)
        .cloned()
        .unwrap_or_else(|| panic!("no session {id} in {list}"))
}

#[tokio::test]
async fn a_prompt_with_links_follows_the_rules_and_the_session_gets_its_links() {
    let server = FixtureServer::start("fx", 0).await;
    let a = FixtureServer::session_id(10).to_string();
    let b = FixtureServer::session_id(11).to_string();
    let prompt = |body: Value| {
        let (server, path) = (&server, format!("/api/v1/sessions/{b}/prompt"));
        async move { http(server, "POST", &path, Some(body)).await }
    };
    // Itself, steer, an unknown thread: refused. Nothing is stored.
    let (st, _) = prompt(json!({"text": "x", "behavior": "prompt", "links": [b]})).await;
    assert_eq!(st, 400);
    let (st, _) = prompt(json!({"text": "x", "behavior": "steer", "links": [a]})).await;
    assert_eq!(st, 400);
    let unknown = FixtureServer::session_id(999).to_string();
    let (st, _) = prompt(json!({"text": "x", "behavior": "prompt", "links": [unknown]})).await;
    assert_eq!(st, 404);
    let row = session_row(&server, &b).await;
    assert!(row["links"].is_null());

    // A good link: the session has it, with a higher rev. A duplicate does not repeat it.
    let rev = row["rev"].as_u64().unwrap_or(0);
    let (st, _) = prompt(json!({"text": "see", "behavior": "prompt", "links": [a, a]})).await;
    assert_eq!(st, 200);
    let row = session_row(&server, &b).await;
    assert_eq!(row["links"].as_array().unwrap().len(), 1);
    assert_eq!(row["links"][0]["id"], json!(a));
    assert!(row["rev"].as_u64().unwrap() > rev);
}
