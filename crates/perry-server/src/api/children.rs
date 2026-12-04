//! Side chats and the children list (design-v3 sections 5 and 6).
//!
//! - `POST /sessions/{s}/side-chats` makes a side chat: a child session that starts as a fork
//!   of the pi session of its parent.
//! - `GET /sessions/{s}/children` lists the children (delegates and side chats) of a session.
//!
//! Rules:
//!
//! - The create call holds the same parent lock as `create_delegate` and the archive of the
//!   parent (see `sessions::archive`). It reads the parent again under the lock, so a create
//!   that races with the archive of the parent either runs first (the archive then archives
//!   the new child) or fails.
//! - The server never holds a database transaction across a runner call.
//! - A failure before the child has a started pi process removes the row (and the process), so
//!   the client has no session to use and can try again. A failure of the first prompt keeps the
//!   session and returns `prompt_error`, as the create call of a session does.
//! - The pi session id of a side chat is its Perry session id. The runner finds the forked file
//!   by that id, so a start that is repeated never forks twice.

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use perry_protocol::rest::{CreateSessionResponse, CreateSideChatRequest, List, ListChildrenQuery};
use perry_protocol::{self as p, SessionId, WorkspaceId};

use super::error::{ApiErr, ApiResult};
use super::extract::{Auth, Body, Path, Query};
use super::mapping;
use super::runner::StartSession;
use super::sessions::{request_lock, send_prompt};
use super::state::AppState;
use crate::db::{self, Action, NewSideChatSession, SessionFilter, SessionStatus, UpdateSession};

/// The longest `client_request_id`.
const MAX_REQUEST_ID: usize = 128;

pub async fn list(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path(sid): Path<SessionId>,
    Query(q): Query<ListChildrenQuery>,
) -> ApiResult<Json<List<p::Session>>> {
    let (row, _) = st
        .session_access(&user, &sid.to_string(), Action::View, false)
        .await?;
    let mut rows = st
        .db
        .list_sessions(SessionFilter {
            delegates: db::DelegateFilter::Of(row.id.clone()),
            workspace_id: Some(row.workspace_id.clone()),
            archived: q.archived,
            viewer: Some(user.user_id.clone()),
            ..Default::default()
        })
        .await?;
    // Newest first: the order of creation (the ids are UUID v7, so they sort by time too).
    rows.sort_by(|a, b| (&b.created_at, &b.id).cmp(&(&a.created_at, &a.id)));
    let mut items = Vec::with_capacity(rows.len());
    for row in &rows {
        items.push(st.session_view(row).await?);
    }
    Ok(Json(List { items }))
}

pub async fn create_side_chat(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path(sid): Path<SessionId>,
    Body(req): Body<CreateSideChatRequest>,
) -> ApiResult<(StatusCode, Json<CreateSessionResponse>)> {
    let (parent, _) = st
        .session_access(&user, &sid.to_string(), Action::UseSessions, true)
        .await?;
    if req.prompt.as_deref().is_some_and(|t| t.trim().is_empty()) {
        return Err(ApiErr::bad_request("prompt must not be empty"));
    }
    if let Some(id) = &req.client_request_id
        && (id.is_empty() || id.len() > MAX_REQUEST_ID)
    {
        return Err(ApiErr::bad_request("client_request_id is not valid"));
    }
    // A repeated call with the same id waits until the first call has finished.
    let _request_guard = match &req.client_request_id {
        Some(id) => Some(
            request_lock(&format!("{}\n{id}", user.user_id))
                .lock_owned()
                .await,
        ),
        None => None,
    };
    if let Some(id) = &req.client_request_id
        && let Some(row) = st
            .db
            .get_session_by_client_request(&user.user_id, id)
            .await?
    {
        return replay(&st, &row, &parent.id).await;
    }

    let lock = st.parent_lock(&parent.id);
    let _guard = lock.lock().await;
    // The archive of the parent can have run while we waited for the lock.
    let parent = st
        .db
        .get_session(&parent.id)
        .await?
        .ok_or_else(|| ApiErr::not_found("session"))?;
    if parent.archived_at.is_some() {
        return Err(ApiErr::conflict("the session is archived"));
    }
    if parent.parent_session_id.is_some() {
        return Err(ApiErr::conflict(
            "a delegate or side chat cannot have a side chat",
        ));
    }
    let (row, created) = st
        .db
        .create_side_chat_session(NewSideChatSession {
            parent_session_id: parent.id.clone(),
            created_by: user.user_id.clone(),
            client_request_id: req.client_request_id.clone(),
        })
        .await?;
    if !created {
        return replay(&st, &row, &parent.id).await;
    }
    // The parent lock is held. Take the lock of the new side chat too (the lock order of
    // `side_chats.rs`), so that nothing that runs on the new row can start before this call
    // has finished its start and its first prompt.
    let side_chat_lock = st.parent_lock(&row.id);
    let _side_chat_guard = side_chat_lock.lock().await;
    let row = match start(&st, &parent, &row).await {
        Ok(row) => row,
        Err(err) => {
            rollback(&st, &row).await;
            return Err(err);
        }
    };
    st.publish_session_updated(&row).await;
    st.publish_parent_updated(&row).await;

    // The session exists now. A failed prompt is a `prompt_error`: the client opens the
    // session and the user can send the prompt again.
    let mut prompt_error = None;
    if let Some(text) = &req.prompt
        && let Err(err) = send_prompt(
            &st,
            &user.user_id,
            &row,
            text,
            p::PromptBehavior::Prompt,
            &[],
        )
        .await
    {
        tracing::warn!(session = %row.id, code = err.code, "first prompt of a side chat failed");
        if let Err(e) = st.db.set_create_error(&row.id, Some(&err.message)).await {
            tracing::error!(%e, session = %row.id, "cannot keep the create error");
        }
        prompt_error = Some(err.message);
        st.set_status(&row, SessionStatus::Error).await;
    }
    let row = st
        .db
        .get_session(&row.id)
        .await?
        .ok_or_else(|| ApiErr::not_found("session"))?;
    st.publish_session_updated(&row).await;
    Ok((
        StatusCode::CREATED,
        Json(CreateSessionResponse {
            session: st.session_view(&row).await?,
            prompt_error,
        }),
    ))
}

