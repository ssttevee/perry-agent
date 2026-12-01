//! The pi settings routes of the fixture (WI-057).
//!
//! - `GET /workspaces/{ws}/pi/settings-schema`: a copy of the real pi 1.7.0 schema
//!   (`ui/fixture/pi-settings.schema.json`) and a short Perry note table.
//! - `GET /workspaces/{ws}/pi/settings`: the global, workspace and merged values from the
//!   `settings.json` files of the fixture config layers. The right is the config edit right
//!   (an owner, an editor or an instance admin). Names with `key`, `token`, `secret`,
//!   `password` or `auth` show as `"<redacted>"`.
//! - `GET /pi/settings`: the global layer (instance admins).
//!
//! The note table is a short copy of the table in `perry-server` (`api/pi_settings.rs`). The
//! fixture is a separate workspace and cannot use that crate. The fixture records the number
//! of schema calls, and it can make the schema call answer `501` (an old runner).

use super::{Shared, St, authorized};
use axum::Router;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use serde_json::{Map, Value, json};
use std::sync::Arc;

/// The real pi 1.7.0 `schemas/settings.schema.json`.
const SCHEMA: &str = include_str!("../pi-settings.schema.json");

#[derive(Default)]
pub(crate) struct PiSettings {
    /// The number of schema calls.
    pub schema_requests: u32,
    /// The schema call answers `501` (an old runner) while this is set.
    pub unsupported: bool,
}

pub(crate) fn routes() -> Router<Arc<Shared>> {
    Router::new()
        .route("/api/v1/workspaces/{ws}/pi/settings-schema", get(schema))
        .route("/api/v1/workspaces/{ws}/pi/settings", get(values))
        .route("/api/v1/pi/settings", get(global_values))
}

fn err(status: StatusCode, code: &str, message: &str) -> Response {
    (
        status,
        axum::Json(json!({"code": code, "message": message})),
    )
        .into_response()
}

fn note(group: &str) -> Value {
    json!({"hidden": false, "group": group})
}

fn hidden(group: &str) -> Value {
    json!({"hidden": true, "group": group})
}

/// A short copy of the Perry notes of the server.
fn annotation(key: &str) -> Value {
    match key {
        "defaultProvider"
        | "defaultModel"
        | "defaultThinkingLevel"
        | "modelThinkingLevels"
        | "thinkingBudgets"
        | "enabledModels"
        | "cacheWarming" => json!({
            "hidden": false, "group": "Model",
            "warning": "Changes apply to new sessions and after a reload."}),
        "steeringMode" | "followUpMode" => note("Interaction"),
        "defaultProjectTrust" => json!({"hidden": false, "group": "Interaction",
            "forced": "always"}),
        "defaultTools" | "codemode" | "images" => note("Tools"),
        "compaction" | "branchSummary" => note("Sessions and compaction"),
        "transport" | "retry" | "httpProxy" | "httpIdleTimeoutMs" | "websocketConnectTimeoutMs" => {
            note("Network and retries")
        }
        "shellPath" | "shellCommandPrefix" | "npmCommand" => note("Shell"),
        "packages" | "extensions" | "skills" | "prompts" | "enableSkillCommands" => {
            note("Resources")
        }
        "sessionDir"
        | "sessionShareDestination"
        | "selfUpdateCommand"
        | "themes"
        | "hideThinkingBlock"
        | "notices"
        | "warnings"
        | "externalEditor"
        | "doubleEscapeAction"
        | "treeFilterMode" => hidden("Other"),
        "theme"
        | "quietStartup"
        | "tuiMode"
        | "fullscreenExitOutput"
        | "fullscreenScrollbar"
        | "fullscreenCopyOnSelect"
        | "fullscreenWheelScrollLines"
        | "editorPaddingX"
        | "outputPad"
        | "autocompleteMaxVisible"
        | "showHardwareCursor"
        | "terminal"
        | "markdown"
        | "collapseChangelog"
        | "enableAnalytics"
        | "lastChangelogVersion"
        | "extensionChangelogVersions"
        | "trackingId"
        | "deviceId"
        | "queueMode"
        | "websockets"
        | "showCacheMissNotices"
        | "$schema" => hidden("Other"),
        _ => note("Other"),
    }
}

