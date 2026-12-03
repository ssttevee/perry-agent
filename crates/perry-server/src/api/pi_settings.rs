//! The pi settings schema and the effective pi settings values (design-v4 section 4, WI-057).
//!
//! - `GET /workspaces/{ws}/pi/settings-schema` (`View`): the JSON Schema of the pi settings and
//!   the Perry notes for each top-level key. The runner reads the schema from its pi package.
//!   The server keeps the answer for each runner image.
//! - `GET /workspaces/{ws}/pi/settings` (the right to edit the workspace config files): for each
//!   key, the global value, the workspace value and the merged value.
//! - `GET /pi/settings` (instance admins): the global layer, without redaction.
//!
//! # How to write settings
//!
//! These endpoints only read. A client writes a layer with the config file API:
//! `PUT /workspaces/{ws}/config/files/settings.json` (workspace) or
//! `PUT /config/global/files/settings.json` (global) with the header `If-Match: <revision>`.
//! The file is plain JSON. Write the full file with two-space indents and a final newline.
//! Sort the top-level keys, as pi does. Keep every key that the form does not know. Remove a
//! key from the object to reset it to the lower layer.
//!
//! # The Perry rule for RPC settings
//!
//! The server never sends the pi RPC commands `set_steering_mode`, `set_follow_up_mode`,
//! `set_auto_compaction` and `set_auto_retry`. They write `/ws/.agent/settings.json`, and Perry
//! generates that file from the layers. A test (`never_sends_settings_rpc_commands`) keeps
//! this rule.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::Json;
use axum::extract::State;
use perry_protocol::WorkspaceId;
use perry_protocol::rest::{
    PiGlobalSettingsResponse, PiKeyAnnotation, PiSettingValue, PiSettingsResponse,
    PiSettingsSchemaResponse, ProviderModelsRequest, ProviderModelsResponse,
};
use perry_protocol::runner::PiSchemas;
use serde_json::{Map, Value};

use super::error::{ApiErr, ApiResult};
use super::extract::{Auth, Body, Path};
use super::runner::RunnerError;
use super::state::AppState;
use crate::db::{Action, ConfigScope};

/// How long the server keeps a schema for one runner image.
const CACHE_TTL: Duration = Duration::from_secs(60 * 60);

/// The string that replaces a value that can hold a secret.
pub const REDACTED: &str = "<redacted>";

/// The pi schemas of the runner images, by image name. An empty name is the default image.
///
/// Only an answer is cached, never an error. A runner that is replaced with a new image has
/// another image name (or the entry expires after [`CACHE_TTL`]).
#[derive(Default)]
pub struct SchemaCache(Mutex<HashMap<String, (Instant, Arc<PiSchemas>)>>);

impl SchemaCache {
    fn get(&self, image: &str) -> Option<Arc<PiSchemas>> {
        let map = self.0.lock().unwrap_or_else(|e| e.into_inner());
        map.get(image)
            .filter(|(at, _)| at.elapsed() < CACHE_TTL)
            .map(|(_, v)| v.clone())
    }

    fn put(&self, image: &str, schemas: Arc<PiSchemas>) {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(image.to_owned(), (Instant::now(), schemas));
    }
}

/// Get the schemas of the runner of a workspace, from the cache or from the runner.
async fn schemas_for(
    st: &AppState,
    workspace: WorkspaceId,
    image: Option<&str>,
) -> ApiResult<Arc<PiSchemas>> {
    let key = image.unwrap_or("");
    if let Some(hit) = st.pi_schemas.get(key) {
        return Ok(hit);
    }
    let schemas = match st.runner.pi_schemas(workspace).await {
        Ok(s) => Arc::new(s),
        // An old runner does not know the request (WI-053).
        Err(RunnerError::Rejected { code, .. }) if code == "unsupported" => {
            return Err(ApiErr::new(
                axum::http::StatusCode::NOT_IMPLEMENTED,
                "runner_unsupported",
                "this workspace container is too old to give the pi settings schema; \
                 recreate the workspace container from the current image",
            ));
        }
        Err(other) => return Err(other.into()),
    };
    st.pi_schemas.put(key, schemas.clone());
    Ok(schemas)
}

// ---- Perry notes ----

