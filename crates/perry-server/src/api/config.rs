//! Config layer files (design sections 7, 10 and 14).
//!
//! - The global layer is for instance admins (read and write).
//! - The workspace layer: every member can read. Owners, editors and admins can write.
//! - After a save the handler pushes the layers to the runner (see `crate::layers`). A failed
//!   push does not fail the request. The response has the header `x-perry-sync: pending`.

use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use perry_protocol::rest::*;
use perry_protocol::{self as p, WorkspaceId};

use super::error::{ApiErr, ApiResult};
use super::extract::{Auth, Body, Path, if_match, if_none_match_any};
use super::mapping;
use super::state::AppState;
use crate::db::{self, Action, ConfigScope, Precondition};
use crate::identity::AuthenticatedUser;
use crate::layers::{self, rules};

/// The header that tells whether the runners have the change.
pub const SYNC_HEADER: &str = "x-perry-sync";

pub(super) fn sync_headers(ok: bool) -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(
        SYNC_HEADER,
        HeaderValue::from_static(if ok { "ok" } else { "pending" }),
    );
    headers
}

fn view(row: &db::ConfigFile) -> ApiResult<p::ConfigFile> {
    Ok(p::ConfigFile {
        scope: match row.scope {
            ConfigScope::Global => p::ConfigScope::Global,
            ConfigScope::Workspace => p::ConfigScope::Workspace,
        },
        workspace_id: row
            .workspace_id
            .as_deref()
            .map(mapping::id::<WorkspaceId>)
            .transpose()?,
        path: row.path.clone(),
        content: row.content.clone(),
        updated_by: Some(mapping::id(&row.updated_by)?),
        updated_at: row.updated_at.clone(),
        revision: u64::try_from(row.revision).unwrap_or(0),
    })
}

pub(super) async fn require_admin(st: &AppState, user: &AuthenticatedUser) -> ApiResult<()> {
    if st
        .db
        .can(&user.user_id, Action::EditGlobalConfig, None)
        .await?
    {
        Ok(())
    } else {
        Err(ApiErr::forbidden(
            "only instance admins can use the global config",
        ))
    }
}

/// Push after a change. Return the sync header.
pub(super) async fn push(st: &AppState, scope: ConfigScope, ws: Option<WorkspaceId>) -> HeaderMap {
    let ok = match (scope, ws) {
        (ConfigScope::Workspace, Some(ws)) => {
            match layers::push_workspace(&st.db, st.runner.as_ref(), ws).await {
                Ok(()) => true,
                Err(err) => {
                    tracing::warn!(workspace = %ws, %err, "config push failed");
                    false
                }
            }
        }
        _ => match layers::push_all(&st.db, st.runner.as_ref()).await {
            Ok(failures) => {
                for (ws, err) in &failures {
                    tracing::warn!(workspace = %ws, %err, "config push failed");
                }
                failures.is_empty()
            }
            Err(err) => {
                tracing::warn!(%err, "config push failed");
                false
            }
        },
    };
    sync_headers(ok)
}

async fn list(
    st: &AppState,
    scope: ConfigScope,
    ws: Option<&str>,
) -> ApiResult<Json<List<p::ConfigFile>>> {
    let rows = st.db.list_config_files(scope, ws).await?;
    let items = rows.iter().map(view).collect::<Result<_, _>>()?;
    Ok(Json(List { items }))
}

async fn get(
    st: &AppState,
    scope: ConfigScope,
    ws: Option<&str>,
    path: &str,
) -> ApiResult<Json<p::ConfigFile>> {
    let row = st
        .db
        .get_config_file(scope, ws, path)
        .await?
        .ok_or_else(|| ApiErr::not_found("config file"))?;
    Ok(Json(view(&row)?))
}

