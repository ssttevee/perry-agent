//! The self-updates of the fixture (design-v8 section 7, WI-114).
//!
//! Two updates exist at the start: one that is `done` and one that was `rolled_back`. The
//! instance admin calls need `set_admin(true)`. `POST /admin/update` adds an update in the
//! state `started`, or answers `409` when one runs. A test calls
//! [`FixtureServer::finish_update`] to end it.

use super::{FixtureServer, Shared, St, authorized};
use axum::Router;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use serde_json::{Value, json};
use std::sync::Arc;

#[derive(Default)]
pub(crate) struct Updates {
    /// The newest update first.
    items: Vec<Value>,
    made: u64,
    /// The tags that the fixture got, in order.
    started: Vec<String>,
}

fn update_json(n: u64, tag: &str, state: &str, reason: Option<&str>) -> Value {
    let mut v = json!({
        "id": format!("update-{n}"),
        "tag": tag,
        "state": state,
        "from_server_image": "localhost:5050/perry-server:dev-old",
        "to_server_image": format!("localhost:5050/perry-server:{tag}"),
        "from_workspace_image": "localhost:5050/perry-workspace:dev-old",
        "to_workspace_image": format!("localhost:5050/perry-workspace:{tag}"),
        "created_at": "2026-12-01T10:00:00.000Z",
        "log_path": format!("/srv/perry/deploy/.generated/update/update-{n}.log"),
    });
    if state != "pulling" && state != "started" {
        v["finished_at"] = json!("2026-12-01T10:02:00.000Z");
    }
    if let Some(r) = reason {
        v["reason"] = json!(r);
    }
    v
}

impl Updates {
    pub(crate) fn seeded() -> Self {
        Self {
            items: vec![
                update_json(
                    2,
                    "dev-bad0001",
                    "rolled_back",
                    Some("the new server did not run and answer in 120 seconds"),
                ),
                update_json(1, "dev-1a2b3c4", "done", None),
            ],
            made: 2,
            started: Vec::new(),
        }
    }

    fn running(&self) -> bool {
        self.items
            .iter()
            .any(|u| u["state"] == "pulling" || u["state"] == "started")
    }
}

pub(crate) fn routes() -> Router<Arc<Shared>> {
    Router::new()
        .route("/api/v1/admin/updates", get(list))
        .route("/api/v1/admin/update", post(start))
}

fn error(status: StatusCode, code: &str, message: &str) -> Response {
    (
        status,
        axum::Json(json!({"code": code, "message": message})),
    )
        .into_response()
}

fn admin_only(sh: &Shared, h: &HeaderMap) -> Option<Response> {
    if !authorized(h) {
        return Some(error(
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "sign in first",
        ));
    }
    if !sh.state.lock().unwrap().settings.is_admin {
        return Some(error(
            StatusCode::FORBIDDEN,
            "forbidden",
            "only an instance admin can update Perry",
        ));
    }
    None
}

async fn list(State(sh): St, h: HeaderMap) -> Response {
    if let Some(r) = admin_only(&sh, &h) {
        return r;
    }
    let st = sh.state.lock().unwrap();
    axum::Json(json!({"items": st.updates.items})).into_response()
}

async fn start(State(sh): St, h: HeaderMap, axum::Json(body): axum::Json<Value>) -> Response {
    if let Some(r) = admin_only(&sh, &h) {
        return r;
    }
    let mut st = sh.state.lock().unwrap();
    let Some(tag) = body["tag"].as_str().map(str::to_owned) else {
        return error(StatusCode::BAD_REQUEST, "invalid_request", "give a tag");
    };
    if tag.contains(' ') {
        return error(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "the tag is not valid",
        );
    }
    if st.updates.running() {
        return error(
            StatusCode::CONFLICT,
            "conflict",
            "another update is running",
        );
    }
    st.updates.made += 1;
    let row = update_json(st.updates.made, &tag, "started", None);
    st.updates.items.insert(0, row.clone());
    st.updates.started.push(tag);
    (StatusCode::ACCEPTED, axum::Json(row)).into_response()
}

impl FixtureServer {
    /// End the running update: `state` is `done`, `rolled_back` or `failed`.
    pub fn finish_update(&self, state: &str, reason: Option<&str>) {
        let mut st = self.shared.state.lock().unwrap();
        if let Some(row) = st
            .updates
            .items
            .iter_mut()
            .find(|u| u["state"] == "pulling" || u["state"] == "started")
        {
            row["state"] = json!(state);
            row["finished_at"] = json!("2026-12-01T11:00:00.000Z");
            if let Some(r) = reason {
                row["reason"] = json!(r);
            }
        }
    }

    /// The tags of the updates that clients started, in order.
    pub fn started_updates(&self) -> Vec<String> {
        self.shared.state.lock().unwrap().updates.started.clone()
    }
}