const MODEL: &str = "Model";
const INTERACTION: &str = "Interaction";
const TOOLS: &str = "Tools";
const SESSIONS: &str = "Sessions and compaction";
const NETWORK: &str = "Network and retries";
const SHELL: &str = "Shell";
const RESOURCES: &str = "Resources";
const OTHER: &str = "Other";

fn note(group: &str) -> PiKeyAnnotation {
    PiKeyAnnotation {
        hidden: false,
        forced: None,
        group: group.to_owned(),
        warning: None,
    }
}

fn hidden(group: &str) -> PiKeyAnnotation {
    PiKeyAnnotation {
        hidden: true,
        ..note(group)
    }
}

fn warn(group: &str, text: &str) -> PiKeyAnnotation {
    PiKeyAnnotation {
        warning: Some(text.to_owned()),
        ..note(group)
    }
}

const NEW_SESSIONS: &str = "Changes apply to new sessions and after a reload.";

/// The Perry note for a top-level key of the pi settings schema (section A of
/// `docs/research/pi-1.7-parity.md`). A key that is not in the table is in the group `Other`.
///
/// `hidden`: the key has no effect in RPC mode (TUI only), pi writes it itself, or Perry owns
/// it. The table has top-level keys only. A nested key (for example `terminal.showImages`)
/// follows its parent.
pub fn annotation(key: &str) -> PiKeyAnnotation {
    match key {
        // Model and thinking.
        "defaultProvider" | "defaultModel" | "defaultThinkingLevel" => warn(MODEL, NEW_SESSIONS),
        "modelThinkingLevels" | "thinkingBudgets" | "enabledModels" => warn(MODEL, NEW_SESSIONS),
        "cacheWarming" => warn(
            MODEL,
            "Warm prompt caches cost money while a session is idle.",
        ),
        "hideThinkingBlock" | "notices" | "warnings" => hidden(MODEL),
        // Interaction.
        "steeringMode" => warn(INTERACTION, NEW_SESSIONS),
        "followUpMode" => warn(
            INTERACTION,
            "Perry queues prompts as follow-ups, so this changes how queued prompts arrive.",
        ),
        "defaultProjectTrust" => PiKeyAnnotation {
            forced: Some(Value::String("always".to_owned())),
            ..note(INTERACTION)
        },
        "externalEditor" | "doubleEscapeAction" | "treeFilterMode" => hidden(INTERACTION),
        // Tools.
        "defaultTools" | "codemode" => warn(TOOLS, NEW_SESSIONS),
        "images" => warn(TOOLS, NEW_SESSIONS),
        // Sessions, compaction.
        "compaction" | "branchSummary" => warn(SESSIONS, NEW_SESSIONS),
        // The runner always passes `--session-dir`, so pi ignores this key.
        "sessionDir" | "sessionShareDestination" => hidden(SESSIONS),
        // Network and retries.
        "transport" | "retry" | "httpProxy" | "httpIdleTimeoutMs" | "websocketConnectTimeoutMs" => {
            warn(NETWORK, NEW_SESSIONS)
        }
        // Shell.
        "shellPath" | "shellCommandPrefix" | "npmCommand" => warn(SHELL, NEW_SESSIONS),
        "selfUpdateCommand" => hidden(SHELL),
        // Resources. Perry joins the lists of the global and the workspace layer.
        "packages" | "extensions" | "skills" | "prompts" => warn(
            RESOURCES,
            "Perry joins the global and workspace lists and makes relative paths absolute.",
        ),
        "enableSkillCommands" => warn(RESOURCES, NEW_SESSIONS),
        "themes" => hidden(RESOURCES),
        // TUI display keys, internal keys written by pi, and legacy keys.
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
        | "markdown" => hidden(OTHER),
        "collapseChangelog"
        | "enableAnalytics"
        | "lastChangelogVersion"
        | "extensionChangelogVersions"
        | "trackingId"
        | "deviceId"
        | "queueMode"
        | "websockets"
        | "showCacheMissNotices"
        | "$schema" => hidden(OTHER),
        _ => note(OTHER),
    }
}

/// The Perry notes for each top-level key of a settings schema.
fn annotations_for(schema: &Value) -> BTreeMap<String, PiKeyAnnotation> {
    schema_keys(schema)
        .into_iter()
        .map(|k| {
            let a = annotation(&k);
            (k, a)
        })
        .collect()
}

