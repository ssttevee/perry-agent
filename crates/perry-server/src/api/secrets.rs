//! Workspace secrets (design sections 7 and 14).
//!
//! Only owners and instance admins can use these paths. No response has a secret value.
//! Names: `provider.<name>` (a pi provider API key) and `git.<host>` (a git credential).
//! Names that start with `perry.` are reserved. They are hidden and cannot be written.
//! After a change the handler pushes to the runner, like the config handlers.

use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use perry_protocol::rest::*;
use perry_protocol::{self as p, WorkspaceId};

use super::config::sync_headers;
use super::error::{ApiErr, ApiResult};
use super::extract::{Auth, Body, Path};
use super::state::AppState;
use crate::db::{Action, DbError, SecretMeta, SecretScope};
use crate::layers::{self, rules};

fn view(meta: &SecretMeta) -> p::SecretInfo {
    p::SecretInfo {
        scope: p::SecretScope::Workspace,
        name: meta.name.clone(),
        updated_at: meta.updated_at.clone(),
    }
}

pub async fn list(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path(ws): Path<WorkspaceId>,
) -> ApiResult<Json<List<p::SecretInfo>>> {
    let id = ws.to_string();
    st.authorize(&user, &id, Action::ManageSecrets).await?;
    let rows = st
        .db
        .list_secrets(SecretScope::Workspace, Some(&id))
        .await?;
    let items = rows
        .iter()
        .filter(|m| !rules::is_hidden(&m.name))
        .map(view)
        .collect();
    Ok(Json(List { items }))
}

pub async fn get(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path((ws, name)): Path<(WorkspaceId, String)>,
) -> ApiResult<Json<p::SecretInfo>> {
    let id = ws.to_string();
    st.authorize(&user, &id, Action::ManageSecrets).await?;
    let rows = st
        .db
        .list_secrets(SecretScope::Workspace, Some(&id))
        .await?;
    rows.iter()
        .find(|m| m.name == name && !rules::is_hidden(&m.name))
        .map(|m| Json(view(m)))
        .ok_or_else(|| ApiErr::not_found("secret"))
}

pub async fn put(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path((ws, name)): Path<(WorkspaceId, String)>,
    Body(req): Body<PutSecretRequest>,
) -> ApiResult<(HeaderMap, Json<p::SecretInfo>)> {
    let id = ws.to_string();
    st.authorize_write(&user, &id, Action::ManageSecrets)
        .await?;
    let kind = rules::check_secret_name(&name).map_err(ApiErr::bad_request)?;
    rules::check_secret_value(&kind, &req.value).map_err(ApiErr::bad_request)?;
    let meta = st
        .db
        .put_secret(
            SecretScope::Workspace,
            Some(&id),
            &name,
            req.value.as_bytes(),
        )
        .await?;
    let headers = push(&st, ws).await;
    Ok((headers, Json(view(&meta))))
}

pub async fn delete(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path((ws, name)): Path<(WorkspaceId, String)>,
) -> ApiResult<(StatusCode, HeaderMap)> {
    let id = ws.to_string();
    st.authorize_write(&user, &id, Action::ManageSecrets)
        .await?;
    if rules::is_hidden(&name) {
        return Err(ApiErr::bad_request(
            "names that start with perry. are reserved",
        ));
    }
    st.db
        .delete_secret(SecretScope::Workspace, Some(&id), &name)
        .await
        .map_err(|e| match e {
            DbError::NotFound => ApiErr::not_found("secret"),
            other => other.into(),
        })?;
    let headers = push(&st, ws).await;
    Ok((StatusCode::NO_CONTENT, headers))
}

// ---- global secrets (WI-139) ----
//
// Instance admins manage the global secrets. A global `provider.<name>` secret gives a key to
// all workspaces. A workspace secret with the same name wins (design section 10).

fn global_view(meta: &SecretMeta) -> p::SecretInfo {
    p::SecretInfo {
        scope: p::SecretScope::Global,
        ..view(meta)
    }
}

/// `GET /config/global/secrets`: the names of the global secrets. Never a value.
pub async fn list_global(
    State(st): State<AppState>,
    Auth(user): Auth,
) -> ApiResult<Json<List<p::SecretInfo>>> {
    super::config::require_admin(&st, &user).await?;
    let rows = st.db.list_secrets(SecretScope::Global, None).await?;
    let items = rows
        .iter()
        .filter(|m| !rules::is_hidden(&m.name))
        .map(global_view)
        .collect();
    Ok(Json(List { items }))
}

/// `PUT /config/global/secrets/{name}`.
pub async fn put_global(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path(name): Path<String>,
    Body(req): Body<PutSecretRequest>,
) -> ApiResult<(HeaderMap, Json<p::SecretInfo>)> {
    super::config::require_admin(&st, &user).await?;
    let kind = rules::check_secret_name(&name).map_err(ApiErr::bad_request)?;
    rules::check_secret_value(&kind, &req.value).map_err(ApiErr::bad_request)?;
    let meta = st
        .db
        .put_secret(SecretScope::Global, None, &name, req.value.as_bytes())
        .await?;
    let headers = super::config::push(&st, crate::db::ConfigScope::Global, None).await;
    Ok((headers, Json(global_view(&meta))))
}

/// `DELETE /config/global/secrets/{name}`.
pub async fn delete_global(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path(name): Path<String>,
) -> ApiResult<(StatusCode, HeaderMap)> {
    super::config::require_admin(&st, &user).await?;
    if rules::is_hidden(&name) {
        return Err(ApiErr::bad_request(
            "names that start with perry. are reserved",
        ));
    }
    st.db
        .delete_secret(SecretScope::Global, None, &name)
        .await
        .map_err(|e| match e {
            DbError::NotFound => ApiErr::not_found("secret"),
            other => other.into(),
        })?;
    let headers = super::config::push(&st, crate::db::ConfigScope::Global, None).await;
    Ok((StatusCode::NO_CONTENT, headers))
}

async fn push(st: &AppState, ws: WorkspaceId) -> HeaderMap {
    match layers::push_workspace(&st.db, st.runner.as_ref(), ws).await {
        Ok(()) => sync_headers(true),
        Err(err) => {
            tracing::warn!(workspace = %ws, %err, "secrets push failed");
            sync_headers(false)
        }
    }
}
