//! Dotfiles (design-v11 section 4).
//!
//! - The instance level (`/config/global/dotfiles`) is for instance admins.
//! - The workspace level (`/workspaces/{ws}/dotfiles`) is for owners and admins
//!   (`Action::ManageDotfiles`), for reads too: a dotfile can hold a token (`.npmrc`), and the
//!   routes of the config files let every member read.
//! - `PUT` takes `If-Match: <revision>` (replace a known version) or `If-None-Match: *` (create
//!   only), as the config files do. A failed condition gives 412.
//! - After a change the handler pushes the effective files to the runners (all workspaces for
//!   the instance level). A failed push does not fail the request. The response has the header
//!   `x-perry-sync` (see `config.rs`).

use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use perry_protocol::dotfiles::{self as proto, Dotfile, PutDotfileRequest, WorkspaceDotfiles};
use perry_protocol::rest::List;
use perry_protocol::{UserId, WorkspaceId};

use super::config::{push, require_admin};
use super::error::{ApiErr, ApiResult};
use super::extract::{Auth, Body, Path, if_match, if_none_match_any};
use super::mapping;
use super::state::AppState;
use crate::db::{Action, ConfigScope, DotfileRow, Precondition};
use crate::identity::AuthenticatedUser;
use crate::layers::dotfiles::{self, merge};

fn bad(code: &'static str, message: impl Into<String>) -> ApiErr {
    ApiErr::new(StatusCode::BAD_REQUEST, code, message)
}

fn view(row: &DotfileRow) -> ApiResult<Dotfile> {
    Ok(Dotfile {
        path: row.path.clone(),
        content: row.content.clone(),
        unset: row.unset,
        revision: u64::try_from(row.revision).unwrap_or(0),
        updated_by: Some(mapping::id::<UserId>(&row.updated_by)?),
        updated_at: row.updated_at.clone(),
    })
}

fn check_path(path: &str) -> ApiResult<()> {
    proto::check_path(path).map_err(|e| bad(e.code(), e.message().to_owned()))
}

/// Check the effective set that a change gives. `instance` and `workspace` are the rows of the
/// two levels after the change.
fn check_set(instance: &[DotfileRow], workspace: &[DotfileRow], what: &str) -> ApiResult<()> {
    // The merge joins paths that differ only in case, so look for them in each level first.
    for rows in [instance, workspace] {
        let mut seen = std::collections::HashSet::new();
        for row in rows {
            if !seen.insert(row.path.to_ascii_lowercase()) {
                return Err(bad(
                    proto::DOTFILE_ERROR_CONFLICT,
                    format!("{what}: `{}` is in the level two times (case)", row.path),
                ));
            }
        }
    }
    merge(instance, workspace).check().map_err(|text| {
        let code = if text.starts_with("there are more") {
            proto::DOTFILE_ERROR_TOO_MANY
        } else {
            proto::DOTFILE_ERROR_CONFLICT
        };
        bad(code, format!("{what}: {text}"))
    })
}

/// The rows of a level after one change: the old rows without the exact path, and the new row.
fn candidate(
    rows: &[DotfileRow],
    workspace_id: Option<&str>,
    path: &str,
    content: Option<&str>,
) -> Vec<DotfileRow> {
    let mut out: Vec<DotfileRow> = rows.iter().filter(|r| r.path != path).cloned().collect();
    out.push(DotfileRow {
        id: String::new(),
        workspace_id: workspace_id.map(str::to_owned),
        path: path.to_owned(),
        content: content.map(str::to_owned),
        unset: content.is_none(),
        updated_by: String::new(),
        updated_at: String::new(),
        revision: 0,
    });
    out
}

/// Read what a `PUT` body says: a text, or `unset`. Exactly one.
fn body_content(req: &PutDotfileRequest, workspace_level: bool) -> ApiResult<Option<String>> {
    match (&req.content, req.unset) {
        (Some(_), true) => Err(ApiErr::bad_request("give content or unset, not both")),
        (None, false) => Err(ApiErr::bad_request("give content or unset")),
        (None, true) if !workspace_level => {
            Err(ApiErr::bad_request("the instance level has no unset entry"))
        }
        (Some(text), false) => {
            proto::check_content(text).map_err(|m| bad(proto::DOTFILE_ERROR_INVALID_CONTENT, m))?;
            Ok(Some(text.clone()))
        }
        (None, true) => Ok(None),
    }
}

fn precondition(headers: &HeaderMap) -> ApiResult<Precondition> {
    Ok(match (if_match(headers)?, if_none_match_any(headers)) {
        (Some(_), true) => {
            return Err(ApiErr::bad_request(
                "use If-Match or If-None-Match, not both",
            ));
        }
        (Some(revision), false) => Precondition::Revision(revision),
        (None, true) => Precondition::Absent,
        (None, false) => Precondition::None,
    })
}

