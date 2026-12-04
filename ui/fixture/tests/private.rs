//! Private sessions in the fixture and in the client core (design v10 section 2).
//! The second user has `TOKEN_SECOND`. All data is synthetic.

use std::sync::Arc;
use std::time::Duration;

use perry_client_core::{
    ClientStore, ConnectionStatus, MemoryCache, MemoryCredentials, Options, ServerId, SessionKey,
};
use perry_fixture::{FixtureServer, TOKEN, TOKEN_SECOND};
use perry_protocol::rest::{CreateChatRequest, CreateSessionRequest};
use perry_protocol::{SessionId, SessionMode};
use serde_json::{Value, json};

async fn until<T>(what: &str, mut f: impl FnMut() -> Option<T>) -> T {
    for _ in 0..200 {
        if let Some(v) = f() {
            return v;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("timeout: {what}");
}

async fn connect(server: &FixtureServer, token: &str) -> (ClientStore, ServerId) {
    let store = ClientStore::new(
        Arc::new(MemoryCache::new()),
        Arc::new(MemoryCredentials::new()),
        Options::default(),
    )
    .unwrap();
    let url = format!("http://{}", server.addr);
    let id = store.add_server("A", &url, Some(token)).await.unwrap();
    until("connected", || {
        (store.connection_status(id) == Some(ConnectionStatus::Connected)).then_some(())
    })
    .await;
    (store, id)
}

fn request(private: bool) -> CreateSessionRequest {
    CreateSessionRequest {
        mode: SessionMode::Checkout,
        base_branch: None,
        title: Some("Secret".into()),
        model: None,
        prompt: None,
        links: vec![],
        thinking: None,
        client_request_id: None,
        attachments: vec![],
        private,
    }
}

/// A plain HTTP call with the token of a user. Gives the status and the JSON body.
async fn http(
    server: &FixtureServer,
    token: &str,
    method: &str,
    path: &str,
    body: Value,
) -> (u16, Value) {
    let client = reqwest::Client::new();
    let method = reqwest::Method::from_bytes(method.as_bytes()).unwrap();
    let response = client
        .request(method, format!("http://{}{path}", server.addr))
        .bearer_auth(token)
        .json(&body)
        .send()
        .await
        .unwrap();
    let status = response.status().as_u16();
    (status, response.json().await.unwrap_or(Value::Null))
}

fn project_id() -> perry_protocol::ProjectId {
    FixtureServer::session_id(1).parse().unwrap()
}

#[tokio::test]
async fn a_private_session_is_private_to_its_owner_and_can_be_made_shared() {
    let server = FixtureServer::start("A", 0).await;
    let (store, id) = connect(&server, TOKEN).await;
    assert!(store.supports_private_sessions(id));

    // Create: the field goes to the server, and the session comes back private.
    let created = store
        .create_session(id, project_id(), request(true))
        .await
        .unwrap();
    assert!(created.session.private);
    assert_eq!(server.creates().last().unwrap()["private"], json!(true));
    let chat = store
        .create_chat(
            id,
            FixtureServer::workspace_id(1).parse().unwrap(),
            CreateChatRequest {
                private: true,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(chat.session.private);
    // A shared create leaves the field out.
    let shared = store
        .create_session(id, project_id(), request(false))
        .await
        .unwrap();
    assert!(!shared.session.private);
    assert!(server.creates().last().unwrap().get("private").is_none());

    // The second user does not see it: not in the list, 404 on each route.
    let ws = FixtureServer::workspace_id(1);
    let sid = created.session.id.to_string();
    let (st, list) = http(
        &server,
        TOKEN_SECOND,
        "GET",
        &format!("/api/v1/workspaces/{ws}/sessions"),
        Value::Null,
    )
    .await;
    assert_eq!(st, 200);
    let ids: Vec<&str> = list["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|s| s["id"].as_str())
        .collect();
    assert!(!ids.contains(&sid.as_str()));
    assert!(ids.contains(&shared.session.id.to_string().as_str()));
    for (method, route) in [("GET", "entries"), ("POST", "abort"), ("GET", "prompts")] {
        let (st, _) = http(
            &server,
            TOKEN_SECOND,
            method,
            &format!("/api/v1/sessions/{sid}/{route}"),
            json!({}),
        )
        .await;
        assert_eq!(st, 404, "{route}");
    }
    let (st, _) = http(
        &server,
        TOKEN_SECOND,
        "PATCH",
        &format!("/api/v1/sessions/{sid}"),
        json!({"private": false}),
    )
    .await;
    assert_eq!(st, 404);
    // The owner sees it.
    let (st, _) = http(
        &server,
        TOKEN,
        "GET",
        &format!("/api/v1/sessions/{sid}/entries"),
        Value::Null,
    )
    .await;
    assert_eq!(st, 200);
    // The second user has its own store: the private session is not in it.
    let (other, other_id) = connect(&server, TOKEN_SECOND).await;
    let key_id: SessionId = created.session.id;
    until("the list of the second user", || {
        (!other.server_sessions(other_id).is_empty()).then_some(())
    })
    .await;
    assert!(
        other
            .server_sessions(other_id)
            .iter()
            .all(|s| s.id != key_id)
    );

    // Make shared: the session is not private any more, and the second user gets it.
    let key = SessionKey::new(id, created.session.id);
    let session = store.make_session_shared(key).await.unwrap();
    assert!(!session.private);
    assert!(
        store
            .server_sessions(id)
            .iter()
            .any(|s| s.id == key_id && !s.private)
    );
    let (st, _) = http(
        &server,
        TOKEN_SECOND,
        "GET",
        &format!("/api/v1/sessions/{sid}/entries"),
        Value::Null,
    )
    .await;
    assert_eq!(st, 200);
    until("the push to the second user", || {
        other
            .server_sessions(other_id)
            .iter()
            .any(|s| s.id == key_id)
            .then_some(())
    })
    .await;
}

#[tokio::test]
async fn an_old_server_hides_the_switch_and_ignores_the_field() {
    let server = FixtureServer::start("A", 0).await;
    server.set_no_private_sessions(true);
    let (store, id) = connect(&server, TOKEN).await;
    assert!(!store.supports_private_sessions(id));
    // The server ignores the field: the session is shared, and its JSON has no field.
    let created = store
        .create_session(id, project_id(), request(true))
        .await
        .unwrap();
    assert!(!created.session.private);
}

#[tokio::test]
async fn a_private_session_has_no_resync_and_no_subscription_for_the_second_user() {
    use futures::{SinkExt, StreamExt};
    let server = FixtureServer::start("A", 0).await;
    let (store, id) = connect(&server, TOKEN).await;
    let created = store
        .create_session(id, project_id(), request(true))
        .await
        .unwrap();
    let sid = created.session.id;
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    let mut req = format!("ws://{}/api/v1/ws", server.addr)
        .into_client_request()
        .unwrap();
    req.headers_mut().insert(
        "authorization",
        format!("Bearer {TOKEN_SECOND}").parse().unwrap(),
    );
    let (mut socket, _) = tokio_tungstenite::connect_async(req).await.unwrap();
    let msg = json!({"type": "resync", "session_id": sid, "last_seq": 0});
    socket
        .send(tokio_tungstenite::tungstenite::Message::Text(
            msg.to_string().into(),
        ))
        .await
        .unwrap();
    socket
        .send(tokio_tungstenite::tungstenite::Message::Text(
            json!({"type": "ping"}).to_string().into(),
        ))
        .await
        .unwrap();
    // The first answer is the pong: the resync got no answer at all.
    let first = tokio::time::timeout(Duration::from_secs(5), socket.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let text = first.into_text().unwrap();
    assert!(text.contains("pong"), "{text}");
}
