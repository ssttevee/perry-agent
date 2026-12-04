//! Environment settings (design-v9 section 11.5).
//!
//! - `GET` and `PUT /config/global/env`: the instance level. Instance admins only.
//! - `GET /workspaces/{ws}/env`: every member who can view the workspace.
//! - `PUT /workspaces/{ws}/env`: the owner of the workspace and instance admins.
//!
//! A `PUT` replaces the list of one level. It needs the `revision` that the client read. An old
//! revision gives 409 `revision_conflict`. After a change the handler pushes the effective
//! environment to the runners (all runners for the instance level). A failed push does not fail
//! the request. The response has the header `x-perry-sync` (see `config.rs`).

use std::collections::HashSet;

use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use perry_protocol::WorkspaceId;
use perry_protocol::env_settings::{
    self as env, EnvVar, GlobalEnv, PutGlobalEnv, PutWorkspaceEnv, WorkspaceEnv, WorkspaceEnvVar,
};

use super::config::{push, require_admin};
use super::error::{ApiErr, ApiResult};
use super::extract::{Auth, Body, Path};
use super::state::AppState;
use crate::db::{Action, ConfigScope, DbError, EnvList, EnvRow};
use crate::layers::env::merge;

fn bad(code: &'static str, message: impl Into<String>) -> ApiErr {
    ApiErr::new(StatusCode::BAD_REQUEST, code, message)
}

fn stale() -> ApiErr {
    ApiErr::new(
        StatusCode::CONFLICT,
        env::ENV_ERROR_REVISION,
        "changed by someone else; reload and try again",
    )
}

fn revision_of(list: &EnvList) -> u64 {
    u64::try_from(list.revision).unwrap_or(0)
}

/// Check one level: the count, the names, the values and the duplicates. Names are never in
/// the message of a value error, but a name is not secret, so the message may name it.
fn check_rows<'a>(
    rows: impl ExactSizeIterator<Item = (&'a str, Option<&'a str>)>,
) -> ApiResult<()> {
    if rows.len() > env::MAX_VARIABLES {
        return Err(bad(
            env::ENV_ERROR_TOO_MANY,
            format!("a level has at most {} variables", env::MAX_VARIABLES),
        ));
    }
    let mut seen = HashSet::new();
    for (name, value) in rows {
        env::check_name(name).map_err(|e| match e {
            env::NameError::Invalid => bad(
                e.code(),
                format!("`{name}` is not a valid name (letters, digits and `_`, at most 128)"),
            ),
            env::NameError::Reserved => bad(e.code(), format!("`{name}` is a reserved name")),
        })?;
        if value.is_some_and(|v| v.contains('\0')) {
            return Err(ApiErr::bad_request(format!(
                "the value of `{name}` has a NUL character"
            )));
        }
        if value.is_some_and(|v| v.len() > env::MAX_VALUE_BYTES) {
            return Err(bad(
                env::ENV_ERROR_VALUE_TOO_LONG,
                format!(
                    "the value of `{name}` is longer than {} bytes",
                    env::MAX_VALUE_BYTES
                ),
            ));
        }
        if !seen.insert(name) {
            return Err(ApiErr::bad_request(format!(
                "`{name}` is in the list two times"
            )));
        }
    }
    Ok(())
}

fn global_view(list: &EnvList) -> GlobalEnv {
    GlobalEnv {
        items: list
            .rows
            .iter()
            .map(|r| EnvVar {
                name: r.name.clone(),
                value: r.value.clone().unwrap_or_default(),
            })
            .collect(),
        revision: revision_of(list),
    }
}

async fn workspace_view(st: &AppState, ws: &str) -> ApiResult<WorkspaceEnv> {
    let instance = st.db.list_env(None).await?;
    let own = st.db.list_env(Some(ws)).await?;
    let merged = merge(&instance.rows, &own.rows, ws);
    Ok(WorkspaceEnv {
        items: own
            .rows
            .iter()
            .map(|r| WorkspaceEnvVar {
                name: r.name.clone(),
                value: r.value.clone(),
                unset: r.unset,
            })
            .collect(),
        inherited: merged.inherited,
        effective: merged.effective,
        revision: revision_of(&own),
    })
}