async fn put(
    st: &AppState,
    user: &AuthenticatedUser,
    ws: Option<WorkspaceId>,
    path: &str,
    req: PutDotfileRequest,
    headers: &HeaderMap,
) -> ApiResult<(HeaderMap, Json<Dotfile>)> {
    check_path(path)?;
    let content = body_content(&req, ws.is_some())?;
    let when = precondition(headers)?;
    let ws_id = ws.map(|w| w.to_string());
    let guard = dotfiles::lock().await;
    let instance = st.db.list_dotfiles(None).await?;
    match ws_id.as_deref() {
        Some(id) => {
            let own = st.db.list_dotfiles(Some(id)).await?;
            let after = candidate(&own, Some(id), path, content.as_deref());
            check_set(&instance, &after, "the files of the workspace")?;
        }
        None => {
            let after = candidate(&instance, None, path, content.as_deref());
            check_set(&after, &[], "the files of the instance")?;
            // The change also reaches each workspace that has its own files.
            for id in st.db.workspaces_with_dotfiles().await? {
                let own = st.db.list_dotfiles(Some(&id)).await?;
                check_set(&after, &own, &format!("the files of workspace {id}"))?;
            }
        }
    }
    let row = st
        .db
        .put_dotfile_if(
            ws_id.as_deref(),
            path,
            content.as_deref(),
            &user.user_id,
            when,
        )
        .await?;
    drop(guard);
    let scope = if ws.is_some() {
        ConfigScope::Workspace
    } else {
        ConfigScope::Global
    };
    let headers = push(st, scope, ws).await;
    Ok((headers, Json(view(&row)?)))
}

async fn delete(
    st: &AppState,
    ws: Option<WorkspaceId>,
    path: &str,
) -> ApiResult<(StatusCode, HeaderMap)> {
    check_path(path)?;
    let ws_id = ws.map(|w| w.to_string());
    let guard = dotfiles::lock().await;
    // A removed unset entry shows the instance file again. The set must stay valid.
    if let Some(id) = ws_id.as_deref() {
        let instance = st.db.list_dotfiles(None).await?;
        let mut own = st.db.list_dotfiles(Some(id)).await?;
        own.retain(|r| r.path != path);
        check_set(&instance, &own, "the files of the workspace")?;
    }
    st.db
        .delete_dotfile(ws_id.as_deref(), path)
        .await
        .map_err(|e| match e {
            crate::db::DbError::NotFound => ApiErr::not_found("dotfile"),
            other => other.into(),
        })?;
    drop(guard);
    let scope = if ws.is_some() {
        ConfigScope::Workspace
    } else {
        ConfigScope::Global
    };
    let headers = push(st, scope, ws).await;
    Ok((StatusCode::NO_CONTENT, headers))
}

async fn get(st: &AppState, ws: Option<&str>, path: &str) -> ApiResult<Json<Dotfile>> {
    check_path(path)?;
    let row = st
        .db
        .get_dotfile(ws, path)
        .await?
        .ok_or_else(|| ApiErr::not_found("dotfile"))?;
    Ok(Json(view(&row)?))
}

// ---- instance level ----

pub async fn list_global(
    State(st): State<AppState>,
    Auth(user): Auth,
) -> ApiResult<Json<List<Dotfile>>> {
    require_admin(&st, &user).await?;
    let items = st
        .db
        .list_dotfiles(None)
        .await?
        .iter()
        .map(view)
        .collect::<Result<_, _>>()?;
    Ok(Json(List { items }))
}

pub async fn get_global(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path(path): Path<String>,
) -> ApiResult<Json<Dotfile>> {
    require_admin(&st, &user).await?;
    get(&st, None, &path).await
}

pub async fn put_global(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path(path): Path<String>,
    headers: HeaderMap,
    Body(req): Body<PutDotfileRequest>,
) -> ApiResult<(HeaderMap, Json<Dotfile>)> {
    require_admin(&st, &user).await?;
    put(&st, &user, None, &path, req, &headers).await
}

pub async fn delete_global(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path(path): Path<String>,
) -> ApiResult<(StatusCode, HeaderMap)> {
    require_admin(&st, &user).await?;
    delete(&st, None, &path).await
}

// ---- workspace level ----

pub async fn list_workspace(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path(ws): Path<WorkspaceId>,
) -> ApiResult<Json<WorkspaceDotfiles>> {
    let id = ws.to_string();
    st.authorize(&user, &id, Action::ManageDotfiles).await?;
    let instance = st.db.list_dotfiles(None).await?;
    let own = st.db.list_dotfiles(Some(&id)).await?;
    let merged = merge(&instance, &own);
    Ok(Json(WorkspaceDotfiles {
        items: own.iter().map(view).collect::<Result<_, _>>()?,
        inherited: merged.inherited,
        effective: merged.effective,
    }))
}

pub async fn get_workspace(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path((ws, path)): Path<(WorkspaceId, String)>,
) -> ApiResult<Json<Dotfile>> {
    let id = ws.to_string();
    st.authorize(&user, &id, Action::ManageDotfiles).await?;
    get(&st, Some(&id), &path).await
}

pub async fn put_workspace(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path((ws, path)): Path<(WorkspaceId, String)>,
    headers: HeaderMap,
    Body(req): Body<PutDotfileRequest>,
) -> ApiResult<(HeaderMap, Json<Dotfile>)> {
    st.authorize_write(&user, &ws.to_string(), Action::ManageDotfiles)
        .await?;
    put(&st, &user, Some(ws), &path, req, &headers).await
}

pub async fn delete_workspace(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path((ws, path)): Path<(WorkspaceId, String)>,
) -> ApiResult<(StatusCode, HeaderMap)> {
    st.authorize_write(&user, &ws.to_string(), Action::ManageDotfiles)
        .await?;
    delete(&st, Some(ws), &path).await
}
