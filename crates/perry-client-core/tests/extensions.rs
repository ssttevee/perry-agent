//! The extension discovery calls (WI-059) against a small in-process server.

use axum::Router;
use axum::extract::State;
use axum::http::{StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use perry_client_core::{Cache, ClientStore, MemoryCache, MemoryCredentials, Options};
use perry_protocol::{FlagKind, WorkspaceId};
use serde_json::json;
use std::sync::{Arc, Mutex};

#[derive(Clone, Default)]
struct Server {
    seen: Arc<Mutex<Vec<String>>>,
}

async fn any(State(s): State<Server>, uri: Uri) -> Response {
    let path = uri.path().to_owned();
    s.seen
        .lock()
        .unwrap()
        .push(format!("{path}?{}", uri.query().unwrap_or_default()));
    if path.starts_with("/api/v1/extensions")
        && !uri.query().unwrap_or_default().contains("workspace=")
    {
        return StatusCode::BAD_REQUEST.into_response();
    }
    axum::Json(json!({
        "extensions": [{"path": "/e.ts", "flags": [{"name": "plan", "type": "boolean"}]}],
        "packages": [{"source": "npm:x@1", "installed": false}]
    }))
    .into_response()
}

#[tokio::test]
async fn the_store_reads_the_workspace_and_the_instance_view() {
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
    let ws: WorkspaceId = "018f6b2e-7c3c-7000-8000-000000000001".parse().unwrap();
    let project = "018f6b2e-7c3c-7000-8000-000000000003".parse().unwrap();

    let info = store.extensions(id, ws, None).await.unwrap();
    assert_eq!(info.extensions[0].flags[0].kind, FlagKind::Boolean);
    assert!(!info.packages[0].installed);
    store.extensions(id, ws, Some(project)).await.unwrap();
    store.global_extensions(id, ws).await.unwrap();
    let seen = server.seen.lock().unwrap().clone();
    assert!(
        seen[0].ends_with(&format!("/workspaces/{ws}/extensions?")),
        "{seen:?}"
    );
    assert!(
        seen[1].ends_with(&format!("extensions?project={project}")),
        "{seen:?}"
    );
    assert!(
        seen[2].ends_with(&format!("/extensions?workspace={ws}")),
        "{seen:?}"
    );
}
