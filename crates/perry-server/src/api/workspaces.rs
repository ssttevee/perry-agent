//! Workspaces and members.

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use perry_protocol::rest::*;
use perry_protocol::{self as p, UserId, WorkspaceId};

use super::error::{ApiErr, ApiResult};
use super::extract::{Auth, Body, Path};
use super::mapping;
use super::state::AppState;
use super::validate_slug;
use crate::db::{self, Action, NewWorkspace, UpdateWorkspace, WorkspaceFilter};

pub async fn list(
    State(st): State<AppState>,
    Auth(user): Auth,
) -> ApiResult<Json<List<p::Workspace>>> {
    let is_admin = st
        .db
        .can(&user.user_id, Action::EditGlobalConfig, None)
        .await?;
    let rows = st
        .db
        .list_workspaces(WorkspaceFilter {
            member_user_id: (!is_admin).then(|| user.user_id.clone()),
            include_archived: false,
        })
        .await?;
    let mut items = Vec::with_capacity(rows.len());
    for row in &rows {
        let role = st.db.member_role(&user.user_id, &row.id).await?;
        let mut view = mapping::workspace(row, role)?;
        view.runner_image_outdated = st.runner.runner_image_outdated(view.id);
        view.data_place = st.runner.data_place(view.id);
        items.push(view);
    }
    Ok(Json(List { items }))
}

pub async fn create(
    State(st): State<AppState>,
    Auth(user): Auth,
    Body(req): Body<CreateWorkspaceRequest>,
) -> ApiResult<(StatusCode, Json<p::Workspace>)> {
    validate_slug(&req.slug)?;
    if req.name.trim().is_empty() {
        return Err(ApiErr::bad_request("name must not be empty"));
    }
    let owner_id = match req.owner_id {
        Some(owner) if owner.to_string() != user.user_id => {
            if !st
                .db
                .can(&user.user_id, Action::CreateWorkspaceForOthers, None)
                .await?
            {
                return Err(ApiErr::forbidden(
                    "only an instance admin can create a workspace for another user",
                ));
            }
            let owner = owner.to_string();
            if st.db.get_user(&owner).await?.is_none() {
                return Err(ApiErr::bad_request("the owner does not exist"));
            }
            owner
        }
        _ => user.user_id.clone(),
    };
    let row = st
        .db
        .create_workspace(NewWorkspace {
            slug: req.slug,
            name: req.name,
            owner_id,
            runner_image: req.runner_image,
        })
        .await?;
    if let Err(err) = st.hooks.created(&row).await {
        tracing::warn!(workspace = %row.id, %err, "workspace created hook failed");
    }
    let role = st.db.member_role(&user.user_id, &row.id).await?;
    Ok((StatusCode::CREATED, Json(mapping::workspace(&row, role)?)))
}

pub async fn get(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path(ws): Path<WorkspaceId>,
) -> ApiResult<Json<p::Workspace>> {
    let row = st.authorize(&user, &ws.to_string(), Action::View).await?;
    let role = st.db.member_role(&user.user_id, &row.id).await?;
    let mut view = mapping::workspace(&row, role)?;
    view.runner_image_outdated = st.runner.runner_image_outdated(ws);
    view.data_place = st.runner.data_place(ws);
    Ok(Json(view))
}

