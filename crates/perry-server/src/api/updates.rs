//! Self-update (WI-114, design v8 section 7): `POST /admin/update`, `GET /admin/updates` and
//! the runner request `start_update` of the tool `perry_update`.

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use perry_protocol::rest::{StartUpdateRequest, UpdateInfo, UpdateList};
use perry_protocol::runner::RunnerResponse;
use perry_protocol::{SessionId, WorkspaceId};

use super::error::{ApiErr, ApiResult};
use super::extract::{Auth, Body};
use super::state::AppState;
use crate::identity::AuthenticatedUser;
use crate::update::{StartError, StartInput, UpdateManager, to_info};

/// How many updates the list shows.
const LIST_LIMIT: u32 = 20;

impl From<StartError> for ApiErr {
    fn from(err: StartError) -> Self {
        match err {
            StartError::Unavailable(text) => {
                ApiErr::new(StatusCode::NOT_IMPLEMENTED, "update_unavailable", text)
            }
            StartError::Invalid(text) => ApiErr::bad_request(text),
            StartError::Busy => ApiErr::conflict("another update is running"),
            StartError::Internal(text) => ApiErr::internal(text),
        }
    }
}

fn manager(st: &AppState) -> ApiResult<&std::sync::Arc<UpdateManager>> {
    st.updates().ok_or_else(|| {
        ApiErr::new(
            StatusCode::NOT_IMPLEMENTED,
            "update_unavailable",
            "this server cannot update itself",
        )
    })
}

fn require_admin(user: &AuthenticatedUser) -> ApiResult<()> {
    if user.is_admin {
        Ok(())
    } else {
        Err(ApiErr::forbidden("only an instance admin can update Perry"))
    }
}

/// `POST /admin/update`: start an update. It answers at once with the row (`pulling`). The
/// task pulls the images, and the updater swaps the server.
pub async fn start(
    State(st): State<AppState>,
    Auth(user): Auth,
    Body(req): Body<StartUpdateRequest>,
) -> ApiResult<(StatusCode, Json<UpdateInfo>)> {
    require_admin(&user)?;
    let mgr = manager(&st)?;
    let session_id = match &req.session_id {
        Some(id) => {
            // The session must exist.
            st.db
                .get_session(id)
                .await?
                // A private session of another user does not exist for the admin.
                .filter(|row| row.visible_to(&user.user_id))
                .ok_or_else(|| ApiErr::not_found("session"))?;
            Some(id.clone())
        }
        None => None,
    };
    let row = mgr
        .start(StartInput {
            tag: req.tag,
            server_image: req.server_image,
            workspace_image: req.workspace_image,
            executor_image: req.executor_image,
            session_id,
        })
        .await?;
    Ok((
        StatusCode::ACCEPTED,
        Json(to_info(&row, mgr.log_path(&row.id))),
    ))
}

/// `GET /admin/updates`: the newest updates first.
pub async fn list(State(st): State<AppState>, Auth(user): Auth) -> ApiResult<Json<UpdateList>> {
    require_admin(&user)?;
    let mgr = manager(&st)?;
    // Without a Compose stack the server cannot update itself. Say it with the reason, so
    // that Settings shows it.
    if let Err(reason) = mgr.settings() {
        return Err(ApiErr::new(
            StatusCode::NOT_IMPLEMENTED,
            "update_unavailable",
            reason.to_owned(),
        ));
    }
    let rows = st.db.list_updates(LIST_LIMIT).await?;
    Ok(Json(UpdateList {
        items: rows
            .iter()
            .map(|r| to_info(r, mgr.log_path(&r.id)))
            .collect(),
    }))
}

/// The runner request `start_update`. The session must belong to the workspace of the runner
/// that asks, and its creator must be an instance admin now.
pub(crate) async fn runner_start(
    st: &AppState,
    workspace: WorkspaceId,
    session_id: SessionId,
    tag: String,
) -> RunnerResponse {
    let error = |code: &str, message: String| RunnerResponse::Error {
        code: code.to_owned(),
        message,
    };
    let row = match st.db.get_session(&session_id.to_string()).await {
        Ok(Some(row)) if row.workspace_id == workspace.to_string() => row,
        Ok(_) => return error("not_found", "no such session".to_owned()),
        Err(err) => return error("internal", err.to_string()),
    };
    match st.db.get_user(&row.created_by).await {
        Ok(Some(user)) if user.is_admin => {}
        Ok(_) => {
            return error(
                "forbidden",
                "only the sessions of an instance admin can update Perry".to_owned(),
            );
        }
        Err(err) => return error("internal", err.to_string()),
    }
    let Some(mgr) = st.updates() else {
        return error("unavailable", "this server cannot update itself".to_owned());
    };
    match mgr
        .start(StartInput {
            tag: Some(tag),
            session_id: Some(row.id.clone()),
            ..Default::default()
        })
        .await
    {
        Ok(update) => RunnerResponse::UpdateStarted {
            update_id: update.id,
        },
        Err(StartError::Busy) => error("conflict", "another update is running".to_owned()),
        Err(StartError::Invalid(text)) => error("invalid_request", text),
        Err(StartError::Unavailable(text)) => error("unavailable", text),
        Err(StartError::Internal(text)) => error("internal", text),
    }
}
