//! The pi settings calls and their caches, against a small in-process server.

use axum::Router;
use axum::extract::State;
use axum::http::{StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use perry_client_core::{
    Cache, ClientStore, ConfigTarget, ConfigWrite, MemoryCache, MemoryCredentials, Options,
};
use perry_protocol::WorkspaceId;
use serde_json::json;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

#[derive(Clone, Default)]
struct Server {
    seen: Arc<Mutex<Vec<String>>>,
    fail: Arc<AtomicBool>,
    values_calls: Arc<AtomicU32>,
}

async fn any(State(s): State<Server>, uri: Uri) -> Response {
    let path = uri.path().to_owned();
    s.seen.lock().unwrap().push(path.clone());
    if s.fail.load(Ordering::SeqCst) && path.contains("/pi/") {
        return (
            StatusCode::NOT_IMPLEMENTED,
            axum::Json(json!({"code": "runner_unsupported", "message": "too old"})),
        )
            .into_response();
    }
    if path.ends_with("/pi/settings-schema") {
        return axum::Json(json!({"pi_version": "1.7.0", "schema": {"type": "object"},
            "perry": {"defaultModel": {"hidden": false, "group": "Model"}}}))
        .into_response();
    }
    if path.ends_with("/pi/settings") && path.starts_with("/api/v1/workspaces/") {
        let n = s.values_calls.fetch_add(1, Ordering::SeqCst);
        return axum::Json(json!({"values": {"defaultModel": {"merged": format!("m{n}")}}}))
            .into_response();
    }
    if path == "/api/v1/pi/settings" {
        return axum::Json(json!({"settings": {"defaultModel": "g"}})).into_response();
    }
    // A config file write.
    axum::Json(
        json!({"scope": "workspace", "path": "settings.json", "content": "{}",
        "updated_at": "2026-11-29T10:00:00Z", "revision": 2}),
    )
    .into_response()
}

async fn setup() -> (Server, ClientStore, perry_client_core::ServerId) {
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
    (server, store, id)
}

fn ws(n: u8) -> WorkspaceId {
    format!("018f6b2e-7c3c-7000-8000-00000000000{n}")
        .parse()
        .unwrap()
}

#[tokio::test]
async fn schema_and_values_are_cached_for_each_workspace() {
    let (server, store, id) = setup().await;
    let calls = || server.seen.lock().unwrap().len();
    assert!(store.cached_pi_schema(id, ws(1)).is_none());
    let schema = store.pi_schema(id, ws(1)).await.unwrap();
    assert_eq!(schema.pi_version, "1.7.0");
    assert_eq!(schema.perry["defaultModel"].group, "Model");
    store.pi_schema(id, ws(1)).await.unwrap();
    assert_eq!(calls(), 1, "the second call uses the cache");
    store.pi_schema(id, ws(2)).await.unwrap();
    assert_eq!(calls(), 2, "another workspace has its own entry");
    store.refresh_pi_schema(id, ws(1)).await.unwrap();
    assert_eq!(calls(), 3);
    assert_eq!(
        server.seen.lock().unwrap()[0],
        format!("/api/v1/workspaces/{}/pi/settings-schema", ws(1))
    );

    let v = store.pi_settings(id, ws(1)).await.unwrap();
    assert_eq!(v.values["defaultModel"].merged, Some(json!("m0")));
    store.pi_settings(id, ws(1)).await.unwrap();
    assert_eq!(server.values_calls.load(Ordering::SeqCst), 1);
    let g = store.global_pi_settings(id).await.unwrap();
    assert_eq!(g.settings["defaultModel"], "g");
}

#[tokio::test]
async fn a_config_write_drops_the_values_but_not_the_schema() {
    let (server, store, id) = setup().await;
    store.pi_schema(id, ws(1)).await.unwrap();
    store.pi_settings(id, ws(1)).await.unwrap();
    store.global_pi_settings(id).await.unwrap();
    store
        .put_config_file(
            id,
            ConfigTarget::Workspace(ws(1)),
            "settings.json",
            "{}",
            ConfigWrite::Any,
        )
        .await
        .unwrap();
    assert!(store.cached_pi_settings(id, ws(1)).is_none());
    assert!(store.cached_global_pi_settings(id).is_none());
    assert!(store.cached_pi_schema(id, ws(1)).is_some());
    let v = store.pi_settings(id, ws(1)).await.unwrap();
    assert_eq!(v.values["defaultModel"].merged, Some(json!("m1")));
    assert_eq!(server.values_calls.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn errors_are_not_cached() {
    let (server, store, id) = setup().await;
    server.fail.store(true, Ordering::SeqCst);
    let err = store.pi_schema(id, ws(1)).await.unwrap_err();
    assert!(err.to_string().contains("too old"), "{err}");
    assert!(store.cached_pi_schema(id, ws(1)).is_none());
    server.fail.store(false, Ordering::SeqCst);
    store.pi_schema(id, ws(1)).await.unwrap();
    assert!(store.cached_pi_schema(id, ws(1)).is_some());
}

#[tokio::test]
async fn an_older_slow_values_call_does_not_replace_a_newer_answer() {
    #[derive(Clone, Default)]
    struct Slow(Arc<AtomicU32>);
    async fn handler(State(s): State<Slow>) -> Response {
        let n = s.0.fetch_add(1, Ordering::SeqCst);
        if n == 0 {
            tokio::time::sleep(std::time::Duration::from_millis(400)).await;
        }
        let name = if n == 0 { "old" } else { "new" };
        axum::Json(json!({"values": {"k": {"merged": name}}})).into_response()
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
    let first = {
        let store = store.clone();
        tokio::spawn(async move { store.refresh_pi_settings(id, ws(1)).await })
    };
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    store.refresh_pi_settings(id, ws(1)).await.unwrap();
    first.await.unwrap().unwrap();
    let cached = store.cached_pi_settings(id, ws(1)).unwrap();
    assert_eq!(cached.values["k"].merged, Some(json!("new")));
    // An invalidation during a call also keeps the answer out of the cache.
    store.invalidate_pi_settings(id);
    assert!(store.cached_pi_settings(id, ws(1)).is_none());
}
