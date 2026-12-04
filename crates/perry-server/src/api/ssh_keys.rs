//! SSH key routes (WI-164, design-v11 section 3.1).
//!
//! Three levels, the same four routes each:
//!
//! - the instance: `/config/global/ssh-keys` (write: instance admins; read: any signed-in user),
//! - a workspace: `/workspaces/{ws}/ssh-keys` (write: `ManageSecrets`; read: `View`),
//! - the signed-in user: `/users/me/ssh-keys` (the user only).
//!
//! `GET` lists the keys, `POST .../generate` makes an `ed25519` key, `POST .../import` stores a
//! private key that the user pastes, and `DELETE .../{name}` removes a key. No answer has a
//! private key or a passphrase. A change reaches the runners as for the secrets.

use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use perry_protocol::rest::{GenerateSshKeyRequest, ImportSshKeyRequest, List};
use perry_protocol::{SshKeyInfo, WorkspaceId};

use super::config::sync_headers;
use super::error::{ApiErr, ApiResult};
use super::extract::{Auth, Body, Path};
use super::state::AppState;
use crate::db::{Action, DbError, NewSshKey, SecretScope};
use crate::identity::AuthenticatedUser;
use crate::ssh_keys::{self as keys, MAX_KEYS_PER_LEVEL};

/// The level of a key.
#[derive(Clone)]
enum Level {
    Global,
    Workspace(WorkspaceId),
    User(String),
}

impl Level {
    fn scope(&self) -> SecretScope {
        match self {
            Level::Global => SecretScope::Global,
            Level::Workspace(_) => SecretScope::Workspace,
            Level::User(_) => SecretScope::User,
        }
    }

    fn owner(&self) -> Option<String> {
        match self {
            Level::Global => None,
            Level::Workspace(ws) => Some(ws.to_string()),
            Level::User(user) => Some(user.clone()),
        }
    }
}

/// Send the change to the runners. Returns the sync header.
async fn push(st: &AppState, level: &Level) -> HeaderMap {
    match level {
        Level::Global => super::config::push(st, crate::db::ConfigScope::Global, None).await,
        Level::Workspace(ws) => {
            super::config::push(st, crate::db::ConfigScope::Workspace, Some(*ws)).await
        }
        Level::User(user) => {
            keys::push_user_keys(st, user).await;
            sync_headers(true)
        }
    }
}

async fn list_level(st: &AppState, level: &Level) -> ApiResult<Json<List<SshKeyInfo>>> {
    let rows = st
        .db
        .list_ssh_keys(level.scope(), level.owner().as_deref())
        .await?;
    Ok(Json(List {
        items: rows.iter().map(keys::info).collect(),
    }))
}

async fn add(
    st: &AppState,
    level: &Level,
    name: &str,
    material: keys::KeyMaterial,
) -> ApiResult<(StatusCode, HeaderMap, Json<SshKeyInfo>)> {
    let owner = level.owner();
    let count = st
        .db
        .list_ssh_keys(level.scope(), owner.as_deref())
        .await?
        .len() as i64;
    if count >= MAX_KEYS_PER_LEVEL {
        return Err(ApiErr::new(
            StatusCode::CONFLICT,
            "limit",
            format!("a level has at most {MAX_KEYS_PER_LEVEL} SSH keys"),
        ));
    }
    let row = st
        .db
        .insert_ssh_key(NewSshKey {
            scope: level.scope(),
            owner_id: owner.as_deref(),
            name,
            key_type: &material.key_type,
            public_key: &material.public_key,
            fingerprint: &material.fingerprint,
            has_passphrase: material.has_passphrase,
            private_key: material.private_key.as_bytes(),
        })
        .await?;
    let headers = push(st, level).await;
    Ok((StatusCode::CREATED, headers, Json(keys::info(&row))))
}

async fn generate_level(
    st: &AppState,
    level: &Level,
    req: GenerateSshKeyRequest,
) -> ApiResult<(StatusCode, HeaderMap, Json<SshKeyInfo>)> {
    keys::check_name(&req.name).map_err(ApiErr::bad_request)?;
    if req.passphrase.as_ref().is_some_and(|p| p.len() > 1024) {
        return Err(ApiErr::bad_request(
            "the passphrase is longer than 1024 bytes",
        ));
    }
    let name = req.name.clone();
    // The key derivation of a passphrase takes some time. Keep it off the async threads.
    let material =
        tokio::task::spawn_blocking(move || keys::generate(&req.name, req.passphrase.as_deref()))
            .await
            .map_err(ApiErr::internal)?
            .map_err(ApiErr::internal)?;
    add(st, level, &name, material).await
}

async fn import_level(
    st: &AppState,
    level: &Level,
    req: ImportSshKeyRequest,
) -> ApiResult<(StatusCode, HeaderMap, Json<SshKeyInfo>)> {
    keys::check_name(&req.name).map_err(ApiErr::bad_request)?;
    let material = keys::import(&req.private_key).map_err(ApiErr::bad_request)?;
    add(st, level, &req.name, material).await
}

