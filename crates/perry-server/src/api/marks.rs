//! Session marks: the settle and seen state of a user (design v2 section 4.4).
//!
//! The marks belong to the calling user. The `View` right is enough to read and to change
//! them. A change goes only to the WebSocket connections of the same user.

use axum::Json;
use axum::extract::State;
use perry_protocol::client_ws::ServerMsg;
use perry_protocol::rest::*;
use perry_protocol::{self as p, SessionId, Topic, WorkspaceId};

use super::error::ApiResult;
use super::extract::{Auth, Body, Path};
use super::mapping;
use super::state::AppState;
use crate::db::Action;

/// `GET /workspaces/{ws}/session-marks`: the marks of the caller in a workspace.
pub async fn list(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path(ws): Path<WorkspaceId>,
) -> ApiResult<Json<List<p::SessionMarks>>> {
    let ws_id = ws.to_string();
    st.authorize(&user, &ws_id, Action::View).await?;
    let rows = st.db.list_session_marks(&user.user_id, &ws_id).await?;
    let items = rows
        .iter()
        .map(mapping::session_marks)
        .collect::<ApiResult<Vec<_>>>()?;
    Ok(Json(List { items }))
}

/// `PUT /sessions/{s}/marks`: settle, unsettle, mark as seen or as not seen.
pub async fn put(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path(sid): Path<SessionId>,
    Body(req): Body<PutSessionMarks>,
) -> ApiResult<Json<p::SessionMarks>> {
    let (row, _) = st
        .session_access(&user, &sid.to_string(), Action::View, false)
        .await?;
    let marks = st
        .db
        .put_session_marks(&user.user_id, &row.id, req.settled, req.seen)
        .await?;
    let marks = mapping::session_marks(&marks)?;
    let workspace = mapping::id::<WorkspaceId>(&row.workspace_id)?;
    st.hub.publish_to_user(
        &user.user_id,
        workspace,
        &[Topic::Workspace(workspace), Topic::Session(sid)],
        &ServerMsg::SessionMarks {
            marks: marks.clone(),
        },
    );
    Ok(Json(marks))
}
