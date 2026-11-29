//! Merge back in the fixture: the endpoints follow the rules of the server. The calls use plain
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

#[tokio::test]
async fn merge_back_cancel_and_the_409_for_steer() {
    let server = FixtureServer::start("fx", 0).await;
    let parent = FixtureServer::session_id(10).to_string();
    let (st, side) = http(
        &server,
        "POST",
        &format!("/api/v1/sessions/{parent}/side-chats"),
        Some(json!({})),
    )
    .await;
    assert_eq!(st, 201, "{side}");
    let side = side["id"].as_str().unwrap().to_owned();
    // A main session cannot merge back.
    let (st, _) = http(
        &server,
        "POST",
        &format!("/api/v1/sessions/{parent}/merge-back"),
        Some(json!({})),
    )
    .await;
    assert_eq!(st, 409);

    // The side chat has no finished turn yet: 409. After one turn the merge works.
    let (st, early) = http(
        &server,
        "POST",
        &format!("/api/v1/sessions/{side}/merge-back"),
        Some(json!({})),
    )
    .await;
    assert_eq!(st, 409);
    assert!(
        early["message"]
            .as_str()
            .unwrap()
            .contains("Complete a turn")
    );
    let (st, _) = http(
        &server,
        "POST",
        &format!("/api/v1/sessions/{side}/prompt"),
        Some(json!({"text": "hello"})),
    )
    .await;
    assert!(st < 300);
    for _ in 0..200 {
        let (_, now) = http(&server, "GET", &format!("/api/v1/sessions/{side}"), None).await;
        if now["status"] == "idle" && now["last_run_ended_at"].is_string() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let (st, merged) = http(
        &server,
        "POST",
        &format!("/api/v1/sessions/{side}/merge-back"),
        Some(json!({})),
    )
    .await;
    assert_eq!(st, 200, "{merged}");
    assert_eq!(merged["id"], json!(parent));
    assert_eq!(merged["pending_merge"]["side_chat_id"], json!(side));
    // The first prompt gave the side chat its title.
    assert_eq!(merged["pending_merge"]["title"], "hello");

    // Steer and follow-up get 409. A cancel removes the merge. A second cancel is 404.
    let (st, _) = http(
        &server,
        "POST",
        &format!("/api/v1/sessions/{parent}/prompt"),
        Some(json!({"text": "x", "behavior": "steer"})),
    )
    .await;
    assert_eq!(st, 409);
    let (st, cancelled) = http(
        &server,
        "DELETE",
        &format!("/api/v1/sessions/{parent}/pending-merge"),
        None,
    )
    .await;
    assert_eq!(st, 200);
    assert!(cancelled["pending_merge"].is_null());
    let (st, _) = http(
        &server,
        "DELETE",
        &format!("/api/v1/sessions/{parent}/pending-merge"),
        None,
    )
    .await;
    assert_eq!(st, 404);

    // A normal prompt delivers the merge: the pending merge is gone afterwards.
    let (st, _) = http(
        &server,
        "POST",
        &format!("/api/v1/sessions/{side}/merge-back"),
        Some(json!({})),
    )
    .await;
    assert_eq!(st, 200);
    let (st, _) = http(
        &server,
        "POST",
        &format!("/api/v1/sessions/{parent}/prompt"),
        Some(json!({"text": "go", "behavior": "prompt"})),
    )
    .await;
    assert_eq!(st, 200);
    let (st, _) = http(
        &server,
        "DELETE",
        &format!("/api/v1/sessions/{parent}/pending-merge"),
        None,
    )
    .await;
    assert_eq!(st, 404, "the merge was delivered with the prompt");
}