async fn delete_level(
    st: &AppState,
    level: &Level,
    name: &str,
) -> ApiResult<(StatusCode, HeaderMap)> {
    st.db
        .delete_ssh_key(level.scope(), level.owner().as_deref(), name)
        .await
        .map_err(|e| match e {
            DbError::NotFound => ApiErr::not_found("SSH key"),
            other => other.into(),
        })?;
    let headers = push(st, level).await;
    Ok((StatusCode::NO_CONTENT, headers))
}

// ---- the instance ----

/// `GET /config/global/ssh-keys`. Any signed-in user can read the public keys.
pub async fn list_global(
    State(st): State<AppState>,
    Auth(_user): Auth,
) -> ApiResult<Json<List<SshKeyInfo>>> {
    list_level(&st, &Level::Global).await
}

/// `POST /config/global/ssh-keys/generate`.
pub async fn generate_global(
    State(st): State<AppState>,
    Auth(user): Auth,
    Body(req): Body<GenerateSshKeyRequest>,
) -> ApiResult<(StatusCode, HeaderMap, Json<SshKeyInfo>)> {
    super::config::require_admin(&st, &user).await?;
    generate_level(&st, &Level::Global, req).await
}

/// `POST /config/global/ssh-keys/import`.
pub async fn import_global(
    State(st): State<AppState>,
    Auth(user): Auth,
    Body(req): Body<ImportSshKeyRequest>,
) -> ApiResult<(StatusCode, HeaderMap, Json<SshKeyInfo>)> {
    super::config::require_admin(&st, &user).await?;
    import_level(&st, &Level::Global, req).await
}

/// `DELETE /config/global/ssh-keys/{name}`.
pub async fn delete_global(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path(name): Path<String>,
) -> ApiResult<(StatusCode, HeaderMap)> {
    super::config::require_admin(&st, &user).await?;
    delete_level(&st, &Level::Global, &name).await
}

// ---- a workspace ----

/// `GET /workspaces/{ws}/ssh-keys` (`View`).
pub async fn list_workspace(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path(ws): Path<WorkspaceId>,
) -> ApiResult<Json<List<SshKeyInfo>>> {
    st.authorize(&user, &ws.to_string(), Action::View).await?;
    list_level(&st, &Level::Workspace(ws)).await
}

/// `POST /workspaces/{ws}/ssh-keys/generate` (`ManageSecrets`).
pub async fn generate_workspace(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path(ws): Path<WorkspaceId>,
    Body(req): Body<GenerateSshKeyRequest>,
) -> ApiResult<(StatusCode, HeaderMap, Json<SshKeyInfo>)> {
    st.authorize_write(&user, &ws.to_string(), Action::ManageSecrets)
        .await?;
    generate_level(&st, &Level::Workspace(ws), req).await
}

/// `POST /workspaces/{ws}/ssh-keys/import` (`ManageSecrets`).
pub async fn import_workspace(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path(ws): Path<WorkspaceId>,
    Body(req): Body<ImportSshKeyRequest>,
) -> ApiResult<(StatusCode, HeaderMap, Json<SshKeyInfo>)> {
    st.authorize_write(&user, &ws.to_string(), Action::ManageSecrets)
        .await?;
    import_level(&st, &Level::Workspace(ws), req).await
}

/// `DELETE /workspaces/{ws}/ssh-keys/{name}` (`ManageSecrets`).
pub async fn delete_workspace(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path((ws, name)): Path<(WorkspaceId, String)>,
) -> ApiResult<(StatusCode, HeaderMap)> {
    st.authorize_write(&user, &ws.to_string(), Action::ManageSecrets)
        .await?;
    delete_level(&st, &Level::Workspace(ws), &name).await
}

// ---- the signed-in user ----

fn me(user: &AuthenticatedUser) -> Level {
    Level::User(user.user_id.clone())
}

/// `GET /users/me/ssh-keys`.
pub async fn list_user(
    State(st): State<AppState>,
    Auth(user): Auth,
) -> ApiResult<Json<List<SshKeyInfo>>> {
    list_level(&st, &me(&user)).await
}

/// `POST /users/me/ssh-keys/generate`.
pub async fn generate_user(
    State(st): State<AppState>,
    Auth(user): Auth,
    Body(req): Body<GenerateSshKeyRequest>,
) -> ApiResult<(StatusCode, HeaderMap, Json<SshKeyInfo>)> {
    generate_level(&st, &me(&user), req).await
}

/// `POST /users/me/ssh-keys/import`.
pub async fn import_user(
    State(st): State<AppState>,
    Auth(user): Auth,
    Body(req): Body<ImportSshKeyRequest>,
) -> ApiResult<(StatusCode, HeaderMap, Json<SshKeyInfo>)> {
    import_level(&st, &me(&user), req).await
}

/// `DELETE /users/me/ssh-keys/{name}`.
pub async fn delete_user(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path(name): Path<String>,
) -> ApiResult<(StatusCode, HeaderMap)> {
    delete_level(&st, &me(&user), &name).await
}