/// Owners (and instance admins) change settings and archive. See the role table in design section 7.
pub async fn update(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path(ws): Path<WorkspaceId>,
    Body(req): Body<UpdateWorkspaceRequest>,
) -> ApiResult<Json<p::Workspace>> {
    let ws_id = ws.to_string();
    let action = if req.archived.is_some() {
        Action::DeleteWorkspace
    } else {
        Action::ManageMembers
    };
    let mut row = st.authorize(&user, &ws_id, action).await?;
    let restoring = req.archived == Some(false);
    let changes_overrides = req.image_override.is_some()
        || req.cpus_override.is_some()
        || req.memory_override.is_some();
    if (req.name.is_some()
        || req.runner_image.is_some()
        || req.auto_continue.is_some()
        || changes_overrides)
        && row.archived_at.is_some()
        && !restoring
    {
        return Err(ApiErr::conflict("the workspace is archived"));
    }
    if req.name.as_deref().is_some_and(|n| n.trim().is_empty()) {
        return Err(ApiErr::bad_request("name must not be empty"));
    }
    // The image and the limits decide what runs on the host. Only an instance admin changes them.
    let is_admin = st
        .db
        .can(&user.user_id, Action::EditGlobalConfig, None)
        .await?;
    let overrides = if changes_overrides {
        if !is_admin {
            return Err(ApiErr::forbidden(
                "only an instance admin can change the image or the resource limits",
            ));
        }
        Some(parse_overrides(&req)?)
    } else {
        None
    };
    // A new image must be on the host before it is saved. Else the next recreate removes the
    // old container and cannot create the new one (WI-169). Only an instance admin can make
    // the host pull an image.
    let new_override = overrides
        .as_ref()
        .and_then(|(image, _, _)| image.clone().flatten())
        .filter(|i| row.image_override.as_ref() != Some(i));
    // An empty `runner_image` clears it. The saved value is the value that is checked.
    let runner_image = req
        .runner_image
        .as_deref()
        .map(str::trim)
        .map(|i| (!i.is_empty()).then(|| i.to_owned()));
    let new_runner_image = runner_image
        .clone()
        .flatten()
        .filter(|i| row.runner_image.as_ref() != Some(i));
    for image in new_override.iter().chain(new_runner_image.iter()) {
        if let Err(err) = st.hooks.check_image(image, is_admin).await {
            return Err(ApiErr::new(
                StatusCode::BAD_REQUEST,
                "image_unavailable",
                format!("cannot use the image {image}: {err}"),
            ));
        }
    }
    if req.name.is_some()
        || req.runner_image.is_some()
        || req.auto_continue.is_some()
        || overrides.is_some()
    {
        let (image_override, cpus_override, memory_override) = overrides.unwrap_or_default();
        row = st
            .db
            .update_workspace(
                &ws_id,
                UpdateWorkspace {
                    name: req.name,
                    runner_image,
                    auto_continue: req.auto_continue,
                    image_override,
                    cpus_override,
                    memory_override,
                    ..Default::default()
                },
            )
            .await?;
    }
    match req.archived {
        Some(true) => {
            let was_active = row.archived_at.is_none();
            row = st.db.archive_workspace(&ws_id).await?;
            if was_active && let Err(err) = st.hooks.archived(&row).await {
                tracing::warn!(workspace = %row.id, %err, "workspace archived hook failed");
            }
        }
        Some(false) => {
            let was_archived = row.archived_at.is_some();
            row = st.db.unarchive_workspace(&ws_id).await?;
            if was_archived && let Err(err) = st.hooks.restored(&row).await {
                tracing::warn!(workspace = %row.id, %err, "workspace restored hook failed");
            }
        }
        None => {}
    }
    st.publish_workspace_updated(&row).await;
    let role = st.db.member_role(&user.user_id, &row.id).await?;
    Ok(Json(mapping::workspace(&row, role)?))
}

type Overrides = (
    Option<Option<String>>,
    Option<Option<f64>>,
    Option<Option<String>>,
);

/// Check the image and the limits of a PATCH request. A field that is not set stays as it is.
/// An empty string clears the override.
fn parse_overrides(req: &UpdateWorkspaceRequest) -> ApiResult<Overrides> {
    let image = match req.image_override.as_deref().map(str::trim) {
        None => None,
        Some("") => Some(None),
        Some(i) if i.chars().any(char::is_whitespace) => {
            return Err(ApiErr::bad_request("image must not contain spaces"));
        }
        Some(i) => Some(Some(i.to_owned())),
    };
    let cpus = match req.cpus_override.as_deref().map(str::trim) {
        None => None,
        Some("") => Some(None),
        Some(c) => {
            let value: f64 = c
                .parse()
                .map_err(|_| ApiErr::bad_request("cpus must be a number, for example 3.5"))?;
            crate::docker::parse_cpus(value).map_err(|e| ApiErr::bad_request(e.to_string()))?;
            Some(Some(value))
        }
    };
    let memory = match req.memory_override.as_deref().map(str::trim) {
        None => None,
        Some("") => Some(None),
        Some(m) => {
            crate::docker::parse_memory(m).map_err(|e| ApiErr::bad_request(e.to_string()))?;
            Some(Some(m.to_owned()))
        }
    };
    Ok((image, cpus, memory))
}

/// `DELETE` removes the workspace and everything in it. Use `PATCH` with `archived: true` to
/// keep the data. The `deleted` hook runs first (it removes the runner container).
pub async fn delete(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path(ws): Path<WorkspaceId>,
) -> ApiResult<Json<Empty>> {
    let ws_id = ws.to_string();
    let row = st.authorize(&user, &ws_id, Action::DeleteWorkspace).await?;
    if let Err(err) = st.hooks.deleted(&row).await {
        tracing::error!(workspace = %row.id, %err, "workspace deleted hook failed");
        return Err(ApiErr::new(
            StatusCode::BAD_GATEWAY,
            "workspace_cleanup_failed",
            "the workspace container could not be removed, so the workspace stays",
        ));
    }
    if let Err(err) = st.db.delete_workspace(&ws_id).await {
        st.hooks.delete_failed(&row).await;
        return Err(err.into());
    }
    st.hub.drop_workspace(ws);
    let idle = st.terminals.prune(&st.hub);
    st.release_terminals(idle);
    Ok(Json(Empty {}))
}

