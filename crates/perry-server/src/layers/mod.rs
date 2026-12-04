//! Push of the config layers and the secrets to the workspace runners (design section 10).
//!
//! The database is the source of truth. A push reads the state again and sends it as one full
//! snapshot with `RunnerClient::sync_config`. The runner replaces both layers and the secrets.
//! So a push is safe to repeat, and a runner that missed a change gets it with the next push.
//!
//! # How to call it
//!
//! - [`push_workspace`] pushes one workspace. The runner adapter (or the app wiring) must call
//!   it each time a runner connects, before sessions start. The API handlers call it after each
//!   change of a workspace file or secret.
//! - [`push_all`] pushes all workspaces that are not archived. The handlers call it after a
//!   change of the global layer. A workspace with no runner connection returns `Unavailable`.
//!   That is normal: the next connect pushes it.
//! - A push does not roll back the database. If a push fails, the handler still answers success
//!   and sets the header `x-perry-sync: pending`. A caller can retry with the same functions.
//! - Pushes of one workspace run one at a time. Each push reads the state inside the lock, so
//!   an older change cannot overwrite a newer one.

pub mod dotfiles;
pub mod env;
pub mod rules;

use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};

use futures_util::StreamExt;
use perry_layers::{LayerFiles, Secrets, build_plan};
use perry_protocol::WorkspaceId;
use perry_protocol::runner::{GitCredential, LayerFile, RunnerSecrets};

use crate::api::{RunnerClient, RunnerError};
use crate::db::{ConfigScope, Db, DbError, SecretScope};
use rules::SecretKind;

/// Most workspaces that [`push_all`] pushes at the same time.
const PUSH_CONCURRENCY: usize = 8;

