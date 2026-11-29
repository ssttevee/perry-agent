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

#[tokio::test]
async fn a_side_chat_forks_the_transcript_and_the_children_list_has_both_kinds() {
    let server = FixtureServer::start("fx", 0).await;
    let parent = FixtureServer::session_id(10);
    let ws = FixtureServer::session_id(1);
    let before = http(
        &server,
        "GET",
        &format!("/api/v1/sessions/{parent}/entries"),
        None,
    )
    .await;
    let parent_entries = before["entries"].as_array().unwrap().len();
    assert!(parent_entries > 0, "the fixture parent has a transcript");

    // A side chat starts with a copy of the transcript. It is a child, not a top-level session.
    let side = http(
        &server,
        "POST",
        &format!("/api/v1/sessions/{parent}/side-chats"),
        Some(json!({"client_request_id": "r1"})),
    )
    .await;
    assert_eq!(side["trigger"], "side_chat");
    assert_eq!(side["parent_session_id"], json!(parent));
    assert!(side["worktree"].is_null());
    let side_id = side["id"].as_str().unwrap().to_owned();
    // The title is "Side chat N". The first prompt renames it to its first 48 characters.
    assert_eq!(side["title"], "Side chat 1");
    http(
        &server,
        "POST",
        &format!("/api/v1/sessions/{side_id}/prompt"),
        Some(json!({"text": format!("  what changed\nin the   parent? {}", "z".repeat(60))})),
    )
    .await;
    let children = http(
        &server,
        "GET",
        &format!("/api/v1/sessions/{parent}/children"),
        None,
    )
    .await;
    let renamed = children["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == side_id.as_str())
        .unwrap();
    let title = renamed["title"].as_str().unwrap();
    assert_eq!(title.chars().count(), 48);
    assert!(
        title.starts_with("what changed in the parent? zzzz"),
        "{title}"
    );
    let copy = http(
        &server,
        "GET",
        &format!("/api/v1/sessions/{side_id}/entries"),
        None,
    )
    .await;
    assert_eq!(copy["entries"], before["entries"]);
    // A repeat with the same id returns the same side chat.
    let again = http(
        &server,
        "POST",
        &format!("/api/v1/sessions/{parent}/side-chats"),
        Some(json!({"client_request_id": "r1"})),
    )
    .await;
    assert_eq!(again["id"], side["id"]);
    // A side chat has no side chat.
    let nested = http(
        &server,
        "POST",
        &format!("/api/v1/sessions/{side_id}/side-chats"),
        Some(json!({})),
    )
    .await;
    assert_eq!(nested["code"], "conflict", "{nested}");

    // The parent counts it. The delegates list does not have it. The children list does.
    let p = http(
        &server,
        "GET",
        &format!("/api/v1/workspaces/{ws}/sessions"),
        None,
    )
    .await;
    let parent_row = p["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == json!(parent))
        .unwrap();
    assert_eq!(parent_row["child_count"], 1);
    assert_eq!(p["items"].as_array().unwrap().len(), 3);
    let d = http(
        &server,
        "GET",
        &format!("/api/v1/sessions/{parent}/delegates"),
        None,
    )
    .await;
    assert_eq!(d["items"].as_array().unwrap().len(), 0);
    let c = http(
        &server,
        "GET",
        &format!("/api/v1/sessions/{parent}/children"),
        None,
    )
    .await;
    assert_eq!(c["items"].as_array().unwrap().len(), 1);

    // Archive of the side chat lowers the count. The parent archive cascades. A child does not
    // come back under an archived parent.
    http(
        &server,
        "PATCH",
        &format!("/api/v1/sessions/{side_id}"),
        Some(json!({"archived": true})),
    )
    .await;
    let c = http(
        &server,
        "GET",
        &format!("/api/v1/sessions/{parent}/children?archived=true"),
        None,
    )
    .await;
    assert_eq!(c["items"].as_array().unwrap().len(), 1);
    http(
        &server,
        "PATCH",
        &format!("/api/v1/sessions/{side_id}"),
        Some(json!({"archived": false})),
    )
    .await;
    http(
        &server,
        "PATCH",
        &format!("/api/v1/sessions/{parent}"),
        Some(json!({"archived": true})),
    )
    .await;
    let blocked = http(
        &server,
        "PATCH",
        &format!("/api/v1/sessions/{side_id}"),
        Some(json!({"archived": false})),
    )
    .await;
    assert_eq!(blocked["code"], "conflict", "{blocked}");
    let c = http(
        &server,
        "GET",
        &format!("/api/v1/sessions/{parent}/children?archived=true"),
        None,
    )
    .await;
    assert_eq!(
        c["items"].as_array().unwrap().len(),
        1,
        "the cascade archived it"
    );
}