async fn put(
    st: &AppState,
    user: &AuthenticatedUser,
    scope: ConfigScope,
    ws: Option<WorkspaceId>,
    path: &str,
    req: PutConfigFileRequest,
    headers: &HeaderMap,
) -> ApiResult<(HeaderMap, Json<p::ConfigFile>)> {
    // `If-Match: <revision>` replaces a known version. `If-None-Match: *` creates only.
    let when = match (if_match(headers)?, if_none_match_any(headers)) {
        (Some(_), true) => {
            return Err(ApiErr::bad_request(
                "use If-Match or If-None-Match, not both",
            ));
        }
        (Some(revision), false) => Precondition::Revision(revision),
        (None, true) => Precondition::Absent,
        (None, false) => Precondition::None,
    };
    let ws_id = ws.map(|w| w.to_string());
    rules::check_layer_path(path).map_err(ApiErr::bad_request)?;
    rules::check_layer_content(&req.content).map_err(ApiErr::bad_request)?;
    let guard = layers::lock_layer(scope, ws_id.as_deref()).await;
    layers::check_candidate(&st.db, scope, ws_id.as_deref(), path, Some(&req.content))
        .await
        .map_err(ApiErr::bad_request)?;
    let row = st
        .db
        .put_config_file_if(
            scope,
            ws_id.as_deref(),
            path,
            &req.content,
            &user.user_id,
            when,
        )
        .await?;
    drop(guard);
    let headers = push(st, scope, ws).await;
    Ok((headers, Json(view(&row)?)))
}

async fn delete(
    st: &AppState,
    scope: ConfigScope,
    ws: Option<WorkspaceId>,
    path: &str,
) -> ApiResult<(StatusCode, HeaderMap)> {
    let ws_id = ws.map(|w| w.to_string());
    rules::check_layer_path(path).map_err(ApiErr::bad_request)?;
    st.db
        .delete_config_file(scope, ws_id.as_deref(), path)
        .await
        .map_err(|e| match e {
            db::DbError::NotFound => ApiErr::not_found("config file"),
            other => other.into(),
        })?;
    let headers = push(st, scope, ws).await;
    Ok((StatusCode::NO_CONTENT, headers))
}

// ---- global layer ----

pub async fn list_global(
    State(st): State<AppState>,
    Auth(user): Auth,
) -> ApiResult<Json<List<p::ConfigFile>>> {
    require_admin(&st, &user).await?;
    list(&st, ConfigScope::Global, None).await
}

pub async fn get_global(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path(path): Path<String>,
) -> ApiResult<Json<p::ConfigFile>> {
    require_admin(&st, &user).await?;
    get(&st, ConfigScope::Global, None, &path).await
}

pub async fn put_global(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path(path): Path<String>,
    headers: HeaderMap,
    Body(req): Body<PutConfigFileRequest>,
) -> ApiResult<(HeaderMap, Json<p::ConfigFile>)> {
    require_admin(&st, &user).await?;
    put(&st, &user, ConfigScope::Global, None, &path, req, &headers).await
}

pub async fn delete_global(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path(path): Path<String>,
) -> ApiResult<(StatusCode, HeaderMap)> {
    require_admin(&st, &user).await?;
    delete(&st, ConfigScope::Global, None, &path).await
}

// ---- workspace layer ----

pub async fn list_workspace(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path(ws): Path<WorkspaceId>,
) -> ApiResult<Json<List<p::ConfigFile>>> {
    let id = ws.to_string();
    st.authorize(&user, &id, Action::View).await?;
    list(&st, ConfigScope::Workspace, Some(&id)).await
}

pub async fn get_workspace(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path((ws, path)): Path<(WorkspaceId, String)>,
) -> ApiResult<Json<p::ConfigFile>> {
    let id = ws.to_string();
    st.authorize(&user, &id, Action::View).await?;
    get(&st, ConfigScope::Workspace, Some(&id), &path).await
}

pub async fn put_workspace(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path((ws, path)): Path<(WorkspaceId, String)>,
    headers: HeaderMap,
    Body(req): Body<PutConfigFileRequest>,
) -> ApiResult<(HeaderMap, Json<p::ConfigFile>)> {
    st.authorize_write(&user, &ws.to_string(), Action::ManageWorkspaceConfig)
        .await?;
    put(
        &st,
        &user,
        ConfigScope::Workspace,
        Some(ws),
        &path,
        req,
        &headers,
    )
    .await
}

pub async fn delete_workspace(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path((ws, path)): Path<(WorkspaceId, String)>,
) -> ApiResult<(StatusCode, HeaderMap)> {
    st.authorize_write(&user, &ws.to_string(), Action::ManageWorkspaceConfig)
        .await?;
    delete(&st, ConfigScope::Workspace, Some(ws), &path).await
}