/// Start the pi process of a new side chat as a fork of the session file of the parent. The
/// parent has no file when it never started: the side chat then starts empty.
async fn start(st: &AppState, parent: &db::Session, row: &db::Session) -> ApiResult<db::Session> {
    let ws: WorkspaceId = mapping::id(&row.workspace_id)?;
    crate::ssh_keys::prepare_session(st, ws, mapping::id(&row.id)?).await;
    let started = st
        .runner
        .start_session(
            ws,
            StartSession {
                session_id: mapping::id(&row.id)?,
                cwd: row.cwd.clone(),
                pi_session_file: None,
                model: row.model.clone(),
                env: super::git_author::session_env(st, row).await,
                delegate: true,
                fork_from: parent.pi_session_file.clone(),
                side_chat_of: super::side_chats::side_chat_of(st, row).await?,
            },
        )
        .await?;
    // A failure here leaves a running pi process and a row without a session file. The caller
    // rolls back both.
    Ok(st
        .db
        .update_session(
            &row.id,
            UpdateSession {
                pi_session_id: Some(started.pi_session_id),
                pi_session_file: Some(started.pi_session_file),
                fork_entry_id: started.fork_entry_id.map(Some),
                ..Default::default()
            },
        )
        .await?)
}

/// Remove what a failed creation made, so that the client can try again.
async fn rollback(st: &AppState, row: &db::Session) {
    if let (Ok(ws), Ok(sid)) = (
        mapping::id::<WorkspaceId>(&row.workspace_id),
        mapping::id::<SessionId>(&row.id),
    ) && let Err(err) = st.runner.remove_session(ws, sid).await
    {
        tracing::debug!(%err, session = %row.id, "cannot remove a failed side chat in the runner");
    }
    if let Err(err) = st.db.delete_session(&row.id).await {
        tracing::error!(%err, session = %row.id, "cannot roll back a side chat");
        // The row stays. Show it as an error, so that it does not look alive.
        st.set_status(row, SessionStatus::Error).await;
    }
    st.publish_parent_updated(row).await;
}

/// The answer to a repeated call: the session of the first call. The prompt is not sent again.
async fn replay(
    st: &AppState,
    row: &db::Session,
    parent_id: &str,
) -> ApiResult<(StatusCode, Json<CreateSessionResponse>)> {
    if row.parent_session_id.as_deref() != Some(parent_id)
        || row.trigger != db::SessionTrigger::SideChat
    {
        return Err(ApiErr::conflict(
            "client_request_id belongs to another session",
        ));
    }
    // Read the row again: the first call can have changed it.
    let row = st
        .db
        .get_session(&row.id)
        .await?
        .unwrap_or_else(|| row.clone());
    Ok((
        StatusCode::OK,
        Json(CreateSessionResponse {
            session: st.session_view(&row).await?,
            prompt_error: st.db.get_create_error(&row.id).await?,
        }),
    ))
}