/// Tell the clients that a level changed (`ServerMsg::EnvSettingsChanged`). A workspace change
/// goes to the connections that watch the workspace. The instance level goes to all
/// connections, because it changes the inherited values of every workspace.
fn publish_changed(st: &AppState, workspace: Option<WorkspaceId>) {
    use perry_protocol::client_ws::ServerMsg;
    let msg = ServerMsg::EnvSettingsChanged {
        workspace_id: workspace,
    };
    match workspace {
        Some(ws) => st
            .hub
            .publish(ws, &[perry_protocol::Topic::Workspace(ws)], &msg),
        None => {
            for (conn, _) in st.hub.connections() {
                st.hub.send_to(conn, msg.clone());
            }
        }
    }
}

pub async fn get_global(
    State(st): State<AppState>,
    Auth(user): Auth,
) -> ApiResult<Json<GlobalEnv>> {
    require_admin(&st, &user).await?;
    Ok(Json(global_view(&st.db.list_env(None).await?)))
}

pub async fn put_global(
    State(st): State<AppState>,
    Auth(user): Auth,
    Body(req): Body<PutGlobalEnv>,
) -> ApiResult<(HeaderMap, Json<GlobalEnv>)> {
    require_admin(&st, &user).await?;
    check_rows(
        req.items
            .iter()
            .map(|v| (v.name.as_str(), Some(v.value.as_str()))),
    )?;
    let rows: Vec<EnvRow> = req
        .items
        .into_iter()
        .map(|v| EnvRow {
            name: v.name,
            value: Some(v.value),
            unset: false,
        })
        .collect();
    let expected = i64::try_from(req.revision).map_err(|_| stale())?;
    let list = st
        .db
        .replace_env(None, &rows, expected, &user.user_id)
        .await
        .map_err(|e| match e {
            DbError::RevisionMismatch => stale(),
            other => other.into(),
        })?;
    let headers = push(&st, ConfigScope::Global, None).await;
    publish_changed(&st, None);
    Ok((headers, Json(global_view(&list))))
}

pub async fn get_workspace(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path(ws): Path<WorkspaceId>,
) -> ApiResult<Json<WorkspaceEnv>> {
    let id = ws.to_string();
    st.authorize(&user, &id, Action::View).await?;
    Ok(Json(workspace_view(&st, &id).await?))
}

pub async fn put_workspace(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path(ws): Path<WorkspaceId>,
    Body(req): Body<PutWorkspaceEnv>,
) -> ApiResult<(HeaderMap, Json<WorkspaceEnv>)> {
    let id = ws.to_string();
    st.authorize_write(&user, &id, Action::ManageEnv).await?;
    let mut rows = Vec::with_capacity(req.items.len());
    for item in &req.items {
        match (item.unset, &item.value) {
            (true, Some(_)) => {
                return Err(ApiErr::bad_request(format!(
                    "`{}` is unset and has a value",
                    item.name
                )));
            }
            (false, None) => {
                return Err(ApiErr::bad_request(format!(
                    "`{}` has no value and is not unset",
                    item.name
                )));
            }
            _ => {}
        }
        rows.push(EnvRow {
            name: item.name.clone(),
            value: item.value.clone(),
            unset: item.unset,
        });
    }
    check_rows(
        req.items
            .iter()
            .map(|v| (v.name.as_str(), v.value.as_deref())),
    )?;
    let expected = i64::try_from(req.revision).map_err(|_| stale())?;
    st.db
        .replace_env(Some(&id), &rows, expected, &user.user_id)
        .await
        .map_err(|e| match e {
            DbError::RevisionMismatch => stale(),
            other => other.into(),
        })?;
    let headers = push(&st, ConfigScope::Workspace, Some(ws)).await;
    publish_changed(&st, Some(ws));
    Ok((headers, Json(workspace_view(&st, &id).await?)))
}
