//! SSH keys in the fixture (design-v11 section 3, WI-165).
//!
//! The three levels have the routes of the server: the instance (admins write), the fixture
//! workspace (owners and admins write) and the user (each user has a list). A key has the public
//! part only. The fixture makes a fake public key and a fake fingerprint. It never stores a
//! passphrase or a private key. For a test it keeps one thing: the last passphrase and the last
//! private key, in a place with no accessor that gives them back. A test can only ask if the
//! last value is equal to a text. All data is synthetic.

use super::{FixtureServer, Shared, St, id, settings, viewer};
use axum::Router;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;

const T0: &str = "2026-03-05T00:00:00Z";
const LIMIT: usize = 32;

/// A key: `(name, has_passphrase)`. The public part is made from the name.
type Key = (String, bool);

#[derive(Default)]
pub(crate) struct SshKeys {
    global: Vec<Key>,
    workspace: Vec<Key>,
    /// The user keys, for each user number.
    users: HashMap<u64, Vec<Key>>,
    /// `true`: the routes answer 404, like a server before design v11.
    unsupported: bool,
    last_passphrase: Option<String>,
    last_private_key: Option<String>,
    /// The answer of the last password dialog: `Some(Some(text))` for a value, `Some(None)` for
    /// a cancel.
    unlock_answer: Option<Option<String>>,
    /// The accepted requests, as `"<level> <action> <name>"`.
    calls: Vec<String>,
}

#[derive(Clone, Copy, PartialEq)]
enum Level {
    Global,
    Workspace,
    User,
}

impl Level {
    fn scope(self) -> &'static str {
        match self {
            Level::Global => "global",
            Level::Workspace => "workspace",
            Level::User => "user",
        }
    }
}

pub(crate) fn routes() -> Router<Arc<Shared>> {
    Router::new()
        .route(
            "/api/v1/config/global/ssh-keys",
            get(|s, h| list(s, h, Level::Global, None)),
        )
        .route(
            "/api/v1/config/global/ssh-keys/generate",
            post(|s, h, b| generate(s, h, Level::Global, None, b)),
        )
        .route(
            "/api/v1/config/global/ssh-keys/import",
            post(|s, h, b| import(s, h, Level::Global, None, b)),
        )
        .route(
            "/api/v1/config/global/ssh-keys/{name}",
            delete(|s, h, Path(n): Path<String>| remove(s, h, Level::Global, None, n)),
        )
        .route(
            "/api/v1/workspaces/{ws}/ssh-keys",
            get(|s, h, Path(ws): Path<String>| list(s, h, Level::Workspace, Some(ws))),
        )
        .route(
            "/api/v1/workspaces/{ws}/ssh-keys/generate",
            post(|s, h, Path(ws): Path<String>, b| generate(s, h, Level::Workspace, Some(ws), b)),
        )
        .route(
            "/api/v1/workspaces/{ws}/ssh-keys/import",
            post(|s, h, Path(ws): Path<String>, b| import(s, h, Level::Workspace, Some(ws), b)),
        )
        .route(
            "/api/v1/workspaces/{ws}/ssh-keys/{name}",
            delete(|s, h, Path((ws, n)): Path<(String, String)>| {
                remove(s, h, Level::Workspace, Some(ws), n)
            }),
        )
        .route(
            "/api/v1/users/me/ssh-keys",
            get(|s, h| list(s, h, Level::User, None)),
        )
        .route(
            "/api/v1/users/me/ssh-keys/generate",
            post(|s, h, b| generate(s, h, Level::User, None, b)),
        )
        .route(
            "/api/v1/users/me/ssh-keys/import",
            post(|s, h, b| import(s, h, Level::User, None, b)),
        )
        .route(
            "/api/v1/users/me/ssh-keys/{name}",
            delete(|s, h, Path(n): Path<String>| remove(s, h, Level::User, None, n)),
        )
}

fn error(status: StatusCode, code: &str, message: &str) -> Response {
    (
        status,
        axum::Json(json!({"code": code, "message": message})),
    )
        .into_response()
}

fn unauthorized() -> Response {
    error(StatusCode::UNAUTHORIZED, "unauthorized", "sign in first")
}

fn forbidden() -> Response {
    error(
        StatusCode::FORBIDDEN,
        "forbidden",
        "your role cannot do this",
    )
}

/// The check of the name (design v11 section 3.1).
fn check_name(name: &str) -> Result<(), &'static str> {
    let valid = !name.is_empty()
        && name.len() <= 64
        && name.starts_with(|c: char| c.is_ascii_alphanumeric())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));
    if valid {
        Ok(())
    } else {
        Err("the name of a key has 1 to 64 characters: letters, digits, `.`, `_` and `-`")
    }
}

