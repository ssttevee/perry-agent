//! The extension discovery routes of the fixture (WI-059).
//!
//! - `GET /workspaces/{ws}/extensions`: three extensions (one with a boolean flag and a string
//!   flag, one with a settings schema, and a bundled one) and the `packages` of the layers. A
//!   package that starts with `/` or `npm:ok` counts as installed.
//! - `GET /extensions?workspace=`: the same, for instance admins.
//!
//! The fixture records the number of calls and can answer `501` (an old runner) or `200` with a
//! discovery error.

use super::{Shared, St, authorized};
use axum::Router;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::sync::Arc;

#[derive(Default)]
pub(crate) struct Extensions {
    /// The number of discovery calls.
    pub requests: u32,
    /// The call answers `501` (an old runner).
    pub unsupported: bool,
    /// The call answers `200` with this error text and no extension.
    pub failure: Option<String>,
}

pub(crate) fn routes() -> Router<Arc<Shared>> {
    Router::new()
        .route("/api/v1/workspaces/{ws}/extensions", get(workspace_view))
        .route("/api/v1/extensions", get(global_view))
}

fn layer(st: &super::State_, scope: &str) -> Map<String, Value> {
    st.settings
        .files
        .iter()
        .find(|(s, p, _, _)| s == scope && p == "settings.json")
        .and_then(|(_, _, c, _)| serde_json::from_str::<Value>(c).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default()
}

/// The `source` of a `packages` entry (a text or an object with `source`).
fn source_of(entry: &Value) -> Option<String> {
    match entry {
        Value::String(s) => Some(s.clone()),
        Value::Object(o) => o.get("source").and_then(Value::as_str).map(str::to_owned),
        _ => None,
    }
}

fn answer(st: &mut super::State_) -> Response {
    st.extensions.requests += 1;
    if st.extensions.unsupported {
        return (
            StatusCode::NOT_IMPLEMENTED,
            axum::Json(json!({"code": "runner_outdated",
                "message": "the workspace container is too old for this feature"})),
        )
            .into_response();
    }
    if let Some(text) = &st.extensions.failure {
        return axum::Json(json!({
            "extensions": [], "packages": [],
            "errors": [{"path": "", "message": text}], "warnings": []
        }))
        .into_response();
    }
    let mut packages = Vec::new();
    for scope in ["global", "workspace"] {
        if let Some(Value::Array(list)) = layer(st, scope).get("packages") {
            for source in list.iter().filter_map(source_of) {
                let installed = source.starts_with('/') || source.starts_with("npm:ok");
                let mut p = json!({"source": source, "scope": "user", "installed": installed});
                if installed {
                    p["version"] = json!("0.1.0");
                }
                packages.push(p);
            }
        }
    }
    axum::Json(json!({
        "extensions": [
            {"path": "/ws/.agent/npm/node_modules/pi-plan/index.ts", "source": "npm:ok-plan@1.2.0",
             "scope": "user", "bundled": false,
             "flags": [
                {"name": "plan", "type": "boolean", "default": false,
                 "description": "Start in plan mode."},
                {"name": "plan-label", "type": "string",
                 "description": "A label for the plan file."}],
             "commands": [{"name": "plan", "description": "Plan mode"}],
             "tools": [{"name": "plan_write", "description": "Write the plan file"}]},
            {"path": "/opt/ext/perry-options-example/index.ts", "source": "/opt/ext/perry-options-example",
             "scope": "user", "bundled": false,
             "flags": [], "commands": [{"name": "perry-hello"}], "tools": [],
             "settings": {"key": "perryOptionsExample", "schema": {
                "type": "object",
                "properties": {
                    "greeting": {"type": "string", "default": "Hello",
                        "description": "The text that the command starts with."},
                    "repeat": {"type": "integer", "minimum": 1, "maximum": 5, "default": 1,
                        "description": "How many times to repeat it."},
                    "shout": {"type": "boolean", "default": false,
                        "description": "Use upper case."}}}}},
            {"path": "/opt/perry/pi/perry/index.ts", "source": "perry", "scope": "user",
             "bundled": true, "flags": [], "commands": [], "tools": []}
        ],
        "packages": packages,
        "errors": [], "warnings": []
    }))
    .into_response()
}

async fn workspace_view(State(sh): St, h: HeaderMap, Path(_ws): Path<String>) -> Response {
    if !authorized(&h) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    answer(&mut sh.state.lock().unwrap())
}

async fn global_view(
    State(sh): St,
    h: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    if !authorized(&h) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let mut st = sh.state.lock().unwrap();
    if !st.settings.is_admin {
        return (
            StatusCode::FORBIDDEN,
            axum::Json(json!({"code": "forbidden",
                "message": "only instance admins can use the global config"})),
        )
            .into_response();
    }
    if !q.contains_key("workspace") {
        return StatusCode::BAD_REQUEST.into_response();
    }
    answer(&mut st)
}
