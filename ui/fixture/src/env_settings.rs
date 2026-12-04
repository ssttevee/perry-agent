//! Environment settings in the fixture (design-v9 section 11.5, WI-150).
//!
//! The instance level has one row at the start, like the migration of the server. The fixture
//! workspace (number 1) has its own level. The rules follow the design: an admin changes the
//! instance level, an owner or an admin changes the workspace level, a `PUT` with an old
//! revision answers 409, and a bad item answers 400 with `invalid_name`, `reserved_name`,
//! `value_too_long` or `too_many`. A test can make the routes answer 404, like an older server.

use super::{FixtureServer, Shared, St, authorized, id};
use axum::Router;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use serde_json::{Value, json};
use std::sync::Arc;

/// An own row of the workspace: `(name, value, unset)`.
type Row = (String, Option<String>, bool);

pub(crate) struct EnvSettings {
    /// `false`: the routes answer 404, like a server before design v9.
    pub(crate) supported: bool,
    global: Vec<(String, String)>,
    global_revision: u64,
    workspace: Vec<Row>,
    workspace_revision: u64,
    /// How many `PUT` calls were accepted.
    puts: usize,
}

impl Default for EnvSettings {
    fn default() -> Self {
        Self {
            supported: true,
            global: vec![(
                "XDG_CACHE_HOME".to_owned(),
                "${PERRY_CACHE_DIR}/xdg".to_owned(),
            )],
            global_revision: 1,
            workspace: Vec::new(),
            workspace_revision: 1,
            puts: 0,
        }
    }
}

pub(crate) fn routes() -> Router<Arc<Shared>> {
    Router::new()
        .route("/api/v1/config/global/env", get(get_global).put(put_global))
        .route(
            "/api/v1/workspaces/{ws}/env",
            get(get_workspace).put(put_workspace),
        )
}

fn error(status: StatusCode, code: &str, message: &str) -> Response {
    (
        status,
        axum::Json(json!({"code": code, "message": message})),
    )
        .into_response()
}

fn not_found() -> Response {
    error(StatusCode::NOT_FOUND, "not_found", "no such route")
}

fn forbidden() -> Response {
    error(
        StatusCode::FORBIDDEN,
        "forbidden",
        "your role cannot do this",
    )
}

fn conflict() -> Response {
    error(
        StatusCode::CONFLICT,
        "conflict",
        "the settings have a newer revision",
    )
}

fn bad(code: &str, message: &str) -> Response {
    error(StatusCode::BAD_REQUEST, code, message)
}

/// A failed check: the `ApiError` code and the message.
type Failure = (&'static str, &'static str);

/// The check of a name: `^[A-Za-z_][A-Za-z0-9_]{0,127}$`, and not a name that Perry owns.
fn check_name(name: &str) -> Result<(), Failure> {
    let mut chars = name.chars();
    let valid = chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && name.len() <= 128
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_');
    if !valid {
        return Err(("invalid_name", "the name is not valid"));
    }
    let reserved = name.starts_with("PERRY_")
        || name.starts_with("PI_")
        || ["PATH", "HOME", "USER", "SHELL", "PWD"].contains(&name);
    if reserved {
        return Err(("reserved_name", "the name is reserved"));
    }
    Ok(())
}

fn check_value(value: &str) -> Result<(), Failure> {
    if value.len() > 4096 {
        return Err(("value_too_long", "the value has more than 4 KiB"));
    }
    Ok(())
}

fn check_count(n: usize) -> Result<(), Failure> {
    if n > 200 {
        return Err(("too_many", "a level has at most 200 variables"));
    }
    Ok(())
}

/// Replace `{WORKSPACE}` with the ID of the workspace. `{{WORKSPACE}}` stays as a literal.
fn expand(value: &str) -> String {
    value
        .replace("{{WORKSPACE}}", "\u{0}")
        .replace("{WORKSPACE}", &id(1))
        .replace('\u{0}', "{WORKSPACE}")
}

fn global_json(e: &EnvSettings) -> Value {
    let items: Vec<Value> = e
        .global
        .iter()
        .map(|(n, v)| json!({"name": n, "value": v}))
        .collect();
    json!({"items": items, "revision": e.global_revision})
}

fn workspace_json(e: &EnvSettings) -> Value {
    let items: Vec<Value> = e
        .workspace
        .iter()
        .map(|(n, v, u)| {
            let mut item = json!({"name": n, "unset": u});
            if let Some(v) = v {
                item["value"] = json!(v);
            }
            item
        })
        .collect();
    let inherited: Vec<Value> = e
        .global
        .iter()
        .map(|(n, v)| json!({"name": n, "value": expand(v)}))
        .collect();
    let mut effective: Vec<(String, String, &str)> = e
        .global
        .iter()
        .map(|(n, v)| (n.clone(), expand(v), "instance"))
        .collect();
    for (name, value, unset) in &e.workspace {
        effective.retain(|(n, _, _)| n != name);
        if !unset {
            effective.push((
                name.clone(),
                expand(value.as_deref().unwrap_or("")),
                "workspace",
            ));
        }
    }
    let effective: Vec<Value> = effective
        .into_iter()
        .map(|(n, v, s)| json!({"name": n, "value": v, "source": s}))
        .collect();
    json!({"items": items, "inherited": inherited, "effective": effective,
           "revision": e.workspace_revision})
}