fn info(level: Level, key: &Key) -> Value {
    let (name, has_passphrase) = key;
    json!({
        "scope": level.scope(),
        "name": name,
        "key_type": "ssh-ed25519",
        "public_key": format!("ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIfixture{name}"),
        "fingerprint": format!("SHA256:fixture{name}"),
        "has_passphrase": has_passphrase,
        "created_at": T0,
        "updated_at": T0,
    })
}

/// The answer of a write at the instance or workspace level carries the sync header.
fn with_sync(level: Level, pending: bool, mut response: Response) -> Response {
    if level != Level::User {
        response.headers_mut().insert(
            "x-perry-sync",
            HeaderValue::from_static(if pending { "pending" } else { "ok" }),
        );
    }
    response
}

/// Check the workspace and the rights. `write` asks for the right to change the keys.
fn guard(
    st: &super::State_,
    level: Level,
    ws: Option<&str>,
    write: bool,
) -> Result<(), Box<Response>> {
    if st.ssh_keys.unsupported {
        return Err(Box::new(error(
            StatusCode::NOT_FOUND,
            "not_found",
            "no such route",
        )));
    }
    let s = &st.settings;
    match level {
        Level::Global if write && !s.is_admin => Err(Box::new(forbidden())),
        Level::Workspace => {
            if ws != Some(id(1).as_str()) {
                return Err(Box::new(error(
                    StatusCode::NOT_FOUND,
                    "not_found",
                    "workspace",
                )));
            }
            if write && !s.is_admin && s.role.as_deref() != Some("owner") {
                return Err(Box::new(forbidden()));
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

fn keys_mut(k: &mut SshKeys, level: Level, user: u64) -> &mut Vec<Key> {
    match level {
        Level::Global => &mut k.global,
        Level::Workspace => &mut k.workspace,
        Level::User => k.users.entry(user).or_default(),
    }
}

async fn list(State(sh): St, h: HeaderMap, level: Level, ws: Option<String>) -> Response {
    let Some(user) = viewer(&h) else {
        return unauthorized();
    };
    let mut st = sh.state.lock().unwrap();
    if let Err(r) = guard(&st, level, ws.as_deref(), false) {
        return *r;
    }
    let mut keys = keys_mut(&mut st.ssh_keys, level, user).clone();
    keys.sort();
    let items: Vec<Value> = keys.iter().map(|k| info(level, k)).collect();
    axum::Json(json!({"items": items})).into_response()
}

/// Add a key. The body has been read already. `secret` is the passphrase or the private key.
fn add(
    st: &mut super::State_,
    level: Level,
    ws: Option<&str>,
    user: u64,
    key: Key,
    call: &str,
) -> Response {
    if let Err(r) = guard(st, level, ws, true) {
        return *r;
    }
    let pending = st.settings.sync_pending;
    let list = keys_mut(&mut st.ssh_keys, level, user);
    if list.iter().any(|(n, _)| *n == key.0) {
        return error(
            StatusCode::CONFLICT,
            "conflict",
            "a key with this name exists; delete it first",
        );
    }
    if list.len() >= LIMIT {
        return error(StatusCode::CONFLICT, "limit", "a level has at most 32 keys");
    }
    list.push(key.clone());
    let name = key.0.clone();
    st.ssh_keys
        .calls
        .push(format!("{} {call} {name}", level.scope()));
    let mut response = axum::Json(info(level, &key)).into_response();
    *response.status_mut() = StatusCode::CREATED;
    with_sync(level, pending, response)
}

async fn generate(
    State(sh): St,
    h: HeaderMap,
    level: Level,
    ws: Option<String>,
    axum::Json(req): axum::Json<Value>,
) -> Response {
    let Some(user) = viewer(&h) else {
        return unauthorized();
    };
    let name = req["name"].as_str().unwrap_or_default().to_owned();
    if let Err(m) = check_name(&name) {
        return error(StatusCode::BAD_REQUEST, "invalid_request", m);
    }
    let passphrase = req["passphrase"].as_str().map(str::to_owned);
    let mut st = sh.state.lock().unwrap();
    let key = (name, passphrase.is_some());
    let response = add(&mut st, level, ws.as_deref(), user, key, "generate");
    if response.status() == StatusCode::CREATED {
        st.ssh_keys.last_passphrase = passphrase;
    }
    response
}

async fn import(
    State(sh): St,
    h: HeaderMap,
    level: Level,
    ws: Option<String>,
    axum::Json(req): axum::Json<Value>,
) -> Response {
    let Some(user) = viewer(&h) else {
        return unauthorized();
    };
    let name = req["name"].as_str().unwrap_or_default().to_owned();
    if let Err(m) = check_name(&name) {
        return error(StatusCode::BAD_REQUEST, "invalid_request", m);
    }
    let private_key = req["private_key"].as_str().unwrap_or_default().to_owned();
    // The message never has the key.
    if !private_key.starts_with("-----BEGIN OPENSSH PRIVATE KEY-----") {
        return error(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "the key is not in the OpenSSH format",
        );
    }
    // The fixture cannot read a key. A test marks an encrypted key with the word ENCRYPTED.
    let encrypted = private_key.contains("ENCRYPTED");
    let mut st = sh.state.lock().unwrap();
    let response = add(
        &mut st,
        level,
        ws.as_deref(),
        user,
        (name, encrypted),
        "import",
    );
    if response.status() == StatusCode::CREATED {
        st.ssh_keys.last_private_key = Some(private_key);
    }
    response
}

async fn remove(
    State(sh): St,
    h: HeaderMap,
    level: Level,
    ws: Option<String>,
    name: String,
) -> Response {
    let Some(user) = viewer(&h) else {
        return unauthorized();
    };
    let mut st = sh.state.lock().unwrap();
    if let Err(r) = guard(&st, level, ws.as_deref(), true) {
        return *r;
    }
    let pending = st.settings.sync_pending;
    let list = keys_mut(&mut st.ssh_keys, level, user);
    let before = list.len();
    list.retain(|(n, _)| *n != name);
    if list.len() == before {
        return error(StatusCode::NOT_FOUND, "not_found", "key");
    }
    st.ssh_keys
        .calls
        .push(format!("{} delete {name}", level.scope()));
    with_sync(level, pending, StatusCode::NO_CONTENT.into_response())
}

/// Keep the answer of a password dialog. The text goes to the compare function only.
pub(crate) fn keep_unlock_answer(sh: &Shared, answer: &Value) {
    let value = answer["value"].as_str().map(str::to_owned);
    sh.state.lock().unwrap().ssh_keys.unlock_answer = Some(value);
}

impl FixtureServer {
    /// Make the SSH key routes answer 404 (`false`), like a server before design v11.
    pub fn set_ssh_keys_supported(&self, supported: bool) {
        self.shared.state.lock().unwrap().ssh_keys.unsupported = !supported;
    }

    /// `true` if the last password dialog got this value. It does not reveal the value.
    pub fn last_unlock_answer_equals(&self, value: &str) -> bool {
        let st = self.shared.state.lock().unwrap();
        st.ssh_keys.unlock_answer == Some(Some(value.to_owned()))
    }

    /// `true` if the last password dialog was cancelled.
    pub fn last_unlock_cancelled(&self) -> bool {
        let st = self.shared.state.lock().unwrap();
        st.ssh_keys.unlock_answer == Some(None)
    }

    /// The names of the keys at a level (`global`, `workspace`), or of the keys of the first
    /// user (`user`).
    pub fn ssh_key_names(&self, scope: &str) -> Vec<String> {
        let mut st = self.shared.state.lock().unwrap();
        let level = match scope {
            "global" => Level::Global,
            "workspace" => Level::Workspace,
            _ => Level::User,
        };
        let mut names: Vec<String> = keys_mut(&mut st.ssh_keys, level, settings::ME)
            .iter()
            .map(|(n, _)| n.clone())
            .collect();
        names.sort();
        names
    }

    /// Add a key without a request, as another admin did. `scope` is as in `ssh_key_names`.
    pub fn add_ssh_key(&self, scope: &str, name: &str, has_passphrase: bool) {
        let mut st = self.shared.state.lock().unwrap();
        let level = match scope {
            "global" => Level::Global,
            "workspace" => Level::Workspace,
            _ => Level::User,
        };
        keys_mut(&mut st.ssh_keys, level, settings::ME).push((name.to_owned(), has_passphrase));
    }

    /// The accepted writes, as `"<scope> <generate|import|delete> <name>"`.
    pub fn ssh_key_calls(&self) -> Vec<String> {
        self.shared.state.lock().unwrap().ssh_keys.calls.clone()
    }

    /// `true` if the last accepted generate had this passphrase. It does not reveal it.
    pub fn last_ssh_passphrase_equals(&self, passphrase: Option<&str>) -> bool {
        let st = self.shared.state.lock().unwrap();
        st.ssh_keys.last_passphrase.as_deref() == passphrase
    }

    /// `true` if the last accepted import had this private key. It does not reveal it.
    pub fn last_ssh_private_key_equals(&self, key: &str) -> bool {
        let st = self.shared.state.lock().unwrap();
        st.ssh_keys.last_private_key.as_deref() == Some(key)
    }
}