async fn schema(State(sh): St, h: HeaderMap, Path(_ws): Path<String>) -> Response {
    if !authorized(&h) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    {
        let mut st = sh.state.lock().unwrap();
        st.pi_settings.schema_requests += 1;
        if st.pi_settings.unsupported {
            return err(
                StatusCode::NOT_IMPLEMENTED,
                "runner_unsupported",
                "this workspace container is too old to give the pi settings schema",
            );
        }
    }
    let schema: Value = serde_json::from_str(SCHEMA).expect("the copied schema is valid JSON");
    let perry: Map<String, Value> = schema["properties"]
        .as_object()
        .map(|m| m.keys().map(|k| (k.clone(), annotation(k))).collect())
        .unwrap_or_default();
    axum::Json(json!({"pi_version": "1.7.0", "schema": schema, "perry": perry})).into_response()
}

fn sensitive(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    if ["reservetokens", "keeprecenttokens"].contains(&n.as_str()) {
        return false;
    }
    ["key", "token", "secret", "password", "auth"]
        .iter()
        .any(|w| n.contains(w))
}

fn redact(key: &str, v: &Value) -> Value {
    if sensitive(key) {
        return json!("<redacted>");
    }
    match v {
        Value::Object(m) => {
            Value::Object(m.iter().map(|(k, v)| (k.clone(), redact(k, v))).collect())
        }
        Value::Array(a) => Value::Array(a.iter().map(|v| redact("", v)).collect()),
        other => other.clone(),
    }
}

fn deep_merge(base: &mut Map<String, Value>, over: &Map<String, Value>) {
    for (k, v) in over {
        match (base.get_mut(k), v) {
            (Some(Value::Object(b)), Value::Object(o)) => deep_merge(b, o),
            _ => {
                base.insert(k.clone(), v.clone());
            }
        }
    }
}

/// The `settings.json` object of one layer of the fixture.
fn layer(st: &super::State_, scope: &str) -> Map<String, Value> {
    st.settings
        .files
        .iter()
        .find(|(s, p, _, _)| s == scope && p == "settings.json")
        .and_then(|(_, _, c, _)| serde_json::from_str::<Value>(c).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default()
}

fn can_edit(st: &super::State_) -> bool {
    st.settings.is_admin || matches!(st.settings.role.as_deref(), Some("owner" | "editor"))
}

async fn values(State(sh): St, h: HeaderMap, Path(_ws): Path<String>) -> Response {
    if !authorized(&h) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let st = sh.state.lock().unwrap();
    if !can_edit(&st) {
        return err(
            StatusCode::FORBIDDEN,
            "forbidden",
            "your role cannot do this",
        );
    }
    let schema: Value = serde_json::from_str(SCHEMA).expect("the copied schema is valid JSON");
    let known = schema["properties"]
        .as_object()
        .cloned()
        .unwrap_or_default();
    // Global values show only for keys that the pi schema knows.
    let global: Map<String, Value> = layer(&st, "global")
        .into_iter()
        .filter(|(k, _)| known.contains_key(k))
        .collect();
    let workspace = layer(&st, "workspace");
    let mut merged = global.clone();
    deep_merge(&mut merged, &workspace);
    merged.insert("defaultProjectTrust".to_owned(), json!("always"));
    let mut out: Map<String, Value> = Map::new();
    for (field, map) in [
        ("global", &global),
        ("workspace", &workspace),
        ("merged", &merged),
    ] {
        for (k, v) in map {
            let entry = out.entry(k.clone()).or_insert_with(|| json!({}));
            entry[field] = redact(k, v);
        }
    }
    axum::Json(json!({"values": out})).into_response()
}

async fn global_values(State(sh): St, h: HeaderMap) -> Response {
    if !authorized(&h) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let st = sh.state.lock().unwrap();
    if !st.settings.is_admin {
        return err(
            StatusCode::FORBIDDEN,
            "forbidden",
            "only instance admins can use the global config",
        );
    }
    axum::Json(json!({"settings": layer(&st, "global")})).into_response()
}