/// A failed push.
#[derive(Debug, thiserror::Error)]
pub enum PushError {
    #[error("database error: {0}")]
    Db(#[from] DbError),
    /// A stored secret cannot be read. The text has the secret name, never the value.
    #[error("secret `{0}` cannot be read")]
    Secret(String),
    #[error("runner error: {0}")]
    Runner(#[from] RunnerError),
    /// The effective dotfiles of the workspace break a rule. Nothing is pushed.
    #[error("the dotfiles are not valid: {0}")]
    Dotfiles(String),
}

fn proto_scope(scope: ConfigScope) -> perry_protocol::ConfigScope {
    match scope {
        ConfigScope::Global => perry_protocol::ConfigScope::Global,
        ConfigScope::Workspace => perry_protocol::ConfigScope::Workspace,
    }
}

/// Read a secret set and decrypt the values.
async fn read_secrets(
    db: &Db,
    scope: SecretScope,
    owner: Option<&str>,
) -> Result<BTreeMap<String, String>, PushError> {
    let mut out = BTreeMap::new();
    for meta in db.list_secrets(scope, owner).await? {
        if !matches!(
            rules::classify(&meta.name),
            SecretKind::Provider(_) | SecretKind::Git(_)
        ) {
            continue;
        }
        let bytes = db
            .get_secret_value(scope, owner, &meta.name)
            .await
            .map_err(|_| PushError::Secret(meta.name.clone()))?
            .ok_or_else(|| PushError::Secret(meta.name.clone()))?;
        let value = String::from_utf8(bytes).map_err(|_| PushError::Secret(meta.name.clone()))?;
        out.insert(meta.name, value);
    }
    Ok(out)
}

/// Make the runner secrets of a workspace. A workspace secret replaces a global secret with the
/// same name. A name or a value that breaks the rules is skipped and logged (name only).
pub async fn runner_secrets(db: &Db, workspace_id: &str) -> Result<RunnerSecrets, PushError> {
    let mut merged = read_secrets(db, SecretScope::Global, None).await?;
    merged.extend(read_secrets(db, SecretScope::Workspace, Some(workspace_id)).await?);
    let mut out = RunnerSecrets::default();
    for (name, value) in merged {
        let kind = match rules::check_secret_name(&name) {
            Ok(kind) => kind,
            Err(_) => {
                tracing::warn!(secret = %name, "skipping a secret with a name that is not valid");
                continue;
            }
        };
        if rules::check_secret_value(&kind, &value).is_err() {
            tracing::warn!(secret = %name, "skipping a secret with a value that is not valid");
            continue;
        }
        match kind {
            SecretKind::Provider(provider) => {
                out.provider_keys.insert(provider, value);
            }
            SecretKind::Git(host) => {
                let (user, password) = rules::split_git_value(&value);
                out.git_credentials.push(GitCredential {
                    host,
                    username: user.to_owned(),
                    password: password.to_owned(),
                });
            }
            SecretKind::Reserved | SecretKind::Unknown => {}
        }
    }
    Ok(out)
}

/// Make the full layer snapshot of a workspace: all global and all workspace files.
pub async fn layer_snapshot(db: &Db, workspace_id: &str) -> Result<Vec<LayerFile>, PushError> {
    let mut files = Vec::new();
    for (scope, owner) in [
        (ConfigScope::Global, None),
        (ConfigScope::Workspace, Some(workspace_id)),
    ] {
        for row in db.list_config_files(scope, owner).await? {
            files.push(LayerFile {
                scope: proto_scope(scope),
                path: row.path,
                content: Some(row.content),
            });
        }
    }
    Ok(files)
}

/// The default model of a workspace: `defaultProvider`, `defaultModel` and
/// `defaultThinkingLevel` of the merged `settings.json` (the workspace layer wins over the
/// global layer for each key). A layer with a `settings.json` that is not valid is skipped.
/// Returns `None` when there is no default provider and model.
pub async fn default_model(
    db: &Db,
    workspace_id: &str,
) -> Result<Option<perry_protocol::rest::DefaultModel>, PushError> {
    let mut merged: serde_json::Map<String, serde_json::Value> = Default::default();
    for (scope, owner) in [
        (ConfigScope::Global, None),
        (ConfigScope::Workspace, Some(workspace_id)),
    ] {
        let rows = db.list_config_files(scope, owner).await?;
        let Some(row) = rows.into_iter().find(|r| r.path == "settings.json") else {
            continue;
        };
        if let Ok(serde_json::Value::Object(map)) = serde_json::from_str(&row.content) {
            for key in ["defaultProvider", "defaultModel", "defaultThinkingLevel"] {
                if let Some(v) = map.get(key) {
                    merged.insert(key.to_owned(), v.clone());
                }
            }
        }
    }
    let text = |k: &str| {
        merged
            .get(k)
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };
    Ok(text("defaultProvider")
        .zip(text("defaultModel"))
        .map(|(provider, id)| perry_protocol::rest::DefaultModel {
            provider,
            id,
            thinking: text("defaultThinkingLevel"),
        }))
}

fn keyed_lock(key: String) -> Arc<tokio::sync::Mutex<()>> {
    static LOCKS: OnceLock<Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>> = OnceLock::new();
    LOCKS
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entry(key)
        .or_default()
        .clone()
}

/// Lock one layer for a change. Hold the guard from [`check_candidate`] to the save, so that
/// two requests cannot save paths that conflict. The scope `global` ignores `workspace_id`.
pub async fn lock_layer(
    scope: ConfigScope,
    workspace_id: Option<&str>,
) -> tokio::sync::OwnedMutexGuard<()> {
    let key = match (scope, workspace_id) {
        (ConfigScope::Workspace, Some(id)) => format!("layer:{id}"),
        _ => "layer:global".to_owned(),
    };
    keyed_lock(key).lock_owned().await
}

/// Push all layers and secrets to the runner of one workspace.
///
/// Call it after a runner connects, and after each change of the workspace layer or its
/// secrets. It is safe to repeat. See the module text.
pub async fn push_workspace(
    db: &Db,
    runner: &dyn RunnerClient,
    workspace: WorkspaceId,
) -> Result<(), PushError> {
    let lock = keyed_lock(format!("push:{workspace}"));
    let _guard = lock.lock().await;
    let id = workspace.to_string();
    let layers = layer_snapshot(db, &id).await?;
    let secrets = runner_secrets(db, &id).await?;
    let env = env::effective(db, &id).await?.to_map();
    runner
        .sync_config(workspace, layers, secrets, Some(env))
        .await?;
    // The SSH keys of the workspace agent (WI-164). They have their own message, so an old
    // runner still gets the layers and the secrets.
    crate::ssh_keys::push_workspace_keys(db, runner, workspace).await?;
    // The dotfiles go after the config: a failure here does not undo the config push.
    let merged = dotfiles::effective(db, &id).await?;
    merged.check().map_err(PushError::Dotfiles)?;
    match runner.sync_dotfiles(workspace, merged.to_entries()).await {
        Ok(()) => {}
        // A runner of an older version has no dotfiles. Its config is in sync.
        Err(RunnerError::Rejected { code, .. }) if code == "unsupported" => {
            tracing::debug!(%workspace, "the runner does not support dotfiles");
        }
        Err(err) => return Err(err.into()),
    }
    Ok(())
}

/// Push to the runners of all workspaces that are not archived. Use it after a global change.
///
/// Returns the failures. A workspace that has no runner connection is a failure of kind
/// `Unavailable`. It gets the state with the next [`push_workspace`] after it connects.
pub async fn push_all(
    db: &Db,
    runner: &dyn RunnerClient,
) -> Result<Vec<(WorkspaceId, PushError)>, PushError> {
    let rows = db.list_workspaces(Default::default()).await?;
    let ids: Vec<WorkspaceId> = rows
        .iter()
        .filter_map(|w| match w.id.parse() {
            Ok(id) => Some(id),
            Err(_) => {
                tracing::error!(workspace = %w.id, "a stored workspace ID is not valid");
                None
            }
        })
        .collect();
    let failures = futures_util::stream::iter(ids)
        .map(|id| async move { push_workspace(db, runner, id).await.err().map(|e| (id, e)) })
        .buffer_unordered(PUSH_CONCURRENCY)
        .filter_map(|r| async move { r })
        .collect()
        .await;
    Ok(failures)
}

/// Check that a change leaves a layer that the generator accepts. Call it before the save.
///
/// `content: None` is a delete. A delete is always accepted. For the scope `workspace`,
/// `workspace_id` is the workspace. The check builds a plan with the candidate file, so it
/// finds file and directory conflicts and a `settings.json` that is not valid.
pub async fn check_candidate(
    db: &Db,
    scope: ConfigScope,
    workspace_id: Option<&str>,
    path: &str,
    content: Option<&str>,
) -> Result<(), String> {
    let Some(content) = content else {
        return Ok(());
    };
    let internal = |e: DbError| {
        tracing::error!(%e, "cannot read config files");
        "internal error".to_owned()
    };
    let mut layers = [LayerFiles::new(), LayerFiles::new()];
    for (i, (layer_scope, owner)) in [
        (ConfigScope::Global, None),
        (ConfigScope::Workspace, workspace_id),
    ]
    .into_iter()
    .enumerate()
    {
        if layer_scope == ConfigScope::Workspace && owner.is_none() {
            continue;
        }
        let rows = db
            .list_config_files(layer_scope, owner)
            .await
            .map_err(internal)?;
        let target = layer_scope == scope;
        if target {
            let others = rows.iter().filter(|r| r.path != path).count();
            if others >= rules::MAX_FILES {
                return Err(format!("a layer has at most {} files", rules::MAX_FILES));
            }
        }
        for row in rows {
            if target && row.path == path {
                continue;
            }
            layers[i]
                .insert(row.path, row.content.into_bytes())
                .map_err(|e| e.to_string())?;
        }
        if target {
            layers[i]
                .insert(path, content.as_bytes().to_vec())
                .map_err(|e| e.to_string())?;
        }
    }
    build_plan(
        Path::new("/ws"),
        &layers[0],
        &layers[1],
        &Secrets::default(),
    )
    .map(|_| ())
    .map_err(|e| e.to_string())
}
