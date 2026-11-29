//! The Files calls against a small in-process server that records each request.

use axum::Router;
use axum::extract::State;
use axum::http::{StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use perry_client_core::{Cache, ClientStore, MemoryCache, MemoryCredentials, Options};
use perry_protocol::SessionId;
use perry_protocol::rest::{ChangeStatus, FileKind};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};

type Seen = Arc<Mutex<Vec<String>>>;

async fn any(State(seen): State<Seen>, uri: Uri) -> Response {
    seen.lock().unwrap().push(uri.to_string());
    let body: Value = match uri.path().rsplit('/').next().unwrap() {
        "files" => {
            json!({"items": [{"name": "src", "kind": "dir", "size": 64}], "truncated": true})
        }
        "content" => {
            json!({"path": "a b&c.rs", "size": 3, "binary": false, "too_large": false, "text": "abc"})
        }
        "changes" => json!({"items": [{"path": "n.rs", "status": "renamed", "old_path": "o.rs",
            "additions": 1, "deletions": 2, "binary": false}]}),
        "diff" => json!({"path": "a.rs", "diff": "@@", "truncated": false}),
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    axum::Json(body).into_response()
}

#[tokio::test]
async fn the_four_calls_encode_paths_and_decode_answers() {
    let seen: Seen = Arc::default();
    let app = Router::new().fallback(any).with_state(seen.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let cache = Arc::new(MemoryCache::new());
    let server = cache.add_server("T", &format!("http://{addr}")).unwrap().id;
    let store = ClientStore::new(
        cache,
        Arc::new(MemoryCredentials::new()),
        Options::default(),
    )
    .unwrap();
    let api = store;
    let s: SessionId = "018f6b2e-7c3c-7000-8000-000000000002".parse().unwrap();

    let files = api
        .session_files(server, s, Some("my dir/#x".to_owned()))
        .await
        .unwrap();
    assert!(files.truncated);
    assert_eq!(files.items[0].kind, FileKind::Dir);
    api.session_files(server, s, None).await.unwrap();
    let content = api
        .session_file_content(server, s, "a b&c.rs")
        .await
        .unwrap();
    assert_eq!(content.text.as_deref(), Some("abc"));
    let changes = api.session_changes(server, s).await.unwrap();
    assert_eq!(changes.items[0].status, ChangeStatus::Renamed);
    let diff = api.session_file_diff(server, s, "a.rs").await.unwrap();
    assert_eq!(diff.diff, "@@");

    let seen = seen.lock().unwrap().clone();
    let base = format!("/api/v1/sessions/{s}");
    assert_eq!(seen[0], format!("{base}/files?path=my+dir%2F%23x"));
    assert_eq!(seen[1], format!("{base}/files"));
    assert_eq!(seen[2], format!("{base}/files/content?path=a+b%26c.rs"));
    assert_eq!(seen[3], format!("{base}/changes"));
    assert_eq!(seen[4], format!("{base}/changes/diff?path=a.rs"));
}
