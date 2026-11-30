//! The executor calls (WI-091) against a small in-process server.

use axum::Router;
use axum::extract::State;
use axum::http::{Method, Uri};
use axum::response::{IntoResponse, Response};
use perry_client_core::{Cache, ClientStore, MemoryCache, MemoryCredentials, Options};
use perry_protocol::executor::ExecutorStatus;
use perry_protocol::rest::UpdateExecutorRequest;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};

const EXEC: &str = "018f6b2e-7c3c-7000-8000-0000000000e1";
const WS: &str = "018f6b2e-7c3c-7000-8000-000000000001";

#[derive(Clone, Default)]
struct Server {
    seen: Arc<Mutex<Vec<(String, String, String)>>>,
}

fn executor(name: &str) -> Value {
    json!({"id": EXEC, "name": name, "labels": {"os": "macos"}, "status": "online",
           "created_at": "2026-01-01T00:00:00Z"})
}

async fn any(State(s): State<Server>, method: Method, uri: Uri, body: String) -> Response {
    let path = uri.path().to_owned();
    s.seen
        .lock()
        .unwrap()
        .push((method.to_string(), path.clone(), body));
    let name = if s.seen.lock().unwrap().len() > 2 {
        "renamed"
    } else {
        "mac"
    };
    match path.as_str() {
        "/api/v1/executors/enrollments" => axum::Json(json!({
            "token": "tok", "expires_at": "2026-01-01T01:00:00Z",
            "commands": {"macos": "m", "linux": "l", "windows": "w"}
        }))
        .into_response(),
        "/api/v1/executors"
        | "/api/v1/workspaces/018f6b2e-7c3c-7000-8000-000000000001/executors" => {
            axum::Json(json!({"items": [executor(name)]})).into_response()
        }
        _ => axum::Json(json!({})).into_response(),
    }
}

#[tokio::test]
async fn the_store_calls_the_executor_endpoints_and_loads_the_list_after_a_change() {
    let server = Server::default();
    let app = Router::new().fallback(any).with_state(server.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let cache = Arc::new(MemoryCache::new());
    let id = cache.add_server("T", &format!("http://{addr}")).unwrap().id;
    let store = ClientStore::new(
        cache,
        Arc::new(MemoryCredentials::new()),
        Options::default(),
    )
    .unwrap();
    let executor = EXEC.parse().unwrap();

    assert!(store.executors(id).is_empty());
    let list = store.load_executors(id).await.unwrap();
    assert_eq!(list[0].name, "mac");
    assert_eq!(store.executors(id)[0].status, ExecutorStatus::Online);
    let enrollment = store.create_enrollment(id, "box").await.unwrap();
    assert_eq!(enrollment.token, "tok");
    assert_eq!(enrollment.commands.windows, "w");
    let request = UpdateExecutorRequest {
        name: Some("renamed".into()),
        workspaces: Some(None),
        ..Default::default()
    };
    store.update_executor(id, executor, request).await.unwrap();
    assert_eq!(store.executors(id)[0].name, "renamed");
    store.revoke_executor(id, executor).await.unwrap();
    store.delete_executor(id, executor).await.unwrap();
    store
        .load_workspace_executors(id, WS.parse().unwrap())
        .await
        .unwrap();
    assert_eq!(store.workspace_executors(id, WS.parse().unwrap()).len(), 1);

    let seen = server.seen.lock().unwrap().clone();
    let calls: Vec<_> = seen.iter().map(|(m, p, _)| format!("{m} {p}")).collect();
    assert_eq!(calls[1], "POST /api/v1/executors/enrollments");
    assert_eq!(seen[1].2, r#"{"name":"box"}"#);
    assert_eq!(calls[2], format!("PATCH /api/v1/executors/{EXEC}"));
    let patch: Value = serde_json::from_str(&seen[2].2).unwrap();
    assert_eq!(patch, json!({"name": "renamed", "workspaces": null}));
    assert_eq!(calls[3], "GET /api/v1/executors");
    assert_eq!(calls[4], format!("DELETE /api/v1/executors/{EXEC}"));
    assert_eq!(calls[5], "GET /api/v1/executors");
    assert_eq!(calls[6], format!("POST /api/v1/executors/{EXEC}/delete"));
    assert_eq!(calls[7], "GET /api/v1/executors");
}
