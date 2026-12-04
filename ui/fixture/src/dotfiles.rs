//! Dotfiles in the fixture (design-v11 section 4.1, WI-167).
//!
//! The routes, the rights and the error codes follow the real server: the instance level is for
//! admins, the workspace level is for owners and admins, and both read and write need the right.
//! Paths match without regard to case. A write with `If-Match` or `If-None-Match` can answer 412.
//! A test can change a file without a request (as another user) and can switch the routes to
//! 404 or 405 (a server before design v11). All data is synthetic.

use super::{FixtureServer, Shared, St, id, settings, viewer};
use axum::Router;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use perry_protocol::dotfiles::{MAX_FILE_BYTES, MAX_FILES, check_path};
use serde_json::{Value, json};
use std::sync::Arc;

const T0: &str = "2026-03-05T00:00:00Z";

#[derive(Clone)]
struct Entry {
    /// `true` for an entry of the fixture workspace, `false` for the instance level.
    workspace: bool,
    path: String,
    /// `None` for an `unset` entry.
    content: Option<String>,
    revision: u64,
}

/// What the routes answer when the server is old.
#[derive(Clone, Copy, PartialEq)]
enum Old {
    NotFound,
    MethodNotAllowed,
}

#[derive(Default)]
pub(crate) struct Dotfiles {
    entries: Vec<Entry>,
    counter: u64,
    old: Option<Old>,
    /// The accepted writes, as `"<level> <put|unset|delete> <path>"`.
    calls: Vec<String>,
    /// The list requests that arrived, as `"<level>"`.
    reads: Vec<&'static str>,
}

impl Dotfiles {
    fn next(&mut self) -> u64 {
        self.counter += 1;
        self.counter
    }
}

pub(crate) fn routes() -> Router<Arc<Shared>> {
    Router::new()
        .route(
            "/api/v1/config/global/dotfiles",
            get(|s, h| list(s, h, None)),
        )
        .route(
            "/api/v1/config/global/dotfiles/{*path}",
            get(|s, h, Path(p): Path<String>| read(s, h, None, p))
                .put(|s, h, Path(p): Path<String>, b| write(s, h, None, p, b))
                .delete(|s, h, Path(p): Path<String>| remove(s, h, None, p)),
        )
        .route(
            "/api/v1/workspaces/{ws}/dotfiles",
            get(|s, h, Path(ws): Path<String>| list(s, h, Some(ws))),
        )
        .route(
            "/api/v1/workspaces/{ws}/dotfiles/{*path}",
            get(|s, h, Path((ws, p)): Path<(String, String)>| read(s, h, Some(ws), p))
                .put(|s, h, Path((ws, p)): Path<(String, String)>, b| write(s, h, Some(ws), p, b))
                .delete(|s, h, Path((ws, p)): Path<(String, String)>| remove(s, h, Some(ws), p)),
        )
}

fn error(status: StatusCode, code: &str, message: &str) -> Response {
    (
        status,
        axum::Json(json!({"code": code, "message": message})),
    )
        .into_response()
}

fn bad(code: &str, message: &str) -> Response {
    error(StatusCode::BAD_REQUEST, code, message)
}

/// Check the old-server mode, the workspace and the right. Reads need the same right as writes.
fn guard(st: &super::State_, ws: Option<&str>) -> Result<(), Box<Response>> {
    match st.dotfiles.old {
        Some(Old::NotFound) => {
            return Err(Box::new(error(
                StatusCode::NOT_FOUND,
                "not_found",
                "no such route",
            )));
        }
        Some(Old::MethodNotAllowed) => {
            return Err(Box::new(StatusCode::METHOD_NOT_ALLOWED.into_response()));
        }
        None => {}
    }
    let s = &st.settings;
    match ws {
        None if !s.is_admin => Err(Box::new(error(
            StatusCode::FORBIDDEN,
            "forbidden",
            "your role cannot do this",
        ))),
        None => Ok(()),
        Some(ws) => {
            if ws != id(1) {
                return Err(Box::new(error(
                    StatusCode::NOT_FOUND,
                    "not_found",
                    "workspace",
                )));
            }
            if !s.is_admin && s.role.as_deref() != Some("owner") {
                return Err(Box::new(error(
                    StatusCode::FORBIDDEN,
                    "forbidden",
                    "your role cannot do this",
                )));
            }
            Ok(())
        }
    }
}

