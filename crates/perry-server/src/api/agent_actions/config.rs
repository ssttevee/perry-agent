//! The `perry_config` tool (WI-160, design-v10 sections 4.1, 6 and 7.4).
//!
//! The key of an action is `<scope>.<area>.<action>`. The scope is `workspace` or `instance`.
//! The areas are `files`, `pi_settings`, `providers`, `env`, `secrets`, `projects` and `links`.
//! The instance scope has no projects and no links.
//!
//! WI-168 adds the areas `ssh_keys` and `dotfiles`. The area `ssh_keys` also has the scope
//! `user` (the keys of the user, in a private session of that user only). A private key and a
//! passphrase never go through this tool: there is no import, and a generated key has no
//! passphrase. An answer, a dialog and a record have public data only.
//!
//! Each action calls the handler of the REST route with the user of the call. So the checks of
//! the route apply (the right, the archive check, the validation of the input, the push to the
//! runners). This file does not copy the code of a route. It adds only two things:
//!
//! - `plan` reads the target and keeps its version in `Plan.data`. It builds the text of the
//!   dialog. A file change shows the path and a short diff.
//! - `execute` reads the target again. If the version is not the one of `plan`, it fails with a
//!   conflict, so the action does what the user saw.
//!
//! A secret value is only in `args`. It is not in `Plan`, in a dialog, in a record, in an error
//! or in a log. A parse error of the arguments has a fixed text, because the text of a serde
//! error can have the value.

use std::collections::BTreeMap;

use async_trait::async_trait;
use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use perry_protocol::dotfiles::{self as dotfile_rules, PutDotfileRequest};
use perry_protocol::env_settings::WorkspaceEnvVar;
use perry_protocol::env_settings::{self as env, EnvVar, PutGlobalEnv, PutWorkspaceEnv};
use perry_protocol::rest::{
    BranchesQuery, CreateProjectRequest, GenerateSshKeyRequest, ProviderModelsRequest,
    PutConfigFileRequest, PutSecretRequest, UpdateProjectRequest,
};
use perry_protocol::workspace_links::CreateWorkspaceLinkRequest;
use perry_protocol::{ProjectId, SshKeyInfo, WorkspaceId};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};

use super::{ActionCtx, AgentTool, Plan};
use crate::api::error::{ApiErr, ApiResult};
use crate::api::extract::{Auth, Body, Path, Query};
use crate::api::{
    AppState, config as rest_config, dotfiles as dotfile_routes, env_settings, mapping,
    pi_settings, projects, secrets, ssh_keys as ssh_routes, validate_ref, validate_slug,
    workspace_links,
};
use crate::db::{self, Action, ConfigScope, EnvRow, SecretScope};
use crate::layers::{self, rules};
use crate::ssh_keys as keys;

#[cfg(test)]
mod tests;

pub(super) struct Tool;

// ---- limits of the dialog ----

/// The most lines of a diff in a dialog.
const DIFF_MAX_LINES: usize = 40;
/// The most bytes of a diff in a dialog.
const DIFF_MAX_BYTES: usize = 3000;
/// The lines of context around a change.
const DIFF_CONTEXT: usize = 2;
/// The most characters of a line in a diff.
const DIFF_LINE_CHARS: usize = 160;

// ---- the key of an action ----

#[derive(Clone, Copy, PartialEq, Eq)]
enum Scope {
    Workspace,
    Instance,
}

impl Scope {
    fn label(self) -> &'static str {
        match self {
            Scope::Workspace => "workspace",
            Scope::Instance => "instance",
        }
    }
}

struct Key<'a> {
    scope: Scope,
    area: &'a str,
    action: &'a str,
}

fn parse_key(action: &str) -> ApiResult<Key<'_>> {
    let mut parts = action.splitn(3, '.');
    let (Some(scope), Some(area), Some(action_name)) = (parts.next(), parts.next(), parts.next())
    else {
        return Err(ApiErr::bad_request("the action must be scope.area.action"));
    };
    let scope = match scope {
        "workspace" => Scope::Workspace,
        "instance" => Scope::Instance,
        _ => {
            return Err(ApiErr::bad_request(
                "the scope must be workspace or instance",
            ));
        }
    };
    Ok(Key {
        scope,
        area,
        action: action_name,
    })
}

// ---- the arguments ----