/// The top-level property names of a settings schema.
fn schema_keys(schema: &Value) -> Vec<String> {
    schema
        .get("properties")
        .and_then(Value::as_object)
        .map(|m| m.keys().cloned().collect())
        .unwrap_or_default()
}

// ---- redaction ----

/// Names of token counts in the pi settings schema. They are numbers, not secrets.
const TOKEN_COUNT_NAMES: [&str; 2] = ["reservetokens", "keeprecenttokens"];

/// True if a key name can hold a secret: it contains `key`, `token`, `secret`, `password` or
/// `auth`, in any letter case.
///
/// Two names are exempt: `reserveTokens` and `keepRecentTokens` (the compaction limits, which
/// are token counts). Without them the form could not show the limits. No other name is
/// exempt, so a new key that holds a token still shows as redacted.
pub fn is_sensitive_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    if TOKEN_COUNT_NAMES.contains(&lower.as_str()) {
        return false;
    }
    ["key", "token", "secret", "password", "auth"]
        .iter()
        .any(|w| lower.contains(w))
}

/// Replace each value whose key path has a sensitive name with `"<redacted>"`.
pub fn redact(value: &Value) -> Value {
    match value {
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(k, v)| {
                    let v = if is_sensitive_name(k) {
                        Value::String(REDACTED.to_owned())
                    } else {
                        redact(v)
                    };
                    (k.clone(), v)
                })
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.iter().map(redact).collect()),
        other => other.clone(),
    }
}

/// Redact one top-level value: the key itself can be sensitive.
fn redact_entry(key: &str, value: &Value) -> Value {
    if is_sensitive_name(key) {
        Value::String(REDACTED.to_owned())
    } else {
        redact(value)
    }
}

// ---- handlers ----

/// `GET /workspaces/{ws}/pi/settings-schema`.
pub async fn schema(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path(ws): Path<WorkspaceId>,
) -> ApiResult<Json<PiSettingsSchemaResponse>> {
    let workspace = st.authorize(&user, &ws.to_string(), Action::View).await?;
    let schemas = schemas_for(&st, ws, workspace.runner_image.as_deref()).await?;
    Ok(Json(PiSettingsSchemaResponse {
        pi_version: schemas.pi_version.clone(),
        perry: annotations_for(&schemas.settings),
        schema: schemas.settings.clone(),
    }))
}

/// Parse the `settings.json` of one layer. A missing file is an empty object.
async fn layer_settings(
    st: &AppState,
    scope: ConfigScope,
    owner: Option<&str>,
) -> ApiResult<(Map<String, Value>, Option<Vec<u8>>)> {
    let rows = st.db.list_config_files(scope, owner).await?;
    let Some(row) = rows.into_iter().find(|r| r.path == "settings.json") else {
        return Ok((Map::new(), None));
    };
    let layer = match scope {
        ConfigScope::Global => "global",
        ConfigScope::Workspace => "workspace",
    };
    let invalid = |why: String| {
        ApiErr::new(
            axum::http::StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_settings",
            format!("the {layer} settings.json is not valid: {why}"),
        )
    };
    match serde_json::from_str::<Value>(&row.content) {
        Ok(Value::Object(map)) => Ok((map, Some(row.content.into_bytes()))),
        Ok(_) => Err(invalid("the top-level value must be an object".to_owned())),
        Err(e) => Err(invalid(e.to_string())),
    }
}

/// Layer files for the merge: the given settings (already filtered), and the other files of
/// the layer by name only. The merge needs the names to add the resource directories.
async fn layer_files(
    st: &AppState,
    scope: ConfigScope,
    owner: Option<&str>,
    settings: &Map<String, Value>,
) -> ApiResult<perry_layers::LayerFiles> {
    let internal = |e: perry_layers::LayerError| ApiErr::internal(e.to_string());
    let mut files = perry_layers::LayerFiles::new();
    for row in st.db.list_config_files(scope, owner).await? {
        if row.path != "settings.json" {
            files.insert(row.path, Vec::new()).map_err(internal)?;
        }
    }
    if !settings.is_empty() {
        let bytes = serde_json::to_vec(settings).expect("a JSON object always serializes");
        files.insert("settings.json", bytes).map_err(internal)?;
    }
    Ok(files)
}