/// `POST /workspaces/{ws}/recreate` (instance admin only): replace the runner container with a
/// new one from the current runner image. The volumes stay. A running runner is stopped and
/// started again, so its live sessions end. Answers with the workspace.
pub async fn recreate(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path(ws): Path<WorkspaceId>,
) -> ApiResult<Json<p::Workspace>> {
    let ws_id = ws.to_string();
    if !st
        .db
        .can(&user.user_id, Action::EditGlobalConfig, None)
        .await?
    {
        return Err(ApiErr::forbidden(
            "only an instance admin can recreate a workspace container",
        ));
    }
    let row = st
        .db
        .get_workspace(&ws_id)
        .await?
        .ok_or_else(|| ApiErr::not_found("workspace"))?;
    if row.archived_at.is_some() {
        return Err(ApiErr::conflict("the workspace is archived"));
    }
    if let Err(err) = st.hooks.recreate(&row).await {
        tracing::error!(workspace = %row.id, %err, "workspace recreate hook failed");
        return Err(ApiErr::new(
            StatusCode::BAD_GATEWAY,
            "workspace_recreate_failed",
            "the workspace container could not be replaced",
        ));
    }
    let row = st
        .db
        .get_workspace(&ws_id)
        .await?
        .ok_or_else(|| ApiErr::not_found("workspace"))?;
    st.publish_workspace_updated(&row).await;
    let role = st.db.member_role(&user.user_id, &row.id).await?;
    Ok(Json(mapping::workspace(&row, role)?))
}

// ---- members ----

async fn member_view(st: &AppState, row: &db::Member) -> ApiResult<p::Member> {
    let user = st
        .db
        .get_user(&row.user_id)
        .await?
        .ok_or_else(|| ApiErr::internal("member without a user row"))?;
    mapping::member(row, &user)
}

pub async fn list_members(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path(ws): Path<WorkspaceId>,
) -> ApiResult<Json<List<p::Member>>> {
    let ws_id = ws.to_string();
    st.authorize(&user, &ws_id, Action::View).await?;
    let rows = st.db.list_members(&ws_id).await?;
    let mut items = Vec::with_capacity(rows.len());
    for row in &rows {
        items.push(member_view(&st, row).await?);
    }
    Ok(Json(List { items }))
}

pub async fn add_member(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path(ws): Path<WorkspaceId>,
    Body(req): Body<AddMemberRequest>,
) -> ApiResult<(StatusCode, Json<p::Member>)> {
    let ws_id = ws.to_string();
    st.authorize_write(&user, &ws_id, Action::ManageMembers)
        .await?;
    let target = req.user_id.to_string();
    if st.db.get_user(&target).await?.is_none() {
        return Err(ApiErr::not_found("user"));
    }
    let row = st
        .db
        .add_member(
            &ws_id,
            &target,
            mapping::role_to_db(req.role),
            &user.user_id,
        )
        .await?;
    Ok((StatusCode::CREATED, Json(member_view(&st, &row).await?)))
}

pub async fn update_member(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path((ws, target)): Path<(WorkspaceId, UserId)>,
    Body(req): Body<UpdateMemberRequest>,
) -> ApiResult<Json<p::Member>> {
    let ws_id = ws.to_string();
    let workspace = st
        .authorize_write(&user, &ws_id, Action::ManageMembers)
        .await?;
    let row = st
        .db
        .update_member_role(&ws_id, &target.to_string(), mapping::role_to_db(req.role))
        .await
        .map_err(|e| match e {
            db::DbError::NotFound => ApiErr::not_found("member"),
            other => other.into(),
        })?;
    st.publish_workspace_updated(&workspace).await;
    // A member who lost the `Edit` right stops to count for the size of a terminal.
    st.recheck_terminal_fits(ws).await;
    Ok(Json(member_view(&st, &row).await?))
}

/// An owner removes a member. Any member can remove themselves (leave).
/// The database refuses to remove the last owner.
pub async fn remove_member(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path((ws, target)): Path<(WorkspaceId, UserId)>,
) -> ApiResult<Json<Empty>> {
    let ws_id = ws.to_string();
    let target_id = target.to_string();
    let action = if target_id == user.user_id {
        Action::View
    } else {
        Action::ManageMembers
    };
    st.authorize(&user, &ws_id, action).await?;
    st.db
        .remove_member(&ws_id, &target_id)
        .await
        .map_err(|e| match e {
            db::DbError::NotFound => ApiErr::not_found("member"),
            other => other.into(),
        })?;
    // An instance admin can still see the workspace, so keep their subscriptions.
    if !st.db.can(&target_id, Action::View, Some(&ws_id)).await? {
        st.hub.revoke(&target_id, ws);
        // The member watches no terminal any more. Let the runner stop what nobody watches.
        let idle = st.terminals.prune(&st.hub);
        st.release_terminals(idle);
    } else {
        st.recheck_terminal_fits(ws).await;
    }
    Ok(Json(Empty {}))
}