/// Parse the arguments. The error text is fixed: a serde error can show a value, and the value
/// can be a secret.
fn parse<T: DeserializeOwned>(args: &Value, expected: &str) -> ApiResult<T> {
    serde_json::from_value(args.clone()).map_err(|_| {
        ApiErr::bad_request(format!("the arguments are not valid. Expected: {expected}"))
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NoArgs {}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PathArg {
    path: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WriteFile {
    path: String,
    content: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct KeyArg {
    #[serde(default)]
    key: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SetSetting {
    key: String,
    value: Value,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct IdArg {
    id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SetProvider {
    id: String,
    provider: Value,
    #[serde(default)]
    api_key: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Discover {
    base_url: String,
    #[serde(default)]
    api_key: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EnvSet {
    name: String,
    value: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NameArg {
    name: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SecretSet {
    name: String,
    value: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProjectAdd {
    slug: String,
    name: String,
    git_url: String,
    #[serde(default)]
    default_branch: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProjectUpdate {
    project: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    default_branch: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProjectRef {
    project: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Branches {
    project: String,
    #[serde(default)]
    q: Option<String>,
    #[serde(default)]
    limit: Option<u32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LinkCreate {
    workspace: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LinkRemove {
    link: String,
}

// ---- helpers ----

fn st(ctx: &ActionCtx<'_>) -> State<AppState> {
    State(ctx.st.clone())
}

fn auth(ctx: &ActionCtx<'_>) -> Auth {
    Auth(ctx.user.clone())
}

fn wsid(ctx: &ActionCtx<'_>) -> ApiResult<WorkspaceId> {
    mapping::id(&ctx.workspace.id)
}

fn val<T: serde::Serialize>(value: &T) -> ApiResult<Value> {
    serde_json::to_value(value).map_err(ApiErr::internal)
}

fn sync_of(headers: &HeaderMap) -> &str {
    headers
        .get(rest_config::SYNC_HEADER)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("ok")
}

/// The error for a target that is not the one of the plan.
fn changed() -> ApiErr {
    ApiErr::conflict("the target changed after the plan. Read it again and call the action again.")
}

/// A failed condition of a write is a conflict, as `execute` must report it.
fn target_changed(err: ApiErr) -> ApiErr {
    if err.status == StatusCode::PRECONDITION_FAILED
        || err.code == "precondition_failed"
        || err.code == env::ENV_ERROR_REVISION
    {
        changed()
    } else {
        err
    }
}

/// A plan for an action that has no dialog (a read, or a free change).
fn plain(target: impl Into<String>) -> Plan {
    Plan {
        target: target.into(),
        ..Plan::default()
    }
}

/// A plan with a dialog.
fn dialog(
    target: impl Into<String>,
    title: impl Into<String>,
    message: String,
    data: Value,
) -> Plan {
    Plan {
        target: target.into(),
        title: title.into(),
        message,
        data,
    }
}

/// One layer of the config files: the instance (global) layer, or the layer of the workspace.
struct Layer {
    scope: ConfigScope,
    ws: Option<String>,
}

impl Layer {
    fn of(ctx: &ActionCtx<'_>, scope: Scope) -> Self {
        match scope {
            Scope::Workspace => Layer {
                scope: ConfigScope::Workspace,
                ws: Some(ctx.workspace.id.clone()),
            },
            Scope::Instance => Layer {
                scope: ConfigScope::Global,
                ws: None,
            },
        }
    }

    fn ws_ref(&self) -> Option<&str> {
        self.ws.as_deref()
    }
}

fn label(scope: Scope) -> &'static str {
    match scope {
        Scope::Workspace => "Workspace",
        Scope::Instance => "Instance",
    }
}

// ---- the short diff ----

/// Cut a string to `max` characters. The cut is on a character border.
fn cut(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((at, _)) => format!("{}...", &text[..at]),
        None => text.to_owned(),
    }
}

/// A short diff of two texts: the lines that differ and some context. The diff is bounded in
/// lines and in bytes. It says when it is cut.
pub(super) fn short_diff(old: &str, new: &str) -> String {
    if old == new {
        return "(no change)".to_owned();
    }
    let a: Vec<&str> = old.lines().collect();
    let b: Vec<&str> = new.lines().collect();
    let mut prefix = 0;
    while prefix < a.len() && prefix < b.len() && a[prefix] == b[prefix] {
        prefix += 1;
    }
    let mut suffix = 0;
    while suffix < a.len() - prefix
        && suffix < b.len() - prefix
        && a[a.len() - 1 - suffix] == b[b.len() - 1 - suffix]
    {
        suffix += 1;
    }
    let mut lines: Vec<String> = Vec::new();
    let context_start = prefix.saturating_sub(DIFF_CONTEXT);
    if context_start > 0 {
        lines.push(format!("@@ line {} @@", context_start + 1));
    }
    for line in &a[context_start..prefix] {
        lines.push(format!("  {}", cut(line, DIFF_LINE_CHARS)));
    }
    for line in &a[prefix..a.len() - suffix] {
        lines.push(format!("- {}", cut(line, DIFF_LINE_CHARS)));
    }
    for line in &b[prefix..b.len() - suffix] {
        lines.push(format!("+ {}", cut(line, DIFF_LINE_CHARS)));
    }
    let tail_end = (a.len() - suffix + DIFF_CONTEXT).min(a.len());
    for line in &a[a.len() - suffix..tail_end] {
        lines.push(format!("  {}", cut(line, DIFF_LINE_CHARS)));
    }
    if lines.is_empty() {
        // Only the final line break changed.
        return "(only the end of the file changed)".to_owned();
    }
    let total = lines.len();
    let mut out = String::new();
    let mut shown = 0;
    for line in &lines {
        if shown >= DIFF_MAX_LINES || out.len() + line.len() + 1 > DIFF_MAX_BYTES {
            break;
        }
        out.push_str(line);
        out.push('\n');
        shown += 1;
    }
    if shown < total {
        out.push_str(&format!("... ({} more lines not shown)\n", total - shown));
    }
    out.trim_end().to_owned()
}

/// Hide the keys in the entries of `models.json`: an `apiKey` that is not the placeholder
/// `none`, and the values of the headers that can hold a key.
fn redact_models(value: &mut Value) {
    let Some(providers) = value.get_mut("providers").and_then(Value::as_object_mut) else {
        return;
    };
    for entry in providers.values_mut() {
        let Some(entry) = entry.as_object_mut() else {
            continue;
        };
        if let Some(key) = entry.get_mut("apiKey")
            && key != "none"
        {
            *key = Value::String(pi_settings::REDACTED.to_owned());
        }
        // The entry of `perry-providers.json` has `key` (`"none"` or nothing).
        if let Some(key) = entry.get_mut("key")
            && key != "none"
        {
            *key = Value::String(pi_settings::REDACTED.to_owned());
        }
        if let Some(headers) = entry.get_mut("headers").and_then(Value::as_object_mut) {
            for (name, v) in headers.iter_mut() {
                if header_can_hold_key(name) {
                    *v = Value::String(pi_settings::REDACTED.to_owned());
                }
            }
        }
    }
    for entry in providers.values_mut() {
        redact_credential_urls(entry);
    }
}

/// In `perry-providers.json`, a `baseUrl` with any query or fragment is hidden: a hand-written
/// file can have a key in a query name that Perry does not know.
fn redact_discovery_urls(value: &mut Value) {
    let Some(providers) = value.get_mut("providers").and_then(Value::as_object_mut) else {
        return;
    };
    for entry in providers.values_mut() {
        let Some(base) = entry.get_mut("baseUrl") else {
            continue;
        };
        let hide = match base.as_str() {
            Some(text) => url::Url::parse(text.trim())
                .map(|u| u.query().is_some() || u.fragment().is_some())
                .unwrap_or(false),
            None => false,
        };
        if hide {
            *base = Value::String(pi_settings::REDACTED.to_owned());
        }
    }
}

/// A URL with a user name, a password, or a query name that can hold a key.
fn url_has_credentials(text: &str) -> bool {
    let Ok(url) = url::Url::parse(text.trim()) else {
        return false;
    };
    !url.username().is_empty()
        || url.password().is_some()
        || url
            .query_pairs()
            .any(|(name, _)| header_can_hold_key(&name))
}

/// Whether a string anywhere in the value is a URL with credentials.
fn has_credential_url(value: &Value) -> bool {
    match value {
        Value::String(text) => url_has_credentials(text),
        Value::Array(items) => items.iter().any(has_credential_url),
        Value::Object(map) => map.values().any(has_credential_url),
        _ => false,
    }
}

/// Replace each URL with credentials by the redaction text.
fn redact_credential_urls(value: &mut Value) {
    match value {
        Value::String(text) if url_has_credentials(text) => {
            *value = Value::String(pi_settings::REDACTED.to_owned());
        }
        Value::Array(items) => items.iter_mut().for_each(redact_credential_urls),
        Value::Object(map) => map.values_mut().for_each(redact_credential_urls),
        _ => {}
    }
}

/// The files whose content can hold a key. A read and a dialog hide it.
fn is_key_file(path: &str) -> bool {
    matches!(path, "settings.json" | "models.json" | DISCOVERY_PATH)
}

/// The content of a key file without its keys, or `None` for text that is not JSON. The
/// second value tells if something was hidden.
fn redacted_content(path: &str, text: &str) -> Option<(String, bool)> {
    let mut value = serde_json::from_str::<Value>(text).ok()?;
    let before = value.clone();
    match path {
        "settings.json" => value = pi_settings::redact(&value),
        "models.json" => redact_models(&mut value),
        DISCOVERY_PATH => {
            redact_models(&mut value);
            redact_discovery_urls(&mut value);
        }
        _ => return Some((text.to_owned(), false)),
    }
    if value == before {
        return Some((text.to_owned(), false));
    }
    let mut out = serde_json::to_string_pretty(&value).ok()?;
    out.push('\n');
    Some((out, true))
}

fn header_can_hold_key(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    [
        "authorization",
        "key",
        "token",
        "secret",
        "password",
        "cookie",
    ]
    .iter()
    .any(|w| lower.contains(w))
}

/// The text of a file for the dialog. A key that Perry knows how to find is hidden: the
/// sensitive names of `settings.json` and the keys of `models.json`. Other files show as they
/// are, because the user must see what an agent writes.
fn shown(path: &str, text: &str) -> String {
    if !is_key_file(path) {
        return text.to_owned();
    }
    match redacted_content(path, text) {
        Some((out, _)) => out,
        // The text is not JSON, so Perry cannot find the keys in it. It is not shown.
        None => "(the content is not shown: it is not valid JSON)\n".to_owned(),
    }
}

/// The dialog of a file change.
fn file_dialog(
    scope: Scope,
    path: &str,
    title: String,
    old: Option<&db::ConfigFile>,
    new: Option<&str>,
    note: &str,
    data: Value,
) -> Plan {
    let old_text = old.map(|f| shown(path, &f.content)).unwrap_or_default();
    let new_text = new.map(|t| shown(path, t)).unwrap_or_default();
    let state = match (old.is_some(), new.is_some()) {
        (false, true) => "new file",
        (true, true) => "change",
        (true, false) => "delete",
        (false, false) => "no file",
    };
    let mut message = format!(
        "{} file: {path} ({state})\n\n{}",
        label(scope),
        short_diff(&old_text, &new_text)
    );
    if !note.is_empty() {
        message.push_str("\n\n");
        message.push_str(note);
    }
    dialog(format!("{}:{path}", scope.label()), title, message, data)
}

fn file_data(old: Option<&db::ConfigFile>) -> Value {
    json!({"revision": old.map(|f| f.revision)})
}

// ---- files ----

async fn get_row(
    ctx: &ActionCtx<'_>,
    layer: &Layer,
    path: &str,
) -> ApiResult<Option<db::ConfigFile>> {
    Ok(ctx
        .st
        .db
        .get_config_file(layer.scope, layer.ws_ref(), path)
        .await?)
}

fn check_path(path: &str) -> ApiResult<()> {
    rules::check_layer_path(path).map_err(ApiErr::bad_request)
}

async fn rest_list_files(ctx: &ActionCtx<'_>, scope: Scope) -> ApiResult<Value> {
    let Json(list) = match scope {
        Scope::Workspace => {
            rest_config::list_workspace(st(ctx), auth(ctx), Path(wsid(ctx)?)).await?
        }
        Scope::Instance => rest_config::list_global(st(ctx), auth(ctx)).await?,
    };
    let files: Vec<Value> = list
        .items
        .iter()
        .map(|f| {
            json!({"path": f.path, "revision": f.revision, "updated_at": f.updated_at,
                "bytes": f.content.len()})
        })
        .collect();
    Ok(json!({"files": files}))
}

async fn rest_read_file(ctx: &ActionCtx<'_>, scope: Scope, path: &str) -> ApiResult<Value> {
    let Json(file) = match scope {
        Scope::Workspace => {
            rest_config::get_workspace(st(ctx), auth(ctx), Path((wsid(ctx)?, path.to_owned())))
                .await?
        }
        Scope::Instance => {
            rest_config::get_global(st(ctx), auth(ctx), Path(path.to_owned())).await?
        }
    };
    if is_key_file(&file.path) {
        let Some((content, hidden)) = redacted_content(&file.path, &file.content) else {
            return Err(ApiErr::bad_request(
                "this file is not valid JSON, so Perry cannot hide the keys in it. \
                 It is not shown. Write a valid file with files.write",
            ));
        };
        let mut out = json!({"path": file.path, "content": content, "revision": file.revision,
            "updated_at": file.updated_at});
        if hidden {
            out["redacted"] = json!(true);
            out["note"] = json!(
                "Keys are hidden as <redacted>. Do not write this content back. \
                 Use pi_settings.set or providers.set to change one value"
            );
        }
        return Ok(out);
    }
    Ok(
        json!({"path": file.path, "content": file.content, "revision": file.revision,
        "updated_at": file.updated_at}),
    )
}

/// Write a file with the route. `expected` is the revision of the plan, or `None` for a file
/// that did not exist. The route checks it in one step with the write.
async fn rest_put_file(
    ctx: &ActionCtx<'_>,
    scope: Scope,
    path: &str,
    content: String,
    expected: Option<i64>,
) -> ApiResult<Value> {
    let mut headers = HeaderMap::new();
    match expected {
        Some(revision) => {
            let value = HeaderValue::from_str(&revision.to_string()).map_err(ApiErr::internal)?;
            headers.insert(header::IF_MATCH, value);
        }
        None => {
            headers.insert(header::IF_NONE_MATCH, HeaderValue::from_static("*"));
        }
    }
    let req = PutConfigFileRequest { content };
    let (out, Json(file)) = match scope {
        Scope::Workspace => {
            rest_config::put_workspace(
                st(ctx),
                auth(ctx),
                Path((wsid(ctx)?, path.to_owned())),
                headers,
                Body(req),
            )
            .await
        }
        Scope::Instance => {
            rest_config::put_global(
                st(ctx),
                auth(ctx),
                Path(path.to_owned()),
                headers,
                Body(req),
            )
            .await
        }
    }
    .map_err(target_changed)?;
    Ok(json!({"path": file.path, "revision": file.revision, "sync": sync_of(&out)}))
}

async fn plan_files(ctx: &ActionCtx<'_>, key: &Key<'_>, args: &Value) -> ApiResult<Plan> {
    let layer = Layer::of(ctx, key.scope);
    match key.action {
        "list" => {
            parse::<NoArgs>(args, "no arguments")?;
            Ok(plain("-"))
        }
        "read" => {
            let a: PathArg = parse(args, "path")?;
            check_path(&a.path)?;
            Ok(plain(format!("{}:{}", key.scope.label(), a.path)))
        }
        "write" => {
            let a: WriteFile = parse(args, "path, content")?;
            check_path(&a.path)?;
            rules::check_layer_content(&a.content).map_err(ApiErr::bad_request)?;
            if is_key_file(&a.path) && serde_json::from_str::<Value>(&a.content).is_err() {
                return Err(ApiErr::bad_request(
                    "this file must be valid JSON, so that the dialog can hide the keys in it",
                ));
            }
            let old = get_row(ctx, &layer, &a.path).await?;
            Ok(file_dialog(
                key.scope,
                &a.path,
                format!("Write the {} file {}?", key.scope.label(), a.path),
                old.as_ref(),
                Some(&a.content),
                "",
                file_data(old.as_ref()),
            ))
        }
        "delete" => {
            let a: PathArg = parse(args, "path")?;
            check_path(&a.path)?;
            let old = get_row(ctx, &layer, &a.path)
                .await?
                .ok_or_else(|| ApiErr::not_found("config file"))?;
            Ok(file_dialog(
                key.scope,
                &a.path,
                format!("Delete the {} file {}?", key.scope.label(), a.path),
                Some(&old),
                None,
                "",
                file_data(Some(&old)),
            ))
        }
        _ => Err(unknown(key)),
    }
}

async fn run_files(
    ctx: &ActionCtx<'_>,
    key: &Key<'_>,
    args: &Value,
    plan: &Plan,
) -> ApiResult<Value> {
    let layer = Layer::of(ctx, key.scope);
    match key.action {
        "list" => rest_list_files(ctx, key.scope).await,
        "read" => {
            let a: PathArg = parse(args, "path")?;
            rest_read_file(ctx, key.scope, &a.path).await
        }
        "write" => {
            let a: WriteFile = parse(args, "path, content")?;
            rest_put_file(ctx, key.scope, &a.path, a.content, planned_revision(plan)).await
        }
        "delete" => {
            let a: PathArg = parse(args, "path")?;
            // The route has no condition. The layer lock keeps out the other writers of this
            // layer from the check to the delete. The route does not take this lock.
            let _guard = layers::lock_layer(layer.scope, layer.ws_ref()).await;
            let now = get_row(ctx, &layer, &a.path)
                .await?
                .ok_or_else(|| ApiErr::not_found("config file"))?;
            if Some(now.revision) != planned_revision(plan) {
                return Err(changed());
            }
            let (_, out) = match key.scope {
                Scope::Workspace => {
                    rest_config::delete_workspace(
                        st(ctx),
                        auth(ctx),
                        Path((wsid(ctx)?, a.path.clone())),
                    )
                    .await?
                }
                Scope::Instance => {
                    rest_config::delete_global(st(ctx), auth(ctx), Path(a.path.clone())).await?
                }
            };
            Ok(json!({"deleted": a.path, "sync": sync_of(&out)}))
        }
        _ => Err(unknown(key)),
    }
}

fn planned_revision(plan: &Plan) -> Option<i64> {
    plan.data.get("revision").and_then(Value::as_i64)
}

fn unknown(key: &Key<'_>) -> ApiErr {
    ApiErr::bad_request(format!(
        "unknown action {}.{}.{}",
        key.scope.label(),
        key.area,
        key.action
    ))
}

// ---- pi settings ----

const SETTINGS_PATH: &str = "settings.json";

fn json_type_matches(expected: &str, value: &Value) -> bool {
    match expected {
        "string" => value.is_string(),
        "number" => value.is_number(),
        "integer" => value.is_i64() || value.is_u64(),
        "boolean" => value.is_boolean(),
        "object" => value.is_object(),
        "array" => value.is_array(),
        "null" => value.is_null(),
        _ => true,
    }
}

/// Check the key and the value against the schema of pi and the Perry notes.
async fn check_setting(ctx: &ActionCtx<'_>, a: &SetSetting) -> ApiResult<()> {
    if pi_settings::is_sensitive_name(&a.key) {
        return Err(ApiErr::bad_request(
            "a setting that holds a key is not set here. Use the secrets area",
        ));
    }
    let Json(schema) = pi_settings::schema(st(ctx), auth(ctx), Path(wsid(ctx)?)).await?;
    let Some(prop) = schema.schema.get("properties").and_then(|p| p.get(&a.key)) else {
        return Err(ApiErr::bad_request(format!(
            "`{}` is not a pi setting. Use pi_settings.schema to list the keys",
            cut(&a.key, 80)
        )));
    };
    if let Some(note) = schema.perry.get(&a.key) {
        if note.hidden {
            return Err(ApiErr::bad_request(format!(
                "`{}` has no effect in Perry",
                cut(&a.key, 80)
            )));
        }
        if note.forced.is_some() {
            return Err(ApiErr::bad_request(format!(
                "Perry sets `{}` itself",
                cut(&a.key, 80)
            )));
        }
    }
    if !a.value.is_null() {
        let types: Vec<&str> = match prop.get("type") {
            Some(Value::String(t)) => vec![t.as_str()],
            Some(Value::Array(list)) => list.iter().filter_map(Value::as_str).collect(),
            _ => Vec::new(),
        };
        if !types.is_empty() && !types.iter().any(|t| json_type_matches(t, &a.value)) {
            return Err(ApiErr::bad_request(format!(
                "the value of `{}` must have the JSON type {}",
                cut(&a.key, 80),
                types.join(" or ")
            )));
        }
    }
    Ok(())
}

/// The new `settings.json`: the keys sorted, two-space indent, a final line break. A `null`
/// value removes the key, so it goes back to the lower layer.
fn settings_after(current: Option<&str>, key: &str, value: &Value) -> ApiResult<String> {
    let mut map: Map<String, Value> = match current {
        None => Map::new(),
        Some(text) => match serde_json::from_str::<Value>(text) {
            Ok(Value::Object(map)) => map,
            _ => {
                return Err(ApiErr::bad_request(
                    "settings.json is not a valid JSON object. Fix it with the files area first",
                ));
            }
        },
    };
    if value.is_null() {
        map.remove(key);
    } else {
        map.insert(key.to_owned(), value.clone());
    }
    let sorted: BTreeMap<_, _> = map.into_iter().collect();
    let mut text = serde_json::to_string_pretty(&sorted).map_err(ApiErr::internal)?;
    text.push('\n');
    Ok(text)
}

async fn plan_pi_settings(ctx: &ActionCtx<'_>, key: &Key<'_>, args: &Value) -> ApiResult<Plan> {
    match key.action {
        "schema" => {
            parse::<KeyArg>(args, "key (optional)")?;
            Ok(plain("-"))
        }
        "get" => {
            parse::<KeyArg>(args, "key (optional)")?;
            Ok(plain("-"))
        }
        "set" => {
            let a: SetSetting = parse(args, "key, value")?;
            check_setting(ctx, &a).await?;
            let layer = Layer::of(ctx, key.scope);
            let old = get_row(ctx, &layer, SETTINGS_PATH).await?;
            let new = settings_after(old.as_ref().map(|f| f.content.as_str()), &a.key, &a.value)?;
            let mut plan = file_dialog(
                key.scope,
                SETTINGS_PATH,
                format!("Change the pi setting {}?", cut(&a.key, 80)),
                old.as_ref(),
                Some(&new),
                "A new session uses the change. A running session needs /reload or a restart.",
                file_data(old.as_ref()),
            );
            plan.target = format!("{}:{SETTINGS_PATH}:{}", key.scope.label(), cut(&a.key, 80));
            Ok(plan)
        }
        _ => Err(unknown(key)),
    }
}

async fn run_pi_settings(
    ctx: &ActionCtx<'_>,
    key: &Key<'_>,
    args: &Value,
    plan: &Plan,
) -> ApiResult<Value> {
    match key.action {
        "schema" => {
            let a: KeyArg = parse(args, "key (optional)")?;
            let Json(schema) = pi_settings::schema(st(ctx), auth(ctx), Path(wsid(ctx)?)).await?;
            let props = schema
                .schema
                .get("properties")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            if let Some(k) = a.key {
                let Some(prop) = props.get(&k) else {
                    return Err(ApiErr::not_found("pi setting"));
                };
                return Ok(
                    json!({"pi_version": schema.pi_version, "key": k, "schema": prop,
                    "perry": schema.perry.get(&k)}),
                );
            }
            // A short list: the keys that have an effect, with their type and the Perry note.
            let keys: Vec<Value> = props
                .iter()
                .filter(|(k, _)| schema.perry.get(*k).is_none_or(|n| !n.hidden))
                .map(|(k, prop)| {
                    let note = schema.perry.get(k);
                    let description = prop
                        .get("description")
                        .and_then(Value::as_str)
                        .map(|d| cut(d, 160));
                    json!({"key": k, "type": prop.get("type"), "description": description,
                        "group": note.map(|n| n.group.clone()),
                        "warning": note.and_then(|n| n.warning.clone()),
                        "forced": note.and_then(|n| n.forced.clone())})
                })
                .collect();
            Ok(json!({"pi_version": schema.pi_version, "keys": keys,
                "note": "Call pi_settings.schema with key to get the full schema of one key."}))
        }
        "get" => {
            let a: KeyArg = parse(args, "key (optional)")?;
            match key.scope {
                Scope::Workspace => {
                    let Json(resp) =
                        pi_settings::values(st(ctx), auth(ctx), Path(wsid(ctx)?)).await?;
                    let mut values = val(&resp.values)?;
                    if let Some(k) = a.key {
                        values = values.get(&k).cloned().unwrap_or(Value::Null);
                    }
                    Ok(json!({"values": values}))
                }
                Scope::Instance => {
                    let Json(resp) = pi_settings::global_values(st(ctx), auth(ctx)).await?;
                    let mut settings = pi_settings::redact(&Value::Object(resp.settings));
                    if let Some(k) = a.key {
                        settings = settings.get(&k).cloned().unwrap_or(Value::Null);
                    }
                    Ok(json!({"settings": settings}))
                }
            }
        }
        "set" => {
            let a: SetSetting = parse(args, "key, value")?;
            let layer = Layer::of(ctx, key.scope);
            let now = get_row(ctx, &layer, SETTINGS_PATH).await?;
            if now.as_ref().map(|f| f.revision) != planned_revision(plan) {
                return Err(changed());
            }
            let new = settings_after(now.as_ref().map(|f| f.content.as_str()), &a.key, &a.value)?;
            rest_put_file(ctx, key.scope, SETTINGS_PATH, new, planned_revision(plan)).await
        }
        _ => Err(unknown(key)),
    }
}

// ---- providers ----

const MODELS_PATH: &str = "models.json";

fn provider_secret_name(id: &str) -> ApiResult<String> {
    let name = format!("provider.{id}");
    match rules::check_secret_name(&name) {
        Ok(rules::SecretKind::Provider(_)) => Ok(name),
        Ok(_) => Err(ApiErr::bad_request("the provider id is not valid")),
        Err(_) => Err(ApiErr::bad_request(
            "the provider id has 1 to 100 characters of a-z, A-Z, 0-9, dot, underscore and hyphen",
        )),
    }
}

/// A provider entry has no key. The key goes to the secret `provider.<id>`.
fn check_provider_entry(entry: &Value) -> ApiResult<()> {
    let Some(map) = entry.as_object() else {
        return Err(ApiErr::bad_request("provider must be a JSON object"));
    };
    if map.get("apiKey").is_some_and(|k| k != "none") {
        return Err(ApiErr::bad_request(
            "a provider entry has no key. Give api_key, which goes into a secret. \
             The placeholder \"none\" is allowed for a server that needs no key",
        ));
    }
    if has_credential_url(entry) {
        return Err(ApiErr::bad_request(
            "a provider entry has no URL with a user name, a password or a key in the query. \
             Give api_key, which goes into a secret",
        ));
    }
    if let Some(headers) = map.get("headers") {
        let Some(headers) = headers.as_object() else {
            return Err(ApiErr::bad_request("headers must be a JSON object"));
        };
        if headers.keys().any(|name| header_can_hold_key(name)) {
            return Err(ApiErr::bad_request(
                "a header that can hold a key is not set in a provider entry. \
                 Give api_key, which goes into a secret",
            ));
        }
    }
    Ok(())
}

/// Parse `models.json` or `perry-providers.json` (the same shape). A missing file is an empty
/// object.
fn models_parse(current: Option<&str>, file: &str) -> ApiResult<Map<String, Value>> {
    let bad = || {
        ApiErr::bad_request(format!(
            "{file} is not valid: it must be a JSON object whose providers is an object. \
             Fix it with the files area first"
        ))
    };
    let map = match current {
        None => Map::new(),
        Some(text) => match serde_json::from_str::<Value>(text) {
            Ok(Value::Object(map)) => map,
            _ => return Err(bad()),
        },
    };
    if map.get("providers").is_some_and(|p| !p.is_object()) {
        return Err(bad());
    }
    Ok(map)
}

fn models_text(map: Map<String, Value>) -> ApiResult<String> {
    let sorted: BTreeMap<_, _> = map.into_iter().collect();
    let mut text = serde_json::to_string_pretty(&sorted).map_err(ApiErr::internal)?;
    text.push('\n');
    Ok(text)
}

/// The new `models.json` with one provider set. Other providers and keys stay.
fn models_with(current: Option<&str>, file: &str, id: &str, entry: &Value) -> ApiResult<String> {
    let mut map = models_parse(current, file)?;
    let mut providers = match map.remove("providers") {
        Some(Value::Object(list)) => list,
        _ => Map::new(),
    };
    providers.insert(id.to_owned(), entry.clone());
    map.insert("providers".to_owned(), Value::Object(providers));
    models_text(map)
}

/// The new `models.json` without one provider.
fn models_without(current: Option<&str>, file: &str, id: &str) -> ApiResult<String> {
    let mut map = models_parse(current, file)?;
    let mut providers = match map.remove("providers") {
        Some(Value::Object(list)) => list,
        _ => Map::new(),
    };
    if providers.remove(id).is_none() {
        return Err(ApiErr::not_found("provider"));
    }
    map.insert("providers".to_owned(), Value::Object(providers));
    models_text(map)
}

fn secret_scope(scope: Scope) -> SecretScope {
    match scope {
        Scope::Workspace => SecretScope::Workspace,
        Scope::Instance => SecretScope::Global,
    }
}

/// The metadata of a secret of the layer. `None` when it does not exist. A name is not secret.
async fn secret_meta(
    ctx: &ActionCtx<'_>,
    scope: Scope,
    name: &str,
) -> ApiResult<Option<db::SecretMeta>> {
    let kind = secret_scope(scope);
    let owner = match scope {
        Scope::Workspace => Some(ctx.workspace.id.as_str()),
        Scope::Instance => None,
    };
    let rows = ctx.st.db.list_secrets(kind, owner).await?;
    Ok(rows.into_iter().find(|m| m.name == name))
}

/// Whether the user of the call can change the secrets of the layer.
async fn can_secrets(ctx: &ActionCtx<'_>, scope: Scope) -> ApiResult<bool> {
    Ok(match scope {
        // An instance admin has the right: the gate checked it.
        Scope::Instance => true,
        Scope::Workspace => {
            ctx.st
                .db
                .can(
                    &ctx.user.user_id,
                    Action::ManageSecrets,
                    Some(&ctx.workspace.id),
                )
                .await?
        }
    })
}

async fn rest_put_secret(
    ctx: &ActionCtx<'_>,
    scope: Scope,
    name: &str,
    value: String,
) -> ApiResult<String> {
    let req = PutSecretRequest { value };
    let (headers, _) = match scope {
        Scope::Workspace => {
            secrets::put(
                st(ctx),
                auth(ctx),
                Path((wsid(ctx)?, name.to_owned())),
                Body(req),
            )
            .await?
        }
        Scope::Instance => {
            secrets::put_global(st(ctx), auth(ctx), Path(name.to_owned()), Body(req)).await?
        }
    };
    Ok(sync_of(&headers).to_owned())
}

async fn rest_delete_secret(ctx: &ActionCtx<'_>, scope: Scope, name: &str) -> ApiResult<String> {
    let (_, headers) = match scope {
        Scope::Workspace => {
            secrets::delete(st(ctx), auth(ctx), Path((wsid(ctx)?, name.to_owned()))).await?
        }
        Scope::Instance => {
            secrets::delete_global(st(ctx), auth(ctx), Path(name.to_owned())).await?
        }
    };
    Ok(sync_of(&headers).to_owned())
}

/// The host of a URL for the dialog and the record. It has no user, no path and no query,
/// because they can hold a key.
fn endpoint(base_url: &str) -> ApiResult<String> {
    let url = url::Url::parse(base_url.trim())
        .map_err(|_| ApiErr::bad_request("base_url is not a valid URL"))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(ApiErr::bad_request("base_url must use http or https"));
    }
    let host = url
        .host_str()
        .ok_or_else(|| ApiErr::bad_request("base_url has no host"))?;
    Ok(match url.port() {
        Some(port) => format!("{}://{host}:{port}", url.scheme()),
        None => format!("{}://{host}", url.scheme()),
    })
}

async fn plan_providers(ctx: &ActionCtx<'_>, key: &Key<'_>, args: &Value) -> ApiResult<Plan> {
    match key.action {
        "list" => {
            parse::<NoArgs>(args, "no arguments")?;
            Ok(plain("-"))
        }
        "set" => plan_entry_set(ctx, key, args, &MODELS_FILE).await,
        "delete" => plan_entry_delete(ctx, key, args, &MODELS_FILE).await,
        "discover" => {
            let a: Discover = parse(args, "base_url, api_key (optional)")?;
            if a.base_url.trim().is_empty() {
                return Err(ApiErr::bad_request("base_url is empty"));
            }
            let host = endpoint(&a.base_url)?;
            let key_note = if a.api_key.is_some() {
                "The key that you gave goes to this host as a bearer token."
            } else {
                "No key is sent."
            };
            Ok(dialog(
                format!("discover:{host}"),
                "Ask an endpoint for its models?",
                format!(
                    "The workspace container will ask {host} for its list of models. \
                     The container can reach hosts that you cannot. {key_note} \
                     The call changes no setting."
                ),
                Value::Null,
            ))
        }
        _ => Err(unknown(key)),
    }
}

async fn run_providers(
    ctx: &ActionCtx<'_>,
    key: &Key<'_>,
    args: &Value,
    plan: &Plan,
) -> ApiResult<Value> {
    match key.action {
        "list" => list_entries(ctx, key, &MODELS_FILE).await,
        "set" => run_entry_set(ctx, key, args, plan, &MODELS_FILE).await,
        "delete" => run_entry_delete(ctx, key, args, plan, &MODELS_FILE).await,
        "discover" => {
            let a: Discover = parse(args, "base_url, api_key (optional)")?;
            // The route never reads a stored key. It sends only the key of this call.
            let Json(models) = pi_settings::provider_models(
                st(ctx),
                auth(ctx),
                Path(wsid(ctx)?),
                Body(ProviderModelsRequest {
                    base_url: a.base_url,
                    api_key: a.api_key,
                }),
            )
            .await?;
            Ok(json!({"model_ids": models.model_ids}))
        }
        _ => Err(unknown(key)),
    }
}

// ---- provider entries: `models.json` and `perry-providers.json` ----

/// A file of provider entries. `models.json` lists providers with their models by hand.
/// `perry-providers.json` lists the providers that discover their models (WI-141). Both have
/// the shape `{"providers": {"<id>": {...}}}` and the key in the secret `provider.<id>`. The
/// plan and the run use one code for both files.
struct EntryFile {
    path: &'static str,
    /// The other file of the pair. A provider id must be in one of the two files only.
    other: &'static str,
    /// The word for the dialog.
    noun: &'static str,
    /// The word for the target of the record.
    kind: &'static str,
    discovery: bool,
}

const MODELS_FILE: EntryFile = EntryFile {
    path: MODELS_PATH,
    other: DISCOVERY_PATH,
    noun: "provider",
    kind: "provider",
    discovery: false,
};

const DISCOVERY_FILE: EntryFile = EntryFile {
    path: DISCOVERY_PATH,
    other: MODELS_PATH,
    noun: "discovery provider",
    kind: "discovery_provider",
    discovery: true,
};

const DISCOVERY_PATH: &str = "perry-providers.json";

/// The extra checks of an entry of `perry-providers.json`.
fn check_discovery_entry(entry: &Value) -> ApiResult<()> {
    let bad = |text: &str| Err(ApiErr::bad_request(text.to_owned()));
    let Some(map) = entry.as_object() else {
        return bad("provider must be a JSON object");
    };
    // The page writes `key: "none"` for a server that needs no key. Never a real key.
    if map.get("key").is_some_and(|k| k != "none") {
        return bad(
            "a discovery provider has no key in the entry. Give api_key, which goes into a \
             secret. The placeholder \"none\" is allowed for a server that needs no key",
        );
    }
    let Some(base) = map.get("baseUrl").and_then(Value::as_str) else {
        return bad("a discovery provider needs baseUrl (a string)");
    };
    endpoint(base)?;
    // A key can hide in any query name or in a fragment. The path is shown as it is, so a key
    // must not be in it either: the tool text says so.
    if let Ok(url) = url::Url::parse(base.trim())
        && (url.query().is_some() || url.fragment().is_some())
    {
        return bad(
            "baseUrl has no query and no fragment, because they can hold a key. \
             Give api_key, which goes into a secret",
        );
    }
    for name in ["name", "api"] {
        if map.get(name).is_some_and(|v| !v.is_string()) {
            return bad(&format!("{name} must be a string"));
        }
    }
    for name in ["include", "exclude"] {
        if let Some(list) = map.get(name)
            && !list
                .as_array()
                .is_some_and(|l| l.iter().all(Value::is_string))
        {
            return bad(&format!("{name} must be a list of strings"));
        }
    }
    for name in ["defaults", "overrides", "headers"] {
        if map.get(name).is_some_and(|v| !v.is_object()) {
            return bad(&format!("{name} must be a JSON object"));
        }
    }
    Ok(())
}

fn check_entry(file: &EntryFile, entry: &Value) -> ApiResult<()> {
    check_provider_entry(entry)?;
    if file.discovery {
        check_discovery_entry(entry)?;
    }
    Ok(())
}

/// Whether a file of the layer has a provider with this id. A file that is not valid has none.
fn has_entry(content: Option<&str>, file: &str, id: &str) -> bool {
    models_parse(content, file)
        .ok()
        .and_then(|map| map.get("providers").and_then(|p| p.get(id).cloned()))
        .is_some()
}

async fn list_entries(ctx: &ActionCtx<'_>, key: &Key<'_>, file: &EntryFile) -> ApiResult<Value> {
    let layer = Layer::of(ctx, key.scope);
    let row = get_row(ctx, &layer, file.path).await?;
    let map = models_parse(row.as_ref().map(|f| f.content.as_str()), file.path)?;
    let mut value = Value::Object(map);
    redact_models(&mut value);
    if file.discovery {
        redact_discovery_urls(&mut value);
    }
    let providers = value
        .get("providers")
        .cloned()
        .unwrap_or_else(|| Value::Object(Map::new()));
    let with_keys = can_secrets(ctx, key.scope).await?;
    let mut out = Vec::new();
    for (id, entry) in providers.as_object().into_iter().flatten() {
        let mut item = json!({"id": id, "provider": entry});
        if with_keys && let Ok(name) = provider_secret_name(id) {
            let set = secret_meta(ctx, key.scope, &name).await?.is_some();
            item["key_secret_set"] = json!(set);
        }
        out.push(item);
    }
    Ok(json!({"providers": out, "revision": row.as_ref().map(|f| f.revision)}))
}

async fn plan_entry_set(
    ctx: &ActionCtx<'_>,
    key: &Key<'_>,
    args: &Value,
    file: &EntryFile,
) -> ApiResult<Plan> {
    let layer = Layer::of(ctx, key.scope);
    let a: SetProvider = parse(args, "id, provider, api_key (optional)")?;
    let secret = provider_secret_name(&a.id)?;
    check_entry(file, &a.provider)?;
    let mut note = String::new();
    let mut key_state = Value::Null;
    if let Some(value) = &a.api_key {
        rules::check_secret_value(&rules::SecretKind::Provider(a.id.clone()), value)
            .map_err(ApiErr::bad_request)?;
        if !can_secrets(ctx, key.scope).await? {
            return Err(ApiErr::forbidden(
                "the user of this session cannot change secrets, so it cannot set a key",
            ));
        }
        let meta = secret_meta(ctx, key.scope, &secret).await?;
        note = format!("Key: set the secret {secret}. The value is not shown.");
        key_state = json!({"updated_at": meta.map(|m| m.updated_at)});
    }
    let other = get_row(ctx, &layer, file.other).await?;
    if has_entry(
        other.as_ref().map(|f| f.content.as_str()),
        file.other,
        &a.id,
    ) {
        return Err(ApiErr::bad_request(format!(
            "the id {} is in {} of this layer. A provider id must be in one of the two files only",
            cut(&a.id, 80),
            file.other
        )));
    }
    let old = get_row(ctx, &layer, file.path).await?;
    let new = models_with(
        old.as_ref().map(|f| f.content.as_str()),
        file.path,
        &a.id,
        &a.provider,
    )?;
    if file.discovery
        && let Some(base) = a.provider.get("baseUrl").and_then(Value::as_str)
    {
        note = format!("Endpoint: {}\n{note}", endpoint(base)?);
    }
    let mut plan = file_dialog(
        key.scope,
        file.path,
        format!(
            "Set the {} {} {}?",
            key.scope.label(),
            file.noun,
            cut(&a.id, 80)
        ),
        old.as_ref(),
        Some(&new),
        note.trim(),
        json!({"revision": old.as_ref().map(|f| f.revision),
            "other": other.as_ref().map(|f| f.revision), "key": key_state}),
    );
    plan.target = format!("{}:{}:{}", key.scope.label(), file.kind, a.id);
    Ok(plan)
}

async fn run_entry_set(
    ctx: &ActionCtx<'_>,
    key: &Key<'_>,
    args: &Value,
    plan: &Plan,
    file: &EntryFile,
) -> ApiResult<Value> {
    let layer = Layer::of(ctx, key.scope);
    let a: SetProvider = parse(args, "id, provider, api_key (optional)")?;
    let secret = provider_secret_name(&a.id)?;
    // One set at a time, so that two sets of the same id in the two areas cannot both pass
    // the check of the other file. The route takes the layer lock itself, so this lock is a
    // separate one. A writer that is not this tool (the page) can still write in the window.
    static ENTRY_SET_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _guard = ENTRY_SET_LOCK.lock().await;
    let now = get_row(ctx, &layer, file.path).await?;
    let other = get_row(ctx, &layer, file.other).await?;
    if now.as_ref().map(|f| f.revision) != planned_revision(plan)
        || other.as_ref().map(|f| f.revision) != plan.data["other"].as_i64()
    {
        return Err(changed());
    }
    // The key is checked before the first write, so a conflict changes nothing.
    if a.api_key.is_some() {
        let meta = secret_meta(ctx, key.scope, &secret).await?;
        let planned = plan.data["key"]["updated_at"].as_str();
        if meta.as_ref().map(|m| m.updated_at.as_str()) != planned {
            return Err(changed());
        }
    }
    let new = models_with(
        now.as_ref().map(|f| f.content.as_str()),
        file.path,
        &a.id,
        &a.provider,
    )?;
    let mut out = rest_put_file(ctx, key.scope, file.path, new, planned_revision(plan)).await?;
    if let Some(value) = a.api_key {
        match rest_put_secret(ctx, key.scope, &secret, value).await {
            Ok(sync) => {
                out["key_secret"] = json!(secret);
                if sync != "ok" {
                    out["sync"] = json!(sync);
                }
            }
            Err(err) => {
                return Err(ApiErr::new(
                    err.status,
                    err.code,
                    format!(
                        "{} changed, but the key was not saved ({}). \
                         Set the secret {secret} with the secrets area",
                        file.path, err.message
                    ),
                ));
            }
        }
    }
    Ok(out)
}

async fn plan_entry_delete(
    ctx: &ActionCtx<'_>,
    key: &Key<'_>,
    args: &Value,
    file: &EntryFile,
) -> ApiResult<Plan> {
    let layer = Layer::of(ctx, key.scope);
    let a: IdArg = parse(args, "id")?;
    let secret = provider_secret_name(&a.id)?;
    let old = get_row(ctx, &layer, file.path).await?;
    let new = models_without(old.as_ref().map(|f| f.content.as_str()), file.path, &a.id)?;
    let meta = secret_meta(ctx, key.scope, &secret).await?;
    let delete_key = meta.is_some() && can_secrets(ctx, key.scope).await?;
    let note = if delete_key {
        format!("Key: delete the secret {secret}.")
    } else if meta.is_some() {
        format!("The secret {secret} stays, because this user cannot change secrets.")
    } else {
        String::new()
    };
    let mut plan = file_dialog(
        key.scope,
        file.path,
        format!(
            "Delete the {} {} {}?",
            key.scope.label(),
            file.noun,
            cut(&a.id, 80)
        ),
        old.as_ref(),
        Some(&new),
        &note,
        json!({"revision": old.as_ref().map(|f| f.revision),
            "key": if delete_key {json!({"updated_at": meta.map(|m| m.updated_at)})}
                else {Value::Null}}),
    );
    plan.target = format!("{}:{}:{}", key.scope.label(), file.kind, a.id);
    Ok(plan)
}

async fn run_entry_delete(
    ctx: &ActionCtx<'_>,
    key: &Key<'_>,
    args: &Value,
    plan: &Plan,
    file: &EntryFile,
) -> ApiResult<Value> {
    let layer = Layer::of(ctx, key.scope);
    let a: IdArg = parse(args, "id")?;
    let secret = provider_secret_name(&a.id)?;
    let now = get_row(ctx, &layer, file.path).await?;
    if now.as_ref().map(|f| f.revision) != planned_revision(plan) {
        return Err(changed());
    }
    let delete_key = !plan.data["key"].is_null();
    if delete_key {
        let meta = secret_meta(ctx, key.scope, &secret).await?;
        let planned = plan.data["key"]["updated_at"].as_str();
        if meta.as_ref().map(|m| m.updated_at.as_str()) != planned {
            return Err(changed());
        }
    }
    let new = models_without(now.as_ref().map(|f| f.content.as_str()), file.path, &a.id)?;
    let mut out = rest_put_file(ctx, key.scope, file.path, new, planned_revision(plan)).await?;
    if delete_key {
        match rest_delete_secret(ctx, key.scope, &secret).await {
            Ok(_) => out["key_secret_deleted"] = json!(secret),
            Err(err) if err.status == StatusCode::NOT_FOUND => {}
            Err(err) => {
                return Err(ApiErr::new(
                    err.status,
                    err.code,
                    format!(
                        "the provider was removed from {}, but the key was not deleted ({}). \
                         Delete the secret {secret} with the secrets area",
                        file.path, err.message
                    ),
                ));
            }
        }
    }
    Ok(out)
}

// ---- discovery providers ----

async fn plan_discovery_providers(
    ctx: &ActionCtx<'_>,
    key: &Key<'_>,
    args: &Value,
) -> ApiResult<Plan> {
    let layer = Layer::of(ctx, key.scope);
    match key.action {
        "list" => {
            parse::<NoArgs>(args, "no arguments")?;
            Ok(plain("-"))
        }
        "set" => plan_entry_set(ctx, key, args, &DISCOVERY_FILE).await,
        "delete" => plan_entry_delete(ctx, key, args, &DISCOVERY_FILE).await,
        "refresh" => {
            let a: IdArg = parse(args, "id")?;
            provider_secret_name(&a.id)?;
            let row = get_row(ctx, &layer, DISCOVERY_PATH).await?;
            let map = models_parse(row.as_ref().map(|f| f.content.as_str()), DISCOVERY_PATH)?;
            let entry = map
                .get("providers")
                .and_then(|p| p.get(&a.id))
                .ok_or_else(|| ApiErr::not_found("discovery provider"))?;
            // The URL has no credentials: `set` refuses them. A file that was written by hand
            // can have them, so the dialog shows the host only.
            let host = entry
                .get("baseUrl")
                .and_then(Value::as_str)
                .and_then(|u| endpoint(u).ok())
                .unwrap_or_else(|| "(no valid base URL)".to_owned());
            Ok(dialog(
                format!("{}:{}:{}", key.scope.label(), DISCOVERY_FILE.kind, a.id),
                format!("Discover the models of {} again?", cut(&a.id, 80)),
                format!(
                    "Provider: {}\nEndpoint: {host}\n\nThe workspace container will ask the \
                     endpoint for its list of models, with the stored key if there is one. \
                     The call changes no setting.",
                    cut(&a.id, 80)
                ),
                json!({"revision": row.as_ref().map(|f| f.revision)}),
            ))
        }
        _ => Err(unknown(key)),
    }
}

async fn run_discovery_providers(
    ctx: &ActionCtx<'_>,
    key: &Key<'_>,
    args: &Value,
    plan: &Plan,
) -> ApiResult<Value> {
    let layer = Layer::of(ctx, key.scope);
    match key.action {
        "list" => list_entries(ctx, key, &DISCOVERY_FILE).await,
        "set" => run_entry_set(ctx, key, args, plan, &DISCOVERY_FILE).await,
        "delete" => run_entry_delete(ctx, key, args, plan, &DISCOVERY_FILE).await,
        "refresh" => {
            let a: IdArg = parse(args, "id")?;
            let now = get_row(ctx, &layer, DISCOVERY_PATH).await?;
            if now.as_ref().map(|f| f.revision) != planned_revision(plan) {
                return Err(changed());
            }
            // The short pi process of the model list loads the Perry extension. The
            // extension reads the key of the provider in the container and fetches the models
            // again. The server never reads the key here, and the answer has no key. On a
            // failed fetch the extension can give its last list from the cache.
            let Json(list) = crate::api::models::list(st(ctx), auth(ctx), Path(wsid(ctx)?)).await?;
            let models: Vec<Value> = list
                .items
                .iter()
                .filter(|m| m.provider == a.id)
                .map(|m| {
                    json!({"id": m.id, "name": m.name, "reasoning": m.reasoning,
                        "input": m.input})
                })
                .collect();
            let mut out = json!({"provider": a.id, "model_count": models.len(), "models": models,
                "note": "The list comes from the workspace container. If the endpoint failed, \
                    it can be the last good list. A running session keeps its old list \
                    until it restarts."});
            if key.scope == Scope::Instance {
                out["note"] = json!(
                    "The list is the one of the workspace of this session. \
                    The workspace can have its own provider with the same id."
                );
            }
            Ok(out)
        }
        _ => Err(unknown(key)),
    }
}

// ---- env ----

fn check_env_name(name: &str) -> ApiResult<()> {
    env::check_name(name).map_err(|e| match e {
        env::NameError::Invalid => {
            ApiErr::bad_request("the name is not valid (letters, digits and `_`, at most 128)")
        }
        env::NameError::Reserved => ApiErr::bad_request("the name is reserved"),
    })
}

async fn env_snapshot(ctx: &ActionCtx<'_>, scope: Scope) -> ApiResult<db::EnvList> {
    let owner = match scope {
        Scope::Workspace => Some(ctx.workspace.id.as_str()),
        Scope::Instance => None,
    };
    Ok(ctx.st.db.list_env(owner).await?)
}

/// The own rows after a change. `value: None` unsets a name (a workspace) or removes it (the
/// instance).
fn env_rows_after(scope: Scope, rows: &[EnvRow], name: &str, value: Option<&str>) -> Vec<EnvRow> {
    let mut out: Vec<EnvRow> = rows.iter().filter(|r| r.name != name).cloned().collect();
    match (value, scope) {
        (Some(v), _) => out.push(EnvRow {
            name: name.to_owned(),
            value: Some(v.to_owned()),
            unset: false,
        }),
        (None, Scope::Workspace) => out.push(EnvRow {
            name: name.to_owned(),
            value: None,
            unset: true,
        }),
        (None, Scope::Instance) => {}
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

async fn plan_env(ctx: &ActionCtx<'_>, key: &Key<'_>, args: &Value) -> ApiResult<Plan> {
    match key.action {
        "get" => {
            parse::<NoArgs>(args, "no arguments")?;
            Ok(plain("-"))
        }
        "set" => {
            let a: EnvSet = parse(args, "name, value")?;
            check_env_name(&a.name)?;
            if a.value.contains('\0') || a.value.len() > env::MAX_VALUE_BYTES {
                return Err(ApiErr::bad_request("the value is not valid or too long"));
            }
            let list = env_snapshot(ctx, key.scope).await?;
            let exists = list.rows.iter().any(|r| r.name == a.name && !r.unset);
            // The dialog has the name and the size. The value can hold a key, so it is not
            // shown. The user can read the variables in the app.
            Ok(dialog(
                format!("{}:env:{}", key.scope.label(), a.name),
                format!("Set the {} variable {}?", key.scope.label(), a.name),
                format!(
                    "{} environment: {} the variable {} (a value of {} bytes). \
                     The value is not shown here.",
                    label(key.scope),
                    if exists { "replace" } else { "add" },
                    a.name,
                    a.value.len()
                ),
                json!({"revision": list.revision}),
            ))
        }
        "unset" => {
            let a: NameArg = parse(args, "name")?;
            check_env_name(&a.name)?;
            let list = env_snapshot(ctx, key.scope).await?;
            if key.scope == Scope::Instance && !list.rows.iter().any(|r| r.name == a.name) {
                return Err(ApiErr::not_found("variable"));
            }
            let what = match key.scope {
                Scope::Workspace => {
                    "unset the variable (it is not in the environment of this workspace)"
                }
                Scope::Instance => "remove the variable",
            };
            Ok(dialog(
                format!("{}:env:{}", key.scope.label(), a.name),
                format!("Unset the {} variable {}?", key.scope.label(), a.name),
                format!("{} environment: {what} {}.", label(key.scope), a.name),
                json!({"revision": list.revision}),
            ))
        }
        _ => Err(unknown(key)),
    }
}

async fn run_env(
    ctx: &ActionCtx<'_>,
    key: &Key<'_>,
    args: &Value,
    plan: &Plan,
) -> ApiResult<Value> {
    match key.action {
        "get" => match key.scope {
            Scope::Workspace => {
                let Json(v) =
                    env_settings::get_workspace(st(ctx), auth(ctx), Path(wsid(ctx)?)).await?;
                val(&v)
            }
            Scope::Instance => {
                let Json(v) = env_settings::get_global(st(ctx), auth(ctx)).await?;
                val(&v)
            }
        },
        "set" | "unset" => {
            let (name, value) = if key.action == "set" {
                let a: EnvSet = parse(args, "name, value")?;
                (a.name, Some(a.value))
            } else {
                let a: NameArg = parse(args, "name")?;
                (a.name, None)
            };
            let list = env_snapshot(ctx, key.scope).await?;
            if Some(list.revision) != plan.data.get("revision").and_then(Value::as_i64) {
                return Err(changed());
            }
            let rows = env_rows_after(key.scope, &list.rows, &name, value.as_deref());
            let revision = u64::try_from(list.revision).map_err(|_| changed())?;
            let (headers, new_revision) = match key.scope {
                Scope::Workspace => {
                    let items = rows
                        .into_iter()
                        .map(|r| WorkspaceEnvVar {
                            name: r.name,
                            value: r.value,
                            unset: r.unset,
                        })
                        .collect();
                    let (h, Json(v)) = env_settings::put_workspace(
                        st(ctx),
                        auth(ctx),
                        Path(wsid(ctx)?),
                        Body(PutWorkspaceEnv { items, revision }),
                    )
                    .await
                    .map_err(target_changed)?;
                    (h, v.revision)
                }
                Scope::Instance => {
                    let items = rows
                        .into_iter()
                        .map(|r| EnvVar {
                            name: r.name,
                            value: r.value.unwrap_or_default(),
                        })
                        .collect();
                    let (h, Json(v)) = env_settings::put_global(
                        st(ctx),
                        auth(ctx),
                        Body(PutGlobalEnv { items, revision }),
                    )
                    .await
                    .map_err(target_changed)?;
                    (h, v.revision)
                }
            };
            Ok(json!({"name": name, "revision": new_revision, "sync": sync_of(&headers)}))
        }
        _ => Err(unknown(key)),
    }
}

// ---- secrets ----

async fn plan_secrets(ctx: &ActionCtx<'_>, key: &Key<'_>, args: &Value) -> ApiResult<Plan> {
    match key.action {
        "list" => {
            parse::<NoArgs>(args, "no arguments")?;
            Ok(plain("-"))
        }
        "set" => {
            let a: SecretSet = parse(args, "name, value")?;
            let kind = rules::check_secret_name(&a.name).map_err(ApiErr::bad_request)?;
            rules::check_secret_value(&kind, &a.value).map_err(ApiErr::bad_request)?;
            let meta = secret_meta(ctx, key.scope, &a.name).await?;
            Ok(dialog(
                format!("{}:secret:{}", key.scope.label(), a.name),
                format!("Set the {} secret {}?", key.scope.label(), a.name),
                format!(
                    "{} secret: {} {}. The value is not shown.",
                    label(key.scope),
                    if meta.is_some() { "replace" } else { "add" },
                    a.name
                ),
                json!({"updated_at": meta.map(|m| m.updated_at)}),
            ))
        }
        "delete" => {
            let a: NameArg = parse(args, "name")?;
            rules::check_secret_name(&a.name).map_err(ApiErr::bad_request)?;
            let meta = secret_meta(ctx, key.scope, &a.name)
                .await?
                .ok_or_else(|| ApiErr::not_found("secret"))?;
            Ok(dialog(
                format!("{}:secret:{}", key.scope.label(), a.name),
                format!("Delete the {} secret {}?", key.scope.label(), a.name),
                format!("{} secret: delete {}.", label(key.scope), a.name),
                json!({"updated_at": meta.updated_at}),
            ))
        }
        _ => Err(unknown(key)),
    }
}

async fn run_secrets(
    ctx: &ActionCtx<'_>,
    key: &Key<'_>,
    args: &Value,
    plan: &Plan,
) -> ApiResult<Value> {
    match key.action {
        "list" => {
            let list = match key.scope {
                Scope::Workspace => secrets::list(st(ctx), auth(ctx), Path(wsid(ctx)?)).await?,
                Scope::Instance => secrets::list_global(st(ctx), auth(ctx)).await?,
            };
            let names: Vec<Value> = list
                .0
                .items
                .iter()
                .map(|s| json!({"name": s.name, "updated_at": s.updated_at}))
                .collect();
            Ok(json!({"secrets": names,
                "note": "Names only. A value is never read back."}))
        }
        "set" => {
            let a: SecretSet = parse(args, "name, value")?;
            let meta = secret_meta(ctx, key.scope, &a.name).await?;
            let planned = plan.data["updated_at"].as_str();
            if meta.as_ref().map(|m| m.updated_at.as_str()) != planned {
                return Err(changed());
            }
            let sync = rest_put_secret(ctx, key.scope, &a.name, a.value).await?;
            Ok(json!({"name": a.name, "set": true, "sync": sync}))
        }
        "delete" => {
            let a: NameArg = parse(args, "name")?;
            let meta = secret_meta(ctx, key.scope, &a.name)
                .await?
                .ok_or_else(|| ApiErr::not_found("secret"))?;
            if Some(meta.updated_at.as_str()) != plan.data["updated_at"].as_str() {
                return Err(changed());
            }
            let sync = rest_delete_secret(ctx, key.scope, &a.name).await?;
            Ok(json!({"name": a.name, "deleted": true, "sync": sync}))
        }
        _ => Err(unknown(key)),
    }
}

// ---- projects ----

/// A project of this workspace, by id or by slug.
async fn find_project(ctx: &ActionCtx<'_>, text: &str) -> ApiResult<db::Project> {
    let by_id = ctx.st.db.get_project(text).await?;
    let row = match by_id {
        Some(row) => Some(row),
        None => {
            ctx.st
                .db
                .get_project_by_slug(&ctx.workspace.id, text)
                .await?
        }
    };
    row.filter(|p| p.workspace_id == ctx.workspace.id)
        .ok_or_else(|| ApiErr::not_found("project"))
}

fn project_state(p: &db::Project) -> Value {
    json!({"id": p.id, "name": p.name, "default_branch": p.default_branch,
        "archived": p.archived_at.is_some()})
}

fn project_pid(p: &db::Project) -> ApiResult<ProjectId> {
    mapping::id(&p.id)
}

async fn plan_projects(ctx: &ActionCtx<'_>, key: &Key<'_>, args: &Value) -> ApiResult<Plan> {
    match key.action {
        "list" => {
            parse::<NoArgs>(args, "no arguments")?;
            Ok(plain("-"))
        }
        "branches" => {
            let a: Branches = parse(args, "project, q (optional), limit (optional)")?;
            let p = find_project(ctx, &a.project).await?;
            Ok(plain(format!("project:{}", p.slug)))
        }
        "add" => {
            let a: ProjectAdd = parse(args, "slug, name, git_url, default_branch (optional)")?;
            validate_slug(&a.slug)?;
            validate_ref("git_url", &a.git_url)?;
            if let Some(branch) = &a.default_branch {
                validate_ref("default_branch", branch)?;
            }
            if a.name.trim().is_empty() {
                return Err(ApiErr::bad_request("name must not be empty"));
            }
            if ctx
                .st
                .db
                .get_project_by_slug(&ctx.workspace.id, &a.slug)
                .await?
                .is_some()
            {
                return Err(ApiErr::conflict("a project with this slug exists"));
            }
            Ok(plain(format!("project:{}", a.slug)))
        }
        "update" => {
            let a: ProjectUpdate =
                parse(args, "project, name (optional), default_branch (optional)")?;
            if a.name.is_none() && a.default_branch.is_none() {
                return Err(ApiErr::bad_request("give a name or a default_branch"));
            }
            let p = find_project(ctx, &a.project).await?;
            Ok(Plan {
                data: project_state(&p),
                ..plain(format!("project:{}", p.slug))
            })
        }
        "archive" | "delete" => {
            let a: ProjectRef = parse(args, "project")?;
            let p = find_project(ctx, &a.project).await?;
            let mut plan = Plan {
                data: project_state(&p),
                ..plain(format!("project:{}", p.slug))
            };
            if key.action == "delete" {
                plan.title = format!("Delete the project {}?", cut(&p.name, 80));
                plan.message = format!(
                    "Delete the project {} ({}) from this workspace. \
                     The server archives the project. The files stay in the workspace container. \
                     Sessions of the project keep their history.",
                    cut(&p.name, 80),
                    p.slug
                );
            }
            Ok(plan)
        }
        _ => Err(unknown(key)),
    }
}

async fn run_projects(
    ctx: &ActionCtx<'_>,
    key: &Key<'_>,
    args: &Value,
    plan: &Plan,
) -> ApiResult<Value> {
    match key.action {
        "list" => {
            let Json(list) = projects::list(st(ctx), auth(ctx), Path(wsid(ctx)?)).await?;
            val(&list)
        }
        "branches" => {
            let a: Branches = parse(args, "project, q (optional), limit (optional)")?;
            let p = find_project(ctx, &a.project).await?;
            let Json(list) = projects::branches(
                st(ctx),
                auth(ctx),
                Path(project_pid(&p)?),
                Query(BranchesQuery {
                    q: a.q,
                    limit: a.limit,
                }),
            )
            .await?;
            val(&list)
        }
        "add" => {
            let a: ProjectAdd = parse(args, "slug, name, git_url, default_branch (optional)")?;
            let (_, Json(p)) = projects::create(
                st(ctx),
                auth(ctx),
                Path(wsid(ctx)?),
                Body(CreateProjectRequest {
                    slug: a.slug,
                    name: a.name,
                    git_url: Some(a.git_url),
                    default_branch: a.default_branch,
                }),
            )
            .await?;
            val(&p)
        }
        "update" | "archive" | "delete" => {
            let reference = match key.action {
                "update" => parse::<ProjectUpdate>(args, "project, name, default_branch")?.project,
                _ => parse::<ProjectRef>(args, "project")?.project,
            };
            let p = find_project(ctx, &reference).await?;
            // The project must be the one of the plan.
            if project_state(&p) != plan.data {
                return Err(changed());
            }
            let pid = project_pid(&p)?;
            match key.action {
                "update" => {
                    let a: ProjectUpdate = parse(args, "project, name, default_branch")?;
                    let Json(row) = projects::update(
                        st(ctx),
                        auth(ctx),
                        Path(pid),
                        Body(UpdateProjectRequest {
                            name: a.name,
                            default_branch: a.default_branch,
                            archived: None,
                        }),
                    )
                    .await?;
                    val(&row)
                }
                "archive" => {
                    let Json(row) = projects::update(
                        st(ctx),
                        auth(ctx),
                        Path(pid),
                        Body(UpdateProjectRequest {
                            name: None,
                            default_branch: None,
                            archived: Some(true),
                        }),
                    )
                    .await?;
                    val(&row)
                }
                _ => {
                    let _ = projects::delete(st(ctx), auth(ctx), Path(pid)).await?;
                    Ok(json!({"deleted": p.slug, "archived": true}))
                }
            }
        }
        _ => Err(unknown(key)),
    }
}

// ---- links ----

async fn plan_links(ctx: &ActionCtx<'_>, key: &Key<'_>, args: &Value) -> ApiResult<Plan> {
    match key.action {
        "list" => {
            parse::<NoArgs>(args, "no arguments")?;
            Ok(plain("-"))
        }
        "create" => {
            let a: LinkCreate = parse(args, "workspace (an id or a slug)")?;
            let other = match ctx.st.db.get_workspace(&a.workspace).await? {
                Some(w) => Some(w),
                None => ctx.st.db.get_workspace_by_slug(&a.workspace).await?,
            };
            // A workspace that the user cannot see is not found, as in the route.
            let other = match other {
                Some(w)
                    if ctx
                        .st
                        .db
                        .can(&ctx.user.user_id, Action::View, Some(&w.id))
                        .await? =>
                {
                    w
                }
                _ => return Err(ApiErr::not_found("workspace")),
            };
            if other.id == ctx.workspace.id {
                return Err(ApiErr::bad_request("a workspace cannot link to itself"));
            }
            if !ctx
                .st
                .db
                .can(&ctx.user.user_id, Action::ManageMembers, Some(&other.id))
                .await?
            {
                return Err(ApiErr::forbidden(
                    "the user of this session must be an owner of both workspaces",
                ));
            }
            let linked = ctx
                .st
                .db
                .list_workspace_links(&ctx.workspace.id)
                .await?
                .iter()
                .any(|l| l.other(&ctx.workspace.id) == Some(other.id.as_str()));
            if linked {
                return Err(ApiErr::conflict("these workspaces are linked already"));
            }
            Ok(dialog(
                format!("link:{}", other.slug),
                "Link two workspaces?",
                format!(
                    "Link this workspace with the workspace {} ({}). Sessions of each workspace \
                     can then list the sessions of the other and send messages to them.",
                    cut(&other.name, 80),
                    other.slug
                ),
                json!({"other": other.id}),
            ))
        }
        "remove" => {
            let a: LinkRemove = parse(args, "link")?;
            let row = ctx
                .st
                .db
                .get_workspace_link(&a.link)
                .await?
                .filter(|l| l.other(&ctx.workspace.id).is_some())
                .ok_or_else(|| ApiErr::not_found("link"))?;
            let other_id = row.other(&ctx.workspace.id).unwrap_or_default().to_owned();
            let other = ctx
                .st
                .db
                .get_workspace(&other_id)
                .await?
                .ok_or_else(|| ApiErr::not_found("workspace"))?;
            // The route needs the right in one of the two workspaces.
            let here = ctx
                .st
                .db
                .can(
                    &ctx.user.user_id,
                    Action::ManageMembers,
                    Some(&ctx.workspace.id),
                )
                .await?;
            let there = here
                || ctx
                    .st
                    .db
                    .can(&ctx.user.user_id, Action::ManageMembers, Some(&other_id))
                    .await?;
            if !there {
                return Err(ApiErr::forbidden(
                    "the user of this session must be an owner of one of the linked workspaces",
                ));
            }
            Ok(dialog(
                format!("link:{}", row.id),
                "Remove the link between two workspaces?",
                format!(
                    "Remove the link between this workspace and the workspace {} ({}). \
                     Sessions can no longer message each other.",
                    cut(&other.name, 80),
                    other.slug
                ),
                json!({"link": row.id, "a": row.workspace_a, "b": row.workspace_b}),
            ))
        }
        _ => Err(unknown(key)),
    }
}

async fn run_links(
    ctx: &ActionCtx<'_>,
    key: &Key<'_>,
    args: &Value,
    plan: &Plan,
) -> ApiResult<Value> {
    match key.action {
        "list" => {
            let Json(list) = workspace_links::list(st(ctx), auth(ctx), Path(wsid(ctx)?)).await?;
            val(&list)
        }
        "create" => {
            let other = plan.data["other"].as_str().unwrap_or_default();
            let (_, Json(link)) = workspace_links::create(
                st(ctx),
                auth(ctx),
                Path(wsid(ctx)?),
                Body(CreateWorkspaceLinkRequest {
                    workspace_id: mapping::id(other)?,
                }),
            )
            .await?;
            val(&link)
        }
        "remove" => {
            let a: LinkRemove = parse(args, "link")?;
            let row = ctx
                .st
                .db
                .get_workspace_link(&a.link)
                .await?
                .filter(|l| l.other(&ctx.workspace.id).is_some())
                .ok_or_else(|| ApiErr::not_found("link"))?;
            if plan.data["link"] != row.id
                || plan.data["a"] != row.workspace_a
                || plan.data["b"] != row.workspace_b
            {
                return Err(changed());
            }
            workspace_links::delete(st(ctx), auth(ctx), Path((wsid(ctx)?, row.id.clone()))).await?;
            Ok(json!({"removed": row.id}))
        }
        _ => Err(unknown(key)),
    }
}

// ---- ssh keys (WI-168) ----

/// The level of an SSH key.
#[derive(Clone, Copy, PartialEq, Eq)]
enum KeyLevel {
    Instance,
    Workspace,
    User,
}

impl KeyLevel {
    fn of(scope: Scope) -> Self {
        match scope {
            Scope::Workspace => KeyLevel::Workspace,
            Scope::Instance => KeyLevel::Instance,
        }
    }

    fn label(self) -> &'static str {
        match self {
            KeyLevel::Instance => "instance",
            KeyLevel::Workspace => "workspace",
            KeyLevel::User => "user",
        }
    }

    /// Who gets a key of this level (design-v11 section 3.2).
    fn audience(self) -> &'static str {
        match self {
            KeyLevel::Instance => "All sessions of all workspaces get this key.",
            KeyLevel::Workspace => "All sessions of this workspace get this key.",
            KeyLevel::User => "Only your private sessions get this key.",
        }
    }
}

/// A user key works only in a private session. The core refuses the shared level of the
/// `user` rows. This check is the second lock. The user of the call is the owner of the
/// private root session (design-v10 section 3), and the REST handler uses this user.
fn check_key_level(ctx: &ActionCtx<'_>, level: KeyLevel) -> ApiResult<()> {
    if level == KeyLevel::User && !ctx.session.private {
        return Err(ApiErr::forbidden(
            "the SSH keys of a user work only in a private session of that user",
        ));
    }
    Ok(())
}

/// The public data of the keys of a level, from the REST route.
async fn rest_list_keys(ctx: &ActionCtx<'_>, level: KeyLevel) -> ApiResult<Vec<SshKeyInfo>> {
    let Json(list) = match level {
        KeyLevel::Workspace => {
            ssh_routes::list_workspace(st(ctx), auth(ctx), Path(wsid(ctx)?)).await?
        }
        KeyLevel::Instance => ssh_routes::list_global(st(ctx), auth(ctx)).await?,
        KeyLevel::User => ssh_routes::list_user(st(ctx), auth(ctx)).await?,
    };
    Ok(list.items)
}

fn key_target(level: KeyLevel, name: &str) -> String {
    format!("{}:ssh_key:{name}", level.label())
}

fn key_data(key: &SshKeyInfo) -> ApiResult<Value> {
    Ok(json!({"fingerprint": key.fingerprint, "updated_at": val(&key.updated_at)?}))
}

async fn plan_ssh_keys(
    ctx: &ActionCtx<'_>,
    level: KeyLevel,
    action: &str,
    args: &Value,
) -> ApiResult<Plan> {
    check_key_level(ctx, level)?;
    match action {
        "list" => {
            parse::<NoArgs>(args, "no arguments")?;
            Ok(plain("-"))
        }
        "generate" => {
            // There is no passphrase and no private key argument. `parse` refuses them.
            let a: NameArg = parse(args, "name")?;
            keys::check_name(&a.name).map_err(ApiErr::bad_request)?;
            let rows = rest_list_keys(ctx, level).await?;
            if rows.iter().any(|k| k.name == a.name) {
                return Err(ApiErr::conflict(
                    "an SSH key with this name exists. Perry never replaces a key. \
                     Delete it first, or use another name.",
                ));
            }
            if rows.len() as i64 >= keys::MAX_KEYS_PER_LEVEL {
                return Err(ApiErr::new(
                    StatusCode::CONFLICT,
                    "limit",
                    format!("a level has at most {} SSH keys", keys::MAX_KEYS_PER_LEVEL),
                ));
            }
            Ok(dialog(
                key_target(level, &a.name),
                format!("Generate the {} SSH key {}?", level.label(), a.name),
                format!(
                    "SSH key at the {} level: generate {} (ed25519, no passphrase).\n\
                     {} The private key stays on the server and is never shown. \
                     The answer has the public key.",
                    level.label(),
                    a.name,
                    level.audience()
                ),
                json!({"absent": true}),
            ))
        }
        "delete" => {
            let a: NameArg = parse(args, "name")?;
            keys::check_name(&a.name).map_err(ApiErr::bad_request)?;
            let rows = rest_list_keys(ctx, level).await?;
            let key = rows
                .iter()
                .find(|k| k.name == a.name)
                .ok_or_else(|| ApiErr::not_found("SSH key"))?;
            Ok(dialog(
                key_target(level, &a.name),
                format!("Delete the {} SSH key {}?", level.label(), a.name),
                format!(
                    "SSH key at the {} level: delete {} ({}, {}).\n\
                     Perry cannot restore a deleted key. \
                     Sessions lose access to the hosts that accept it.",
                    level.label(),
                    a.name,
                    key.key_type,
                    key.fingerprint
                ),
                key_data(key)?,
            ))
        }
        _ => Err(ApiErr::bad_request(format!(
            "unknown action {}.ssh_keys.{action}",
            level.label()
        ))),
    }
}

async fn run_ssh_keys(
    ctx: &ActionCtx<'_>,
    level: KeyLevel,
    action: &str,
    args: &Value,
    plan: &Plan,
) -> ApiResult<Value> {
    check_key_level(ctx, level)?;
    match action {
        "list" => {
            let rows = rest_list_keys(ctx, level).await?;
            Ok(json!({"keys": rows,
                "note": "Public data only. A private key is never shown."}))
        }
        "generate" => {
            let a: NameArg = parse(args, "name")?;
            let rows = rest_list_keys(ctx, level).await?;
            if rows.iter().any(|k| k.name == a.name) {
                return Err(changed());
            }
            let req = GenerateSshKeyRequest {
                name: a.name,
                passphrase: None,
            };
            let (_, headers, Json(key)) = match level {
                KeyLevel::Workspace => {
                    ssh_routes::generate_workspace(st(ctx), auth(ctx), Path(wsid(ctx)?), Body(req))
                        .await?
                }
                KeyLevel::Instance => {
                    ssh_routes::generate_global(st(ctx), auth(ctx), Body(req)).await?
                }
                KeyLevel::User => ssh_routes::generate_user(st(ctx), auth(ctx), Body(req)).await?,
            };
            Ok(json!({"key": key, "sync": sync_of(&headers),
                "note": "Give the public key to the host (for example a git host)."}))
        }
        "delete" => {
            let a: NameArg = parse(args, "name")?;
            let rows = rest_list_keys(ctx, level).await?;
            let key = rows
                .iter()
                .find(|k| k.name == a.name)
                .ok_or_else(|| ApiErr::not_found("SSH key"))?;
            if key_data(key)? != plan.data {
                return Err(changed());
            }
            // The route has no condition. A key that was replaced between this check and the
            // delete is possible, as for the secrets (design-v10 section 7.4).
            let (_, headers) = match level {
                KeyLevel::Workspace => {
                    ssh_routes::delete_workspace(
                        st(ctx),
                        auth(ctx),
                        Path((wsid(ctx)?, a.name.clone())),
                    )
                    .await?
                }
                KeyLevel::Instance => {
                    ssh_routes::delete_global(st(ctx), auth(ctx), Path(a.name.clone())).await?
                }
                KeyLevel::User => {
                    ssh_routes::delete_user(st(ctx), auth(ctx), Path(a.name.clone())).await?
                }
            };
            Ok(json!({"deleted": a.name, "sync": sync_of(&headers)}))
        }
        _ => Err(ApiErr::bad_request(format!(
            "unknown action {}.ssh_keys.{action}",
            level.label()
        ))),
    }
}

/// The `user` scope has the area `ssh_keys` only. `rest` is `<area>.<action>`.
fn split_user_key(rest: &str) -> ApiResult<&str> {
    match rest.split_once('.') {
        Some(("ssh_keys", action)) => Ok(action),
        _ => Err(ApiErr::bad_request(format!(
            "unknown action user.{rest}. The scope user has the area ssh_keys only"
        ))),
    }
}

// ---- dotfiles (WI-168) ----

/// The base names of files that hold a token or a password. Matched without case.
const SECRET_DOTFILE_NAMES: &[&str] = &[
    ".npmrc",
    ".yarnrc",
    ".yarnrc.yml",
    ".netrc",
    "_netrc",
    ".git-credentials",
    ".pypirc",
    ".pgpass",
    "credentials",
    "credentials.toml",
    "hosts.yml",
    "hosts.yaml",
    "secrets.yml",
    "secrets.yaml",
    "secrets.json",
];

/// Whole folders (and the files below them) that hold keys or tokens. Matched without case.
const SECRET_DOTFILE_TREES: &[&str] = &[
    ".aws",
    ".gnupg",
    ".kube",
    ".docker",
    ".config/gh",
    ".config/gcloud",
    ".config/git/credentials",
    ".config/pip",
    ".pip",
    ".m2",
];

/// The suffixes of key files. Matched without case.
const SECRET_DOTFILE_SUFFIXES: &[&str] = &[".pem", ".key", ".p12", ".pfx", ".keystore", ".jks"];

/// Whether the path of a dotfile is one that can hold a token or a key. The tool never shows
/// the content of such a file. The match ignores case, as the storage does.
fn secret_dotfile_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    let base = lower.rsplit('/').next().unwrap_or(&lower);
    if SECRET_DOTFILE_NAMES.contains(&base) {
        return true;
    }
    if SECRET_DOTFILE_SUFFIXES.iter().any(|s| base.ends_with(s)) {
        return true;
    }
    // A folder of the list counts at any depth, on the border of a path part.
    let framed = format!("/{lower}/");
    if SECRET_DOTFILE_TREES
        .iter()
        .any(|t| framed.contains(&format!("/{t}/")))
    {
        return true;
    }
    // `.ssh`: the key files. `config`, `known_hosts` and the public keys can be shown.
    if let Some(at) = framed.find("/.ssh/") {
        let rest = framed[at + 6..].trim_end_matches('/');
        let shown = rest == "config"
            || rest == "known_hosts"
            || rest == "authorized_keys"
            || rest.ends_with(".pub");
        return !shown;
    }
    false
}

/// Words that show a credential in a line of a config file. A file with one of them is hidden,
/// also when its path is not in a list (for example `extraheader = Authorization: Bearer ...`).
const CREDENTIAL_WORDS: &[&str] = &[
    "token",
    "password",
    "passwd",
    "secret",
    "authorization",
    "bearer",
    "api_key",
    "apikey",
    "api-key",
    "private_key",
    "access_key",
    "_auth",
];

/// Whether a text has a word that shows a credential. The check is a safe guess: a text that
/// matches is not shown, also when it has no real credential.
fn has_credential_words(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    CREDENTIAL_WORDS.iter().any(|w| lower.contains(w))
}

/// Whether a text has a private key block (any path).
fn has_private_key_block(text: &str) -> bool {
    text.contains("-----BEGIN") && text.contains("PRIVATE KEY")
}

/// Whether the tool must not show the content of a dotfile.
fn hidden_dotfile(path: &str, text: &str) -> bool {
    secret_dotfile_path(path) || has_private_key_block(text) || has_credential_words(text)
}

/// Replace the user part of each URL that has one (`scheme://user:pass@host`). Returns the new
/// text and whether it changed anything.
fn mask_url_credentials(text: &str) -> (String, bool) {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    let mut masked = false;
    while let Some(i) = rest.find("://") {
        let (head, tail) = rest.split_at(i + 3);
        out.push_str(head);
        let end = tail
            .find(|c: char| {
                matches!(c, '/' | '?' | '#' | '"' | '\'' | '<' | '>') || c.is_whitespace()
            })
            .unwrap_or(tail.len());
        match tail[..end].rfind('@') {
            Some(at) => {
                out.push_str(pi_settings::REDACTED);
                out.push_str(&tail[at..end]);
                masked = true;
            }
            None => out.push_str(&tail[..end]),
        }
        rest = &tail[end..];
    }
    out.push_str(rest);
    (out, masked)
}

fn text_size(text: &str) -> String {
    format!("{} bytes, {} lines", text.len(), text.lines().count())
}

fn check_dotfile_path(path: &str) -> ApiResult<()> {
    dotfile_rules::check_path(path).map_err(|e| ApiErr::bad_request(e.message().to_owned()))
}

fn dotfile_layer(ctx: &ActionCtx<'_>, scope: Scope) -> Option<String> {
    match scope {
        Scope::Workspace => Some(ctx.workspace.id.clone()),
        Scope::Instance => None,
    }
}

/// The entry of a level for a path. The storage ignores ASCII case, so the lookup does too.
async fn find_dotfile(
    ctx: &ActionCtx<'_>,
    scope: Scope,
    path: &str,
) -> ApiResult<Option<db::DotfileRow>> {
    let layer = dotfile_layer(ctx, scope);
    let rows = ctx.st.db.list_dotfiles(layer.as_deref()).await?;
    Ok(rows.into_iter().find(|r| r.path.eq_ignore_ascii_case(path)))
}

/// The dialog of a dotfile change. A file that can hold a token has no diff: the dialog shows
/// the sizes only.
fn dotfile_dialog(
    scope: Scope,
    path: &str,
    title: String,
    old: Option<&db::DotfileRow>,
    new: Option<&str>,
    data: Value,
) -> Plan {
    let old_text = old.and_then(|r| r.content.as_deref());
    let state = match (old, new) {
        (None, Some(_)) => "new file",
        (Some(r), Some(_)) if r.unset => "replaces an unset entry",
        (Some(_), Some(_)) => "change",
        (Some(r), None) if r.unset => "remove an unset entry",
        (Some(_), None) => "delete",
        (None, None) => "no file",
    };
    let hidden = old_text.is_some_and(|t| hidden_dotfile(path, t))
        || new.is_some_and(|t| hidden_dotfile(path, t))
        || secret_dotfile_path(path);
    let mut message = format!("{} dotfile: {path} ({state})\n\n", label(scope));
    if hidden {
        message
            .push_str("The content is not shown, because this file can hold a token or a key.\n");
        if let Some(t) = old_text {
            message.push_str(&format!("Old: {}\n", text_size(t)));
        }
        if let Some(t) = new {
            message.push_str(&format!("New: {}\n", text_size(t)));
        }
    } else {
        let (old_shown, _) = mask_url_credentials(old_text.unwrap_or(""));
        let (new_shown, _) = mask_url_credentials(new.unwrap_or(""));
        message.push_str(&short_diff(&old_shown, &new_shown));
    }
    if old.is_some_and(|r| r.unset) && new.is_none() {
        message.push_str("\nThe file of the instance level shows again for this workspace.");
    }
    dialog(
        format!("{}:dotfile:{path}", scope.label()),
        title,
        message,
        data,
    )
}

fn dotfile_data(old: Option<&db::DotfileRow>) -> Value {
    json!({"revision": old.map(|r| r.revision)})
}

/// The list of dotfiles: paths and sizes only. A workspace list also has the files that it
/// inherits and the files that the runner writes. No answer has a content.
async fn rest_list_dotfiles(ctx: &ActionCtx<'_>, scope: Scope) -> ApiResult<Value> {
    let entry = |d: &perry_protocol::dotfiles::Dotfile| {
        json!({"path": d.path, "revision": d.revision, "updated_at": d.updated_at,
            "unset": d.unset, "bytes": d.content.as_deref().map(str::len)})
    };
    match scope {
        Scope::Instance => {
            let Json(list) = dotfile_routes::list_global(st(ctx), auth(ctx)).await?;
            let files: Vec<Value> = list.items.iter().map(entry).collect();
            Ok(json!({"files": files}))
        }
        Scope::Workspace => {
            let Json(list) =
                dotfile_routes::list_workspace(st(ctx), auth(ctx), Path(wsid(ctx)?)).await?;
            let files: Vec<Value> = list.items.iter().map(entry).collect();
            let inherited: Vec<Value> = list
                .inherited
                .iter()
                .map(|f| json!({"path": f.path, "bytes": f.content.len()}))
                .collect();
            let effective: Vec<Value> = list
                .effective
                .iter()
                .map(|f| json!({"path": f.path, "source": f.source, "bytes": f.content.len()}))
                .collect();
            Ok(json!({"files": files, "inherited": inherited, "effective": effective}))
        }
    }
}

async fn rest_read_dotfile(ctx: &ActionCtx<'_>, scope: Scope, path: &str) -> ApiResult<Value> {
    let Json(file) = match scope {
        Scope::Workspace => {
            dotfile_routes::get_workspace(st(ctx), auth(ctx), Path((wsid(ctx)?, path.to_owned())))
                .await?
        }
        Scope::Instance => {
            dotfile_routes::get_global(st(ctx), auth(ctx), Path(path.to_owned())).await?
        }
    };
    let Some(content) = file.content else {
        return Ok(
            json!({"path": file.path, "unset": true, "revision": file.revision,
            "updated_at": file.updated_at}),
        );
    };
    if hidden_dotfile(&file.path, &content) {
        return Ok(json!({"path": file.path, "revision": file.revision,
            "updated_at": file.updated_at, "redacted": true,
            "bytes": content.len(), "lines": content.lines().count(),
            "note": "This file can hold a token or a key, so Perry does not show it. \
                     To change it, write the whole new file with dotfiles.write."}));
    }
    let (shown, masked) = mask_url_credentials(&content);
    let mut out = json!({"path": file.path, "content": shown, "revision": file.revision,
        "updated_at": file.updated_at});
    if masked {
        out["redacted"] = json!(true);
        out["note"] = json!(
            "The user part of a URL is hidden as <redacted>. Do not write this content back."
        );
    }
    Ok(out)
}

async fn rest_put_dotfile(
    ctx: &ActionCtx<'_>,
    scope: Scope,
    path: &str,
    content: String,
    expected: Option<i64>,
) -> ApiResult<Value> {
    let mut headers = HeaderMap::new();
    match expected {
        Some(revision) => {
            let value = HeaderValue::from_str(&revision.to_string()).map_err(ApiErr::internal)?;
            headers.insert(header::IF_MATCH, value);
        }
        None => {
            headers.insert(header::IF_NONE_MATCH, HeaderValue::from_static("*"));
        }
    }
    let req = PutDotfileRequest {
        content: Some(content),
        unset: false,
    };
    let (out, Json(file)) = match scope {
        Scope::Workspace => {
            dotfile_routes::put_workspace(
                st(ctx),
                auth(ctx),
                Path((wsid(ctx)?, path.to_owned())),
                headers,
                Body(req),
            )
            .await
        }
        Scope::Instance => {
            dotfile_routes::put_global(
                st(ctx),
                auth(ctx),
                Path(path.to_owned()),
                headers,
                Body(req),
            )
            .await
        }
    }
    .map_err(target_changed)?;
    Ok(json!({"path": file.path, "revision": file.revision, "sync": sync_of(&out)}))
}

async fn plan_dotfiles(ctx: &ActionCtx<'_>, key: &Key<'_>, args: &Value) -> ApiResult<Plan> {
    match key.action {
        "list" => {
            parse::<NoArgs>(args, "no arguments")?;
            Ok(plain("-"))
        }
        "read" => {
            let a: PathArg = parse(args, "path")?;
            check_dotfile_path(&a.path)?;
            Ok(plain(format!("{}:dotfile:{}", key.scope.label(), a.path)))
        }
        "write" => {
            let a: WriteFile = parse(args, "path, content")?;
            check_dotfile_path(&a.path)?;
            dotfile_rules::check_content(&a.content).map_err(ApiErr::bad_request)?;
            if a.content.contains(pi_settings::REDACTED) {
                return Err(ApiErr::bad_request(
                    "the content has the text <redacted>. Perry puts it in place of a hidden \
                     value, so do not write it back",
                ));
            }
            let old = find_dotfile(ctx, key.scope, &a.path).await?;
            if let Some(row) = &old
                && row.path != a.path
            {
                return Err(ApiErr::conflict(format!(
                    "the file exists with another spelling ({}). Use that spelling.",
                    row.path
                )));
            }
            Ok(dotfile_dialog(
                key.scope,
                &a.path,
                format!("Write the {} dotfile {}?", key.scope.label(), a.path),
                old.as_ref(),
                Some(&a.content),
                dotfile_data(old.as_ref()),
            ))
        }
        "delete" => {
            let a: PathArg = parse(args, "path")?;
            check_dotfile_path(&a.path)?;
            let old = find_dotfile(ctx, key.scope, &a.path)
                .await?
                .ok_or_else(|| ApiErr::not_found("dotfile"))?;
            Ok(dotfile_dialog(
                key.scope,
                &old.path,
                format!("Delete the {} dotfile {}?", key.scope.label(), old.path),
                Some(&old),
                None,
                dotfile_data(Some(&old)),
            ))
        }
        _ => Err(unknown(key)),
    }
}

async fn run_dotfiles(
    ctx: &ActionCtx<'_>,
    key: &Key<'_>,
    args: &Value,
    plan: &Plan,
) -> ApiResult<Value> {
    match key.action {
        "list" => rest_list_dotfiles(ctx, key.scope).await,
        "read" => {
            let a: PathArg = parse(args, "path")?;
            rest_read_dotfile(ctx, key.scope, &a.path).await
        }
        "write" => {
            let a: WriteFile = parse(args, "path, content")?;
            let now = find_dotfile(ctx, key.scope, &a.path).await?;
            if now.as_ref().map(|r| r.revision) != planned_revision(plan)
                || now.as_ref().is_some_and(|r| r.path != a.path)
            {
                return Err(changed());
            }
            rest_put_dotfile(ctx, key.scope, &a.path, a.content, planned_revision(plan)).await
        }
        "delete" => {
            let a: PathArg = parse(args, "path")?;
            let now = find_dotfile(ctx, key.scope, &a.path)
                .await?
                .ok_or_else(|| ApiErr::not_found("dotfile"))?;
            if Some(now.revision) != planned_revision(plan) {
                return Err(changed());
            }
            // The route has no condition and takes the dotfile lock itself, so this check and
            // the delete are not one step (design-v10 section 7.4).
            let (_, out) = match key.scope {
                Scope::Workspace => {
                    dotfile_routes::delete_workspace(
                        st(ctx),
                        auth(ctx),
                        Path((wsid(ctx)?, now.path.clone())),
                    )
                    .await?
                }
                Scope::Instance => {
                    dotfile_routes::delete_global(st(ctx), auth(ctx), Path(now.path.clone()))
                        .await?
                }
            };
            Ok(json!({"deleted": now.path, "sync": sync_of(&out)}))
        }
        _ => Err(unknown(key)),
    }
}

// ---- the tool ----

#[async_trait]
impl AgentTool for Tool {
    async fn plan(&self, ctx: &ActionCtx<'_>, action: &str, args: &Value) -> ApiResult<Plan> {
        if let Some(rest) = action.strip_prefix("user.") {
            return plan_ssh_keys(ctx, KeyLevel::User, split_user_key(rest)?, args).await;
        }
        let key = parse_key(action)?;
        match key.area {
            "ssh_keys" => plan_ssh_keys(ctx, KeyLevel::of(key.scope), key.action, args).await,
            "dotfiles" => plan_dotfiles(ctx, &key, args).await,
            "files" => plan_files(ctx, &key, args).await,
            "pi_settings" => plan_pi_settings(ctx, &key, args).await,
            "providers" => plan_providers(ctx, &key, args).await,
            "discovery_providers" => plan_discovery_providers(ctx, &key, args).await,
            "env" => plan_env(ctx, &key, args).await,
            "secrets" => plan_secrets(ctx, &key, args).await,
            "projects" => plan_projects(ctx, &key, args).await,
            "links" => plan_links(ctx, &key, args).await,
            _ => Err(unknown(&key)),
        }
    }

    async fn execute(
        &self,
        ctx: &ActionCtx<'_>,
        action: &str,
        args: &Value,
        plan: &Plan,
    ) -> ApiResult<Value> {
        if let Some(rest) = action.strip_prefix("user.") {
            return run_ssh_keys(ctx, KeyLevel::User, split_user_key(rest)?, args, plan).await;
        }
        let key = parse_key(action)?;
        match key.area {
            "ssh_keys" => run_ssh_keys(ctx, KeyLevel::of(key.scope), key.action, args, plan).await,
            "dotfiles" => run_dotfiles(ctx, &key, args, plan).await,
            "files" => run_files(ctx, &key, args, plan).await,
            "pi_settings" => run_pi_settings(ctx, &key, args, plan).await,
            "providers" => run_providers(ctx, &key, args, plan).await,
            "discovery_providers" => run_discovery_providers(ctx, &key, args, plan).await,
            "env" => run_env(ctx, &key, args, plan).await,
            "secrets" => run_secrets(ctx, &key, args, plan).await,
            "projects" => run_projects(ctx, &key, args, plan).await,
            "links" => run_links(ctx, &key, args, plan).await,
            _ => Err(unknown(&key)),
        }
    }
}