/// `GET /workspaces/{ws}/pi/settings`.
///
/// Needs the right to edit the workspace config files. Global values show only for keys that
/// the pi schema knows. The merged value comes from the same code that builds the generated
/// `settings.json`, but it uses only those global keys. All values pass the redaction.
pub async fn values(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path(ws): Path<WorkspaceId>,
) -> ApiResult<Json<PiSettingsResponse>> {
    let id = ws.to_string();
    let workspace = st
        .authorize(&user, &id, Action::ManageWorkspaceConfig)
        .await?;
    let schemas = schemas_for(&st, ws, workspace.runner_image.as_deref()).await?;
    let known: std::collections::BTreeSet<String> =
        schema_keys(&schemas.settings).into_iter().collect();

    let (global, _) = layer_settings(&st, ConfigScope::Global, None).await?;
    let (workspace_map, _) = layer_settings(&st, ConfigScope::Workspace, Some(&id)).await?;
    // The global layer for the merge has the keys of the schema only.
    let global: Map<String, Value> = global
        .into_iter()
        .filter(|(k, _)| known.contains(k))
        .collect();

    let merged = perry_layers::merged_settings_view(
        std::path::Path::new(&st.ws_root),
        &layer_files(&st, ConfigScope::Global, None, &global).await?,
        &layer_files(&st, ConfigScope::Workspace, Some(&id), &workspace_map).await?,
    )
    .map_err(|e| ApiErr::internal(e.to_string()))?;

    let mut out: BTreeMap<String, PiSettingValue> = BTreeMap::new();
    for (key, value) in &global {
        out.entry(key.clone()).or_default().global = Some(redact_entry(key, value));
    }
    for (key, value) in &workspace_map {
        out.entry(key.clone()).or_default().workspace = Some(redact_entry(key, value));
    }
    if let Value::Object(map) = &merged {
        for (key, value) in map {
            // The merge adds `defaultProjectTrust` always. Show it, so the form can mark it.
            out.entry(key.clone()).or_default().merged = Some(redact_entry(key, value));
        }
    }
    Ok(Json(PiSettingsResponse { values: out }))
}

/// `POST /workspaces/{ws}/pi/provider-models` (WI-139): the runner asks an endpoint for its
/// model ids. It needs the right to change the config files, because the runner can reach
/// private hosts. The body can hold a key that the user typed. The server never logs it and
/// never reads a stored key for this request.
pub async fn provider_models(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path(ws): Path<WorkspaceId>,
    Body(req): Body<ProviderModelsRequest>,
) -> ApiResult<Json<ProviderModelsResponse>> {
    st.authorize(&user, &ws.to_string(), Action::ManageWorkspaceConfig)
        .await?;
    if req.base_url.trim().is_empty() {
        return Err(ApiErr::bad_request("base_url is empty"));
    }
    match st
        .runner
        .list_provider_models(ws, req.base_url, req.api_key)
        .await
    {
        Ok(model_ids) => Ok(Json(ProviderModelsResponse { model_ids })),
        // An old runner does not know the request.
        Err(RunnerError::Rejected { code, .. }) if code == "unsupported" => Err(ApiErr::new(
            axum::http::StatusCode::NOT_IMPLEMENTED,
            "runner_unsupported",
            "this workspace container is too old to list models; \
             recreate the workspace container from the current image",
        )),
        // The endpoint failed. The text has no key and no path of the runner.
        Err(RunnerError::Rejected { code, message }) if code == "provider_models_failed" => {
            Err(ApiErr::new(
                axum::http::StatusCode::BAD_GATEWAY,
                "provider_models_failed",
                message,
            ))
        }
        Err(other) => Err(other.into()),
    }
}

/// `GET /pi/settings`: the global layer for instance admins. No redaction.
pub async fn global_values(
    State(st): State<AppState>,
    Auth(user): Auth,
) -> ApiResult<Json<PiGlobalSettingsResponse>> {
    if !st
        .db
        .can(&user.user_id, Action::EditGlobalConfig, None)
        .await?
    {
        return Err(ApiErr::forbidden(
            "only instance admins can use the global config",
        ));
    }
    let (settings, _) = layer_settings(&st, ConfigScope::Global, None).await?;
    Ok(Json(PiGlobalSettingsResponse { settings }))
}