async fn get_global(State(sh): St, h: HeaderMap) -> Response {
    if !authorized(&h) {
        return error(StatusCode::UNAUTHORIZED, "unauthorized", "sign in first");
    }
    let st = sh.state.lock().unwrap();
    if !st.env.supported {
        return not_found();
    }
    if !st.settings.is_admin {
        return forbidden();
    }
    axum::Json(global_json(&st.env)).into_response()
}

async fn put_global(State(sh): St, h: HeaderMap, axum::Json(req): axum::Json<Value>) -> Response {
    if !authorized(&h) {
        return error(StatusCode::UNAUTHORIZED, "unauthorized", "sign in first");
    }
    let mut st = sh.state.lock().unwrap();
    if !st.env.supported {
        return not_found();
    }
    if !st.settings.is_admin {
        return forbidden();
    }
    let items = req["items"].as_array().cloned().unwrap_or_default();
    if let Err((code, message)) = check_count(items.len()) {
        return bad(code, message);
    }
    let mut rows = Vec::new();
    for item in &items {
        let (name, value) = (
            item["name"].as_str().unwrap_or_default(),
            item["value"].as_str().unwrap_or_default(),
        );
        if let Err((code, message)) = check_name(name).and_then(|()| check_value(value)) {
            return bad(code, message);
        }
        rows.push((name.to_owned(), value.to_owned()));
    }
    if req["revision"].as_u64() != Some(st.env.global_revision) {
        return conflict();
    }
    st.env.global = rows;
    st.env.global_revision += 1;
    st.env.puts += 1;
    axum::Json(global_json(&st.env)).into_response()
}

async fn get_workspace(State(sh): St, h: HeaderMap, Path(ws): Path<String>) -> Response {
    if !authorized(&h) {
        return error(StatusCode::UNAUTHORIZED, "unauthorized", "sign in first");
    }
    let st = sh.state.lock().unwrap();
    if !st.env.supported || ws != id(1) {
        return not_found();
    }
    axum::Json(workspace_json(&st.env)).into_response()
}

async fn put_workspace(
    State(sh): St,
    h: HeaderMap,
    Path(ws): Path<String>,
    axum::Json(req): axum::Json<Value>,
) -> Response {
    if !authorized(&h) {
        return error(StatusCode::UNAUTHORIZED, "unauthorized", "sign in first");
    }
    let mut st = sh.state.lock().unwrap();
    if !st.env.supported || ws != id(1) {
        return not_found();
    }
    if !st.settings.is_admin && st.settings.role.as_deref() != Some("owner") {
        return forbidden();
    }
    let items = req["items"].as_array().cloned().unwrap_or_default();
    if let Err((code, message)) = check_count(items.len()) {
        return bad(code, message);
    }
    let mut rows: Vec<Row> = Vec::new();
    for item in &items {
        let name = item["name"].as_str().unwrap_or_default();
        let value = item["value"].as_str().map(str::to_owned);
        let unset = item["unset"].as_bool().unwrap_or(false);
        if let Err((code, message)) =
            check_name(name).and_then(|()| check_value(value.as_deref().unwrap_or("")))
        {
            return bad(code, message);
        }
        rows.push((name.to_owned(), if unset { None } else { value }, unset));
    }
    if req["revision"].as_u64() != Some(st.env.workspace_revision) {
        return conflict();
    }
    st.env.workspace = rows;
    st.env.workspace_revision += 1;
    st.env.puts += 1;
    axum::Json(workspace_json(&st.env)).into_response()
}

impl FixtureServer {
    /// Make the environment routes answer 404 (`false`), like a server before design v9.
    pub fn set_env_supported(&self, supported: bool) {
        self.shared.state.lock().unwrap().env.supported = supported;
    }

    /// The instance variables: `(name, value)`.
    pub fn global_env(&self) -> Vec<(String, String)> {
        self.shared.state.lock().unwrap().env.global.clone()
    }

    /// Set the instance variables, as another admin did. The revision grows.
    pub fn set_global_env(&self, items: &[(&str, &str)]) {
        let mut st = self.shared.state.lock().unwrap();
        st.env.global = items
            .iter()
            .map(|(n, v)| ((*n).to_owned(), (*v).to_owned()))
            .collect();
        st.env.global_revision += 1;
    }

    /// The own variables of the fixture workspace: `(name, value, unset)`.
    pub fn workspace_env(&self) -> Vec<(String, Option<String>, bool)> {
        self.shared.state.lock().unwrap().env.workspace.clone()
    }

    /// Set the own variables of the fixture workspace, as another owner did. A value of
    /// `None` is an unset row. The revision grows.
    pub fn set_workspace_env(&self, items: &[(&str, Option<&str>)]) {
        let mut st = self.shared.state.lock().unwrap();
        st.env.workspace = items
            .iter()
            .map(|(n, v)| ((*n).to_owned(), v.map(str::to_owned), v.is_none()))
            .collect();
        st.env.workspace_revision += 1;
    }

    /// How many `PUT` calls of the environment routes the server accepted.
    pub fn env_puts(&self) -> usize {
        self.shared.state.lock().unwrap().env.puts
    }
}