fn same(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

fn file_json(e: &Entry) -> Value {
    let mut v = json!({"path": e.path, "revision": e.revision, "updated_by": id(settings::ME),
                       "updated_at": T0});
    match &e.content {
        Some(c) => v["content"] = json!(c),
        None => v["unset"] = json!(true),
    }
    v
}

fn level_entries(st: &super::State_, workspace: bool) -> Vec<Entry> {
    let mut v: Vec<Entry> = st
        .dotfiles
        .entries
        .iter()
        .filter(|e| e.workspace == workspace)
        .cloned()
        .collect();
    v.sort_by(|a, b| a.path.cmp(&b.path));
    v
}

/// The files that the runner writes: the instance files, replaced or hidden by the workspace.
fn effective(st: &super::State_) -> Vec<(String, String, &'static str)> {
    let own = level_entries(st, true);
    let mut out: Vec<(String, String, &'static str)> = Vec::new();
    for g in level_entries(st, false) {
        if own.iter().any(|w| same(&w.path, &g.path)) {
            continue;
        }
        out.push((g.path, g.content.unwrap_or_default(), "instance"));
    }
    for w in own {
        if let Some(c) = w.content {
            out.push((w.path, c, "workspace"));
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

fn with_sync(pending: bool, mut response: Response) -> Response {
    response.headers_mut().insert(
        "x-perry-sync",
        HeaderValue::from_static(if pending { "pending" } else { "ok" }),
    );
    response
}

async fn list(State(sh): St, h: HeaderMap, ws: Option<String>) -> Response {
    if viewer(&h).is_none() {
        return error(StatusCode::UNAUTHORIZED, "unauthorized", "sign in first");
    }
    let mut st = sh.state.lock().unwrap();
    if let Err(r) = guard(&st, ws.as_deref()) {
        return *r;
    }
    st.dotfiles
        .reads
        .push(if ws.is_some() { "workspace" } else { "global" });
    if ws.is_none() {
        let items: Vec<Value> = level_entries(&st, false).iter().map(file_json).collect();
        return axum::Json(json!({"items": items})).into_response();
    }
    let items: Vec<Value> = level_entries(&st, true).iter().map(file_json).collect();
    let inherited: Vec<Value> = level_entries(&st, false)
        .iter()
        .map(|e| json!({"path": e.path, "content": e.content.clone().unwrap_or_default()}))
        .collect();
    let effective: Vec<Value> = effective(&st)
        .into_iter()
        .map(|(path, content, source)| json!({"path": path, "content": content, "source": source}))
        .collect();
    axum::Json(json!({"items": items, "inherited": inherited, "effective": effective}))
        .into_response()
}

async fn read(State(sh): St, h: HeaderMap, ws: Option<String>, path: String) -> Response {
    if viewer(&h).is_none() {
        return error(StatusCode::UNAUTHORIZED, "unauthorized", "sign in first");
    }
    let st = sh.state.lock().unwrap();
    if let Err(r) = guard(&st, ws.as_deref()) {
        return *r;
    }
    match level_entries(&st, ws.is_some())
        .iter()
        .find(|e| same(&e.path, &path))
    {
        Some(e) => axum::Json(file_json(e)).into_response(),
        None => error(StatusCode::NOT_FOUND, "not_found", "no such file"),
    }
}

async fn write(
    State(sh): St,
    h: HeaderMap,
    ws: Option<String>,
    path: String,
    body: Option<axum::Json<Value>>,
) -> Response {
    if viewer(&h).is_none() {
        return error(StatusCode::UNAUTHORIZED, "unauthorized", "sign in first");
    }
    let mut st = sh.state.lock().unwrap();
    if let Err(r) = guard(&st, ws.as_deref()) {
        return *r;
    }
    let workspace = ws.is_some();
    if let Err(e) = check_path(&path) {
        return bad(e.code(), e.message());
    }
    let req = body.map_or(Value::Null, |b| b.0);
    let unset = req["unset"].as_bool().unwrap_or(false);
    let content = req["content"].as_str().map(str::to_owned);
    if unset && !workspace {
        return bad("invalid_content", "an instance file cannot be unset");
    }
    if unset == content.is_some() {
        return bad(
            "invalid_content",
            "give content or unset, not both and not none",
        );
    }
    if let Some(c) = &content
        && (c.len() > MAX_FILE_BYTES || c.contains('\0'))
    {
        return bad(
            "invalid_content",
            "a file has at most 256 KiB and no NUL character",
        );
    }
    let if_match = match h.get("if-match") {
        None => None,
        Some(v) => match v
            .to_str()
            .ok()
            .and_then(|v| v.trim().trim_matches('"').parse::<u64>().ok())
        {
            Some(n) => Some(n),
            None => return bad("invalid_content", "If-Match must be a revision number"),
        },
    };
    let create_only = h.get("if-none-match").is_some_and(|v| v.as_bytes() == b"*");
    let current = st
        .dotfiles
        .entries
        .iter()
        .position(|e| e.workspace == workspace && same(&e.path, &path));
    let revision_now = current.map(|i| st.dotfiles.entries[i].revision);
    if create_only && current.is_some() || if_match.is_some_and(|r| revision_now != Some(r)) {
        return error(
            StatusCode::PRECONDITION_FAILED,
            "precondition_failed",
            "changed by someone else; reload and try again",
        );
    }
    // The limit of the effective set, after this write.
    let mut count = st.dotfiles.entries.len() + usize::from(current.is_none());
    if workspace {
        count = effective(&st).len() + usize::from(current.is_none());
    }
    if current.is_none() && count > MAX_FILES {
        return bad("too_many", "a level has at most 100 files");
    }
    // A path must not be a file and the folder of another path (in the same level).
    let lower = path.to_ascii_lowercase();
    let clash = st.dotfiles.entries.iter().any(|e| {
        e.workspace == workspace && !same(&e.path, &path) && {
            let other = e.path.to_ascii_lowercase();
            other.starts_with(&format!("{lower}/")) || lower.starts_with(&format!("{other}/"))
        }
    });
    if clash {
        return bad("path_conflict", "a path cannot be a file and a folder");
    }
    let revision = st.dotfiles.next();
    let entry = Entry {
        workspace,
        path: path.clone(),
        content,
        revision,
    };
    match current {
        Some(i) => st.dotfiles.entries[i] = entry.clone(),
        None => st.dotfiles.entries.push(entry.clone()),
    }
    let level = if workspace { "workspace" } else { "global" };
    let action = if unset { "unset" } else { "put" };
    st.dotfiles.calls.push(format!("{level} {action} {path}"));
    let pending = st.settings.sync_pending;
    with_sync(pending, axum::Json(file_json(&entry)).into_response())
}

async fn remove(State(sh): St, h: HeaderMap, ws: Option<String>, path: String) -> Response {
    if viewer(&h).is_none() {
        return error(StatusCode::UNAUTHORIZED, "unauthorized", "sign in first");
    }
    let mut st = sh.state.lock().unwrap();
    if let Err(r) = guard(&st, ws.as_deref()) {
        return *r;
    }
    let workspace = ws.is_some();
    let Some(i) = st
        .dotfiles
        .entries
        .iter()
        .position(|e| e.workspace == workspace && same(&e.path, &path))
    else {
        return error(StatusCode::NOT_FOUND, "not_found", "no such file");
    };
    st.dotfiles.entries.remove(i);
    let level = if workspace { "workspace" } else { "global" };
    st.dotfiles.calls.push(format!("{level} delete {path}"));
    let pending = st.settings.sync_pending;
    with_sync(pending, StatusCode::NO_CONTENT.into_response())
}

impl FixtureServer {
    /// Make the dotfile routes answer 404 (`Some(false)`) or 405 (`Some(true)`), like a server
    /// before design v11. `None` makes them work.
    pub fn set_dotfiles_old(&self, old: Option<bool>) {
        self.shared.state.lock().unwrap().dotfiles.old = old.map(|m| {
            if m {
                Old::MethodNotAllowed
            } else {
                Old::NotFound
            }
        });
    }

    /// Set a file of a level without a request, as another user did. `content: None` is an
    /// `unset` entry (workspace only). It makes a new revision. `level` is `global` or
    /// `workspace`.
    pub fn set_dotfile(&self, level: &str, path: &str, content: Option<&str>) {
        let mut st = self.shared.state.lock().unwrap();
        let workspace = level == "workspace";
        let revision = st.dotfiles.next();
        let entry = Entry {
            workspace,
            path: path.to_owned(),
            content: content.map(str::to_owned),
            revision,
        };
        match st
            .dotfiles
            .entries
            .iter()
            .position(|e| e.workspace == workspace && same(&e.path, path))
        {
            Some(i) => st.dotfiles.entries[i] = entry,
            None => st.dotfiles.entries.push(entry),
        }
    }

    /// Remove a file of a level without a request, as another user did.
    pub fn remove_dotfile(&self, level: &str, path: &str) {
        let mut st = self.shared.state.lock().unwrap();
        let workspace = level == "workspace";
        st.dotfiles
            .entries
            .retain(|e| !(e.workspace == workspace && same(&e.path, path)));
    }

    /// The content of a file of a level (`None` if no entry or an `unset` entry).
    pub fn dotfile_content(&self, level: &str, path: &str) -> Option<String> {
        let st = self.shared.state.lock().unwrap();
        let workspace = level == "workspace";
        st.dotfiles
            .entries
            .iter()
            .find(|e| e.workspace == workspace && same(&e.path, path))
            .and_then(|e| e.content.clone())
    }

    /// `true` if the level has an entry of this path.
    pub fn has_dotfile(&self, level: &str, path: &str) -> bool {
        let st = self.shared.state.lock().unwrap();
        let workspace = level == "workspace";
        st.dotfiles
            .entries
            .iter()
            .any(|e| e.workspace == workspace && same(&e.path, path))
    }

    /// The accepted writes, as `"<level> <put|unset|delete> <path>"`.
    pub fn dotfile_calls(&self) -> Vec<String> {
        self.shared.state.lock().unwrap().dotfiles.calls.clone()
    }

    /// The accepted list requests, as `"global"` or `"workspace"`.
    pub fn dotfile_reads(&self) -> Vec<String> {
        let st = self.shared.state.lock().unwrap();
        st.dotfiles.reads.iter().map(|s| (*s).to_owned()).collect()
    }
}
