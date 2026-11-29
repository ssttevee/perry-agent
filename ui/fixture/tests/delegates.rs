//! The fixture has delegates: a prompt with the word `delegate` makes a fake `delegate` tool
//! call and a child session. The calls use plain HTTP, so the test needs no client library.

use perry_fixture::{FixtureServer, TOKEN};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

async fn http(server: &FixtureServer, method: &str, path: &str, body: Option<Value>) -> Value {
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
    let (_, body) = text.split_once("\r\n\r\n").unwrap();
    // The body can be chunked. Take the JSON between the first `{` and the last `}`.
    let start = body.find('{').unwrap();
    let end = body.rfind('}').unwrap();
    serde_json::from_str(&body[start..=end]).unwrap()
}

#[tokio::test]
async fn a_delegate_prompt_makes_a_tool_call_and_a_child_session() {
    let server = FixtureServer::start("fx", 0).await;
    let parent = FixtureServer::session_id(10);
    let ws = FixtureServer::session_id(1);
    let _ = http(
        &server,
        "POST",
        &format!("/api/v1/sessions/{parent}/prompt"),
        Some(json!({"text": "please delegate this", "behavior": "prompt"})),
    )
    .await;

    // The child session appears, and the turn ends.
    let mut children = Value::Null;
    for _ in 0..100 {
        children = http(
            &server,
            "GET",
            &format!("/api/v1/sessions/{parent}/delegates"),
            None,
        )
        .await;
        if children["items"][0]["status"] == "idle" {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    let child = &children["items"][0];
    assert_eq!(child["trigger"], "delegate", "{children}");
    assert_eq!(child["parent_session_id"], json!(parent));
    assert_eq!(child["status"], "idle");
    assert!(child["worktree"].is_null());

    // The lists of the workspace leave it out unless asked, like the real server.
    let top = http(
        &server,
        "GET",
        &format!("/api/v1/workspaces/{ws}/sessions"),
        None,
    )
    .await;
    assert_eq!(top["items"].as_array().unwrap().len(), 3);
    let all = http(
        &server,
        "GET",
        &format!("/api/v1/workspaces/{ws}/sessions?include_delegates=true"),
        None,
    )
    .await;
    assert_eq!(all["items"].as_array().unwrap().len(), 4);
    let of = http(
        &server,
        "GET",
        &format!("/api/v1/workspaces/{ws}/sessions?parent={parent}"),
        None,
    )
    .await;
    assert_eq!(of["items"].as_array().unwrap().len(), 1);

    // The child has a transcript.
    let child_id = child["id"].as_str().unwrap();
    let entries = http(
        &server,
        "GET",
        &format!("/api/v1/sessions/{child_id}/entries"),
        None,
    )
    .await;
    assert_eq!(entries["entries"].as_array().unwrap().len(), 2);
}
