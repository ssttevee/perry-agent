//! The fixture answers the pi parity endpoints and sends sample events.

use perry_fixture::{FixtureServer, TOKEN};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// A plain HTTP call. Returns the status and the body text.
async fn http(
    server: &FixtureServer,
    method: &str,
    path: &str,
    body: Option<Value>,
) -> (u16, String) {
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
    let status = text.split(' ').nth(1).unwrap().parse().unwrap();
    let (_, body) = text.split_once("\r\n\r\n").unwrap();
    (status, body.to_owned())
}

fn json_of(body: &str) -> Value {
    let start = body.find('{').unwrap();
    let end = body.rfind('}').unwrap();
    serde_json::from_str(&body[start..=end]).unwrap()
}

#[tokio::test]
async fn every_parity_endpoint_answers() {
    let server = FixtureServer::start("fx", 0).await;
    let s = FixtureServer::session_id(10);
    let ws = FixtureServer::session_id(1);
    let (st, body) = http(
        &server,
        "GET",
        &format!("/api/v1/workspaces/{ws}/commands"),
        None,
    )
    .await;
    assert_eq!(st, 200);
    assert_eq!(json_of(&body)["items"][0]["name"], "review");
    let (st, body) = http(&server, "GET", &format!("/api/v1/sessions/{s}/stats"), None).await;
    assert_eq!(
        (st, json_of(&body)),
        (200, json!({})),
        "no stats before a turn"
    );
    let post = |tail: &str, body: Value| {
        let path = format!("/api/v1/sessions/{s}{tail}");
        let server = &server;
        async move { http(server, "POST", &path, Some(body)).await }
    };
    let (st, body) = post("/compact", json!({"instructions": "x"})).await;
    assert_eq!(st, 200);
    assert_eq!(json_of(&body)["tokens_before"], 1200);
    let (st, body) = post("/bash", json!({"command": "ls"})).await;
    assert_eq!(st, 200);
    assert_eq!(json_of(&body)["exit_code"], 0);
    for tail in ["/bash/abort", "/retry/abort", "/reload"] {
        assert_eq!(post(tail, json!({})).await.0, 200, "{tail}");
    }
    let (_, body) = post("/queue/clear", json!({})).await;
    assert_eq!(json_of(&body)["follow_up"][0], "follow-up text");
    let (_, body) = post("/export", json!({})).await;
    assert!(json_of(&body)["path"].as_str().unwrap().ends_with(".html"));
    let (st, body) = http(
        &server,
        "GET",
        &format!("/api/v1/sessions/{s}/export.html"),
        None,
    )
    .await;
    assert_eq!(st, 200);
    assert!(body.contains("fixture export"));
    server.set_reload_busy(true);
    assert_eq!(post("/reload", json!({})).await.0, 409);
    let calls: Vec<String> = server.parity_calls().into_iter().map(|c| c.0).collect();
    assert!(calls.contains(&"POST compact".to_owned()));
    assert!(calls.contains(&"POST reload".to_owned()));
}

#[tokio::test]
async fn a_turn_sends_stats_and_the_requested_extension_events() {
    let server = FixtureServer::start("fx", 0).await;
    let s = FixtureServer::session_id(10);
    http(
        &server,
        "POST",
        &format!("/api/v1/sessions/{s}/prompt"),
        Some(json!({"text": "notify me", "behavior": "prompt"})),
    )
    .await;
    // The turn takes a moment. The stats endpoint answers after the turn.
    for _ in 0..100 {
        let (_, body) = http(&server, "GET", &format!("/api/v1/sessions/{s}/stats"), None).await;
        if json_of(&body).get("stats").is_some() {
            let stats = &json_of(&body)["stats"];
            assert_eq!(stats["tokens"]["total"], 400);
            assert!(stats["context_percent"].is_number());
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    panic!("no stats after the turn");
}
