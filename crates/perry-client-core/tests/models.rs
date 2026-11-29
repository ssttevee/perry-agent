//! The model list call and its cache for each workspace, against a small in-process server.

use axum::Router;
use axum::extract::State;
use axum::http::{StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use perry_client_core::{Cache, ClientStore, MemoryCache, MemoryCredentials, Options};
use perry_protocol::WorkspaceId;
use serde_json::{Value, json};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

#[derive(Clone, Default)]
struct Server {
    seen: Arc<Mutex<Vec<String>>>,
    fail: Arc<AtomicBool>,
}

async fn any(State(s): State<Server>, uri: Uri) -> Response {
    s.seen.lock().unwrap().push(uri.path().to_owned());
    if uri.path().ends_with("/models") {
        if s.fail.load(Ordering::SeqCst) {
            return (
                StatusCode::BAD_GATEWAY,
                axum::Json(json!({"code": "runner_error", "message": "pi failed"})),
            )
                .into_response();
        }
        let body: Value = json!({"items": [
            {"provider": "fast", "id": "f1", "name": "F1", "reasoning": false, "thinking_levels": ["off"]},
            {"provider": "deep", "id": "d1", "name": "D1", "reasoning": true, "thinking_levels": ["off", "high"]}],
            "default": {"provider": "deep", "id": "d1"}});
        return axum::Json(body).into_response();
    }
    // Any config or secret write.
    axum::Json(json!({"sync": "synced"})).into_response()
}

#[tokio::test]
async fn models_are_cached_for_each_workspace_and_errors_are_not() {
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
    let a: WorkspaceId = "018f6b2e-7c3c-7000-8000-000000000001".parse().unwrap();
    let b: WorkspaceId = "018f6b2e-7c3c-7000-8000-000000000002".parse().unwrap();
    let calls = || server.seen.lock().unwrap().len();

    assert!(store.cached_models(id, a).is_none());
    let list = store.workspace_models(id, a).await.unwrap();
    assert_eq!(list.items.len(), 2);
    assert_eq!(list.items[1].thinking_levels, ["off", "high"]);
    assert_eq!(list.default.as_ref().unwrap().id, "d1");
    assert_eq!(
        server.seen.lock().unwrap()[0],
        format!("/api/v1/workspaces/{a}/models")
    );
    store.workspace_models(id, a).await.unwrap();
    assert_eq!(calls(), 1, "the second call uses the cache");
    store.workspace_models(id, b).await.unwrap();
    assert_eq!(calls(), 2, "another workspace has its own entry");
    store.refresh_models(id, a).await.unwrap();
    assert_eq!(calls(), 3, "refresh asks again");

    // A failed refresh keeps the old entry. A failed first call caches nothing.
    server.fail.store(true, Ordering::SeqCst);
    assert!(store.refresh_models(id, a).await.is_err());
    assert!(store.cached_models(id, a).is_some());
    store.invalidate_models(id);
    assert!(store.workspace_models(id, a).await.is_err());
    assert!(store.cached_models(id, a).is_none());
}

#[tokio::test]
async fn an_older_slow_call_does_not_replace_a_newer_answer() {
    use std::sync::atomic::AtomicU32;
    #[derive(Clone, Default)]
    struct Slow(Arc<AtomicU32>);
    async fn handler(State(s): State<Slow>) -> Response {
        let n = s.0.fetch_add(1, Ordering::SeqCst);
        if n == 0 {
            tokio::time::sleep(std::time::Duration::from_millis(400)).await;
        }
        let name = if n == 0 { "old" } else { "new" };
        axum::Json(json!({"items": [{"provider": "p", "id": name, "name": name,
            "reasoning": false, "thinking_levels": ["off"]}]}))
        .into_response()
    }
    let app = Router::new().fallback(handler).with_state(Slow::default());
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
    let w: WorkspaceId = "018f6b2e-7c3c-7000-8000-000000000001".parse().unwrap();
    let first = {
        let store = store.clone();
        tokio::spawn(async move { store.refresh_models(id, w).await })
    };
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    store.refresh_models(id, w).await.unwrap();
    first.await.unwrap().unwrap();
    assert_eq!(store.cached_models(id, w).unwrap().items[0].id, "new");
}
