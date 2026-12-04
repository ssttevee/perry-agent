//! Workspace links (WI-143, design-v9).
//!
//! # Routes
//!
//! `GET`, `POST` and `DELETE` on `/workspaces/{ws}/links`. A change sends `workspace_links_changed`
//! to the members of both workspaces, so that open settings pages update.
//!
//! # Runner requests
//!
//! `RunnerRequest::LinkedSessions` lists the sessions of the linked workspaces. The list has no
//! transcript content. `RunnerRequest::MessageSession` sends a message from a session to a
//! session of a linked workspace. The checks run in this order (design-v9 section 5):
//!
//! 1. The sender and the target exist. The target and both workspaces are not archived.
//! 2. A link joins the two workspaces. The same workspace is refused.
//! 3. The user (the sender of the last prompt of the sender session, else its owner) has the
//!    `UseSessions` right in the target workspace.
//! 4. The rate limit: 20 messages from one session and 60 for one link in 10 minutes.
//!
//! The message goes to pi as a prompt command with the key `perry_workspace_message`. The text
//! of the command runs the extension command `perry-workspace-message`, which makes the custom
//! message `perry-workspace-message`. So pi has one message, and the delivery works the same for
//! an idle target and for a running one.

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use perry_protocol::rest::List;
use perry_protocol::runner::{
    LinkedSession, LinkedWorkspaceSessions, MessageMode, RunnerResponse, WORKSPACE_MESSAGE_COMMAND,
    WorkspaceMessageContext, WorkspaceMessageDelivery,
};
use perry_protocol::workspace_links::{
    CreateWorkspaceLinkRequest, LinkedWorkspace, WorkspaceLink, WorkspaceMessageDetails,
};
use perry_protocol::{self as p, SessionId, WorkspaceId};

use super::error::{ApiErr, ApiResult};
use super::extract::{Auth, Body, Path};
use super::mapping;
use super::sessions::{PromptExtras, send_prompt_with};
use super::state::AppState;
use crate::db::{
    self, Action, MessageReservation, SessionStatus, SessionTrigger, WorkspaceLinkRow,
};

/// The default and the largest number of sessions for each linked workspace.
const DEFAULT_LIMIT: u32 = 30;
const MAX_LIMIT: u32 = 100;
/// The most bytes of the text of one message.
pub const MAX_MESSAGE_BYTES: usize = 100 * 1024;
/// The most characters of a title or a name in the header of a message.
const NAME_MAX: usize = 120;

// ---- routes ----

fn link_view(row: &WorkspaceLinkRow, other: &db::Workspace) -> ApiResult<WorkspaceLink> {
    Ok(WorkspaceLink {
        id: row.id.clone(),
        workspace: LinkedWorkspace {
            id: mapping::id(&other.id)?,
            name: other.name.clone(),
            slug: other.slug.clone(),
        },
        created_by: mapping::id(&row.created_by)?,
        created_at: row.created_at.clone(),
    })
}

async fn view_from(st: &AppState, row: &WorkspaceLinkRow, ws: &str) -> ApiResult<WorkspaceLink> {
    let other_id = row
        .other(ws)
        .ok_or_else(|| ApiErr::not_found("link"))?
        .to_owned();
    let other = st
        .db
        .get_workspace(&other_id)
        .await?
        .ok_or_else(|| ApiErr::not_found("workspace"))?;
    link_view(row, &other)
}

/// `GET /workspaces/{ws}/links`
pub async fn list(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path(ws): Path<WorkspaceId>,
) -> ApiResult<Json<List<WorkspaceLink>>> {
    let ws_id = ws.to_string();
    st.authorize(&user, &ws_id, Action::View).await?;
    let rows = st.db.list_workspace_links(&ws_id).await?;
    let mut items = Vec::with_capacity(rows.len());
    for row in &rows {
        items.push(view_from(&st, row, &ws_id).await?);
    }
    Ok(Json(List { items }))
}

/// `POST /workspaces/{ws}/links`: the owner of both workspaces, or an admin.
pub async fn create(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path(ws): Path<WorkspaceId>,
    Body(req): Body<CreateWorkspaceLinkRequest>,
) -> ApiResult<(StatusCode, Json<WorkspaceLink>)> {
    let ws_id = ws.to_string();
    let other_id = req.workspace_id.to_string();
    // A workspace that the caller cannot see is 404, also for the other side.
    st.authorize(&user, &ws_id, Action::View).await?;
    st.authorize(&user, &other_id, Action::View).await?;
    if ws_id == other_id {
        return Err(ApiErr::new(
            StatusCode::BAD_REQUEST,
            "self_link",
            "a workspace cannot link to itself",
        ));
    }
    st.authorize_write(&user, &ws_id, Action::ManageMembers)
        .await?;
    st.authorize_write(&user, &other_id, Action::ManageMembers)
        .await?;
    let row = match st
        .db
        .create_workspace_link(&ws_id, &other_id, &user.user_id)
        .await
    {
        Ok(row) => row,
        Err(db::DbError::Conflict(_)) => {
            return Err(ApiErr::new(
                StatusCode::CONFLICT,
                "already_linked",
                "these workspaces are linked already",
            ));
        }
        Err(err) => return Err(err.into()),
    };
    publish_both(&st, &row).await;
    let view = view_from(&st, &row, &ws_id).await?;
    Ok((StatusCode::CREATED, Json(view)))
}

/// `DELETE /workspaces/{ws}/links/{id}`: the owner of either workspace, or an admin.
pub async fn delete(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path((ws, id)): Path<(WorkspaceId, String)>,
) -> ApiResult<StatusCode> {
    let ws_id = ws.to_string();
    st.authorize(&user, &ws_id, Action::View).await?;
    let row = st
        .db
        .get_workspace_link(&id)
        .await?
        .filter(|row| row.other(&ws_id).is_some())
        .ok_or_else(|| ApiErr::not_found("link"))?;
    let other_id = row.other(&ws_id).unwrap_or_default().to_owned();
    let owner_here = st
        .db
        .can(&user.user_id, Action::ManageMembers, Some(&ws_id))
        .await?;
    let owner_there = !owner_here
        && st
            .db
            .can(&user.user_id, Action::ManageMembers, Some(&other_id))
            .await?;
    if !owner_here && !owner_there {
        return Err(ApiErr::forbidden(
            "you must be an owner of one of the linked workspaces",
        ));
    }
    st.db.delete_workspace_link(&row.id).await?;
    publish_both(&st, &row).await;
    Ok(StatusCode::NO_CONTENT)
}

/// Tell the members of both workspaces that their links changed, so that open settings pages
/// reload (`ServerMsg::WorkspaceLinksChanged`).
async fn publish_both(st: &AppState, row: &WorkspaceLinkRow) {
    use perry_protocol::client_ws::ServerMsg;
    for id in [&row.workspace_a, &row.workspace_b] {
        let Ok(workspace_id) = mapping::id::<WorkspaceId>(id) else {
            continue;
        };
        st.hub.publish(
            workspace_id,
            &[perry_protocol::Topic::Workspace(workspace_id)],
            &ServerMsg::WorkspaceLinksChanged { workspace_id },
        );
    }
}

// ---- runner requests ----

/// The session of the sender. It must belong to the workspace of the runner that asks, so a
/// runner cannot act for a session of another workspace.
pub(crate) async fn sender_of(
    st: &AppState,
    runner_workspace: WorkspaceId,
    session_id: SessionId,
) -> ApiResult<db::Session> {
    st.db
        .get_session(&session_id.to_string())
        .await?
        .filter(|row| row.workspace_id == runner_workspace.to_string())
        .ok_or_else(|| ApiErr::not_found("session"))
}

/// The owner whose private sessions an asking session can see: the owner of a private asking
/// session. A shared session sees no private session (design v10 section 2.2).
pub(crate) fn private_owner(sender: &db::Session) -> Option<&str> {
    sender.private.then_some(sender.created_by.as_str())
}

/// The kind of a session in the list (design-v9 section 4).
pub(crate) fn kind_of(row: &db::Session) -> &'static str {
    match row.trigger {
        SessionTrigger::SideChat => "side_chat",
        SessionTrigger::Delegate => "delegate",
        _ if row.forked_from.is_some() => "fork",
        _ if row.project_id.is_none() => "chat",
        _ => "session",
    }
}

pub(crate) fn matches_filter(workspace: &db::Workspace, filter: &str) -> bool {
    let filter = filter.trim();
    workspace.id == filter
        || workspace.slug.eq_ignore_ascii_case(filter)
        || workspace.name.eq_ignore_ascii_case(filter)
}

/// `RunnerRequest::LinkedSessions`.
pub(crate) async fn linked_sessions(
    st: &AppState,
    runner_workspace: WorkspaceId,
    session_id: SessionId,
    filter: Option<String>,
    limit: Option<u32>,
) -> ApiResult<Vec<LinkedWorkspaceSessions>> {
    let sender = sender_of(st, runner_workspace, session_id).await?;
    let own = st
        .db
        .get_workspace(&sender.workspace_id)
        .await?
        .ok_or_else(|| ApiErr::not_found("workspace"))?;
    if own.archived_at.is_some() {
        return Ok(Vec::new());
    }
    let limit = i64::from(limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT));
    let filter = filter.filter(|f| !f.trim().is_empty());
    let mut out = Vec::new();
    let mut linked = 0usize;
    for link in st.db.list_workspace_links(&own.id).await? {
        let Some(other_id) = link.other(&own.id) else {
            continue;
        };
        let Some(other) = st.db.get_workspace(other_id).await? else {
            continue;
        };
        if other.archived_at.is_some() {
            continue;
        }
        linked += 1;
        if filter
            .as_deref()
            .is_some_and(|f| !matches_filter(&other, f))
        {
            continue;
        }
        let rows = st
            .db
            .list_linked_sessions(&other.id, limit, private_owner(&sender))
            .await?;
        out.push(LinkedWorkspaceSessions {
            id: mapping::id(&other.id)?,
            name: other.name.clone(),
            slug: other.slug.clone(),
            sessions: rows
                .iter()
                .map(|r| {
                    Ok(LinkedSession {
                        id: mapping::id(&r.session.id)?,
                        title: r.session.title.clone(),
                        kind: kind_of(&r.session).to_owned(),
                        status: r.session.status.as_str().to_owned(),
                        last_activity_at: r.session.last_activity_at.clone(),
                        project: r.project_name.clone(),
                    })
                })
                .collect::<ApiResult<_>>()?,
        });
    }
    if out.is_empty()
        && let Some(f) = filter
        && linked > 0
    {
        return Err(ApiErr::not_found(&format!("linked workspace \"{f}\"")));
    }
    Ok(out)
}

/// Collapse white space and cut a name for the header of a message.
fn clean(text: &str) -> String {
    let one_line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    one_line.chars().take(NAME_MAX).collect()
}

/// The text that pi gets (design-v9 section 5).
pub(crate) fn message_content(
    sender_title: Option<&str>,
    sender_id: &str,
    workspace_name: &str,
    user_name: &str,
    text: &str,
) -> String {
    let title = sender_title.map(clean).filter(|t| !t.is_empty());
    format!(
        "Message from session \"{}\" ({sender_id}) in workspace \"{}\", sent for {}:\n\n{text}\n\nTo answer, call message_session with session=\"{sender_id}\".",
        title.as_deref().unwrap_or("Untitled"),
        clean(workspace_name),
        clean(user_name),
    )
}

/// The user that a session acts for: the user who sent its last prompt, else its owner (a
/// schedule run has no prompt of a person). Design-v9 section 5, step 3.
pub(crate) async fn acting_user(st: &AppState, session: &db::Session) -> ApiResult<db::User> {
    let user_id = match st.db.last_prompt_user(&session.id).await? {
        Some(id) => id,
        None => session.created_by.clone(),
    };
    st.db
        .get_user(&user_id)
        .await?
        .ok_or_else(|| ApiErr::forbidden("the user of the sender session does not exist"))
}

pub(crate) fn user_label(user: &db::User) -> String {
    user.display_name
        .clone()
        .filter(|n| !n.trim().is_empty())
        .or_else(|| user.email.clone())
        .unwrap_or_else(|| user.id.clone())
}

fn start_limit_error() -> ApiErr {
    rate_limited("this session started too many new sessions in 1 hour (the limit is 5)")
}

fn rate_limited(message: &str) -> ApiErr {
    ApiErr::new(StatusCode::TOO_MANY_REQUESTS, "rate_limited", message)
}

/// The parameters of `RunnerRequest::MessageSession` that start a new session (WI-155).
pub(crate) struct StartParams {
    pub project: Option<String>,
    pub workspace: Option<String>,
    pub title: Option<String>,
}

/// `RunnerRequest::MessageSession`. Returns the status of the target before the message, and the
/// new session for a start (WI-155).
pub(crate) async fn message_or_start(
    st: &AppState,
    runner_workspace: WorkspaceId,
    session_id: SessionId,
    target_session_id: Option<SessionId>,
    text: String,
    mode: MessageMode,
    start: StartParams,
) -> ApiResult<(String, Option<SessionId>)> {
    match target_session_id {
        Some(target) => {
            if start.project.is_some() || start.workspace.is_some() || start.title.is_some() {
                return Err(ApiErr::bad_request(
                    "give a session, or a project to start a new session, not both",
                ));
            }
            let status =
                message_session(st, runner_workspace, session_id, target, text, mode).await?;
            Ok((status, None))
        }
        None => {
            let (status, id) = start_session(st, runner_workspace, session_id, text, start).await?;
            Ok((status, Some(id)))
        }
    }
}

/// `RunnerRequest::MessageSession`. Returns the status of the target before the message.
pub(crate) async fn message_session(
    st: &AppState,
    runner_workspace: WorkspaceId,
    session_id: SessionId,
    target_session_id: SessionId,
    text: String,
    mode: MessageMode,
) -> ApiResult<String> {
    if text.trim().is_empty() {
        return Err(ApiErr::bad_request("text must not be empty"));
    }
    if text.len() > MAX_MESSAGE_BYTES {
        return Err(ApiErr::bad_request("text is too long"));
    }
    // 1. The sessions and the workspaces.
    let sender = sender_of(st, runner_workspace, session_id).await?;
    let target = st
        .db
        .get_session(&target_session_id.to_string())
        .await?
        .ok_or_else(|| ApiErr::not_found("target session"))?;
    // A private session gets a message only from a private session of the same owner. Every
    // other sender gets the answer for a session that does not exist (design v10 section 2.2).
    if !target.open_to_session(&sender) {
        return Err(ApiErr::not_found("target session"));
    }
    if target.archived_at.is_some() {
        return Err(ApiErr::conflict("the target session is archived"));
    }
    let from_ws = st
        .db
        .get_workspace(&sender.workspace_id)
        .await?
        .ok_or_else(|| ApiErr::not_found("workspace"))?;
    let to_ws = st
        .db
        .get_workspace(&target.workspace_id)
        .await?
        .ok_or_else(|| ApiErr::not_found("target workspace"))?;
    if from_ws.archived_at.is_some() || to_ws.archived_at.is_some() {
        return Err(ApiErr::conflict("a workspace is archived"));
    }
    // 2. The link.
    if from_ws.id == to_ws.id {
        return Err(ApiErr::bad_request(
            "the target is in the same workspace; use read_thread and delegate for that",
        ));
    }
    let link = st
        .db
        .find_workspace_link(&from_ws.id, &to_ws.id)
        .await?
        .ok_or_else(|| ApiErr::forbidden("the workspaces are not linked"))?;
    // 3. The user.
    let user = acting_user(st, &sender).await?;
    if !st
        .db
        .can(&user.id, Action::UseSessions, Some(&to_ws.id))
        .await?
    {
        return Err(ApiErr::forbidden(format!(
            "user {} cannot use sessions in workspace {}",
            user_label(&user),
            to_ws.name
        )));
    }
    // 4. The rate limit. The record is the count, so it comes before the send.
    let reservation = match st
        .db
        .reserve_workspace_message(&link.id, &sender.id, &target.id, &user.id)
        .await
    {
        Ok(r) => r,
        // The link went away between the check and the record.
        Err(db::DbError::Conflict(_)) => {
            return Err(ApiErr::forbidden("the workspaces are not linked"));
        }
        Err(err) => return Err(err.into()),
    };
    let reserved = match reservation {
        MessageReservation::Reserved(id) => id,
        MessageReservation::SessionLimit => {
            return Err(rate_limited(
                "this session sent too many messages in 10 minutes (the limit is 20)",
            ));
        }
        MessageReservation::LinkLimit => {
            return Err(rate_limited(
                "the link carried too many messages in 10 minutes (the limit is 60)",
            ));
        }
        MessageReservation::StartLimit => {
            return Err(start_limit_error());
        }
    };
    let content = message_content(
        sender.title.as_deref(),
        &sender.id,
        &from_ws.name,
        &user_label(&user),
        &text,
    );
    let details = WorkspaceMessageDetails {
        from_workspace_id: mapping::id(&from_ws.id)?,
        from_workspace_name: from_ws.name.clone(),
        from_session_id: mapping::id(&sender.id)?,
        from_title: sender
            .title
            .clone()
            .filter(|t| !t.trim().is_empty())
            .unwrap_or_else(|| "Untitled".to_owned()),
        sent_by: Some(serde_json::json!({"id": user.id, "name": user_label(&user)})),
    };
    match deliver(
        st,
        &target,
        &from_ws.id,
        Some(&link),
        &user.id,
        (content, details),
        mode,
    )
    .await
    {
        Ok(status) => Ok(status),
        Err(err) => {
            // Pi did not get the message, so it does not count.
            if let Err(db_err) = st.db.release_workspace_message(&reserved).await {
                tracing::warn!(%db_err, "cannot release the record of a workspace message");
            }
            Err(err)
        }
    }
}

/// Send the message to the target the way the prompt route does: the same locks, a start for a
/// stopped target, and the prompt record of the user.
async fn deliver(
    st: &AppState,
    target: &db::Session,
    sender_workspace_id: &str,
    link: Option<&WorkspaceLinkRow>,
    user_id: &str,
    (content, details): (String, WorkspaceMessageDetails),
    mode: MessageMode,
) -> ApiResult<String> {
    let (_side_chat_locks, first) = super::side_chats::lock_side_chat(st, target).await?;
    let _own_lock = if first.is_child() {
        None
    } else {
        Some(st.parent_lock(&first.id).lock_owned().await)
    };
    // The target and the link can have changed while the call waited.
    let row = st
        .db
        .get_session(&first.id)
        .await?
        .ok_or_else(|| ApiErr::not_found("target session"))?;
    if row.archived_at.is_some() {
        return Err(ApiErr::conflict("the target session is archived"));
    }
    // Only the owner prompts a private session.
    if !row.visible_to(user_id) {
        return Err(ApiErr::not_found("target session"));
    }
    let workspace = st
        .db
        .get_workspace(&row.workspace_id)
        .await?
        .ok_or_else(|| ApiErr::not_found("target workspace"))?;
    let sender_workspace = st
        .db
        .get_workspace(sender_workspace_id)
        .await?
        .ok_or_else(|| ApiErr::not_found("workspace"))?;
    if workspace.archived_at.is_some() || sender_workspace.archived_at.is_some() {
        return Err(ApiErr::conflict("a workspace is archived"));
    }
    if let Some(link) = link
        && st.db.get_workspace_link(&link.id).await?.is_none()
    {
        return Err(ApiErr::forbidden("the workspaces are not linked"));
    }
    let running = matches!(
        row.status,
        SessionStatus::Running | SessionStatus::WaitingUi
    );
    let before = row.status.as_str().to_owned();
    let (behavior, deliver_as) = match (running, mode) {
        (false, _) => (p::PromptBehavior::Prompt, None),
        (true, MessageMode::Steer) => (
            p::PromptBehavior::Steer,
            Some(WorkspaceMessageDelivery::Steer),
        ),
        (true, _) => (
            p::PromptBehavior::FollowUp,
            Some(WorkspaceMessageDelivery::FollowUp),
        ),
    };
    let context = WorkspaceMessageContext {
        delivery_id: db::new_id(),
        content: content.clone(),
        details,
        deliver_as,
    };
    send_prompt_with(
        st,
        user_id,
        &row,
        &content,
        behavior,
        &[],
        PromptExtras {
            workspace_message: Some(&context),
            ..Default::default()
        },
    )
    .await?;
    if let Some(current) = st.db.get_session(&row.id).await? {
        st.publish_session_updated(&current).await;
    }
    Ok(before)
}

/// Map the result of a runner request to a response.
pub(crate) fn error_response(err: ApiErr) -> RunnerResponse {
    RunnerResponse::Error {
        code: err.code.to_owned(),
        message: err.message,
    }
}

/// The command text of the prompt of a workspace message.
pub(crate) fn command_text(delivery_id: &str) -> String {
    format!("/{WORKSPACE_MESSAGE_COMMAND} {delivery_id}")
}

// ---- new sessions (WI-155, design-v9 section 12.2) ----

fn project_not_found(project: &str) -> ApiErr {
    ApiErr::not_found(&format!(
        "project \"{}\" in this workspace or in a linked workspace",
        clean(project)
    ))
}

/// Find the project of a start. `project` is an id, or a name or slug. `workspace` limits the
/// search to one workspace (its id, slug or name). Only the own workspace and the linked
/// workspaces can be the target. A name that matches more than one project gives a conflict.
async fn resolve_project(
    st: &AppState,
    own: &db::Workspace,
    project: &str,
    workspace: Option<&str>,
) -> ApiResult<(db::Project, db::Workspace, Option<WorkspaceLinkRow>)> {
    let project = project.trim();
    let workspace = workspace.map(str::trim).filter(|w| !w.is_empty());
    // The workspaces that the sender can reach, each with its link (`None` for the own one).
    let mut reachable: Vec<(db::Workspace, Option<WorkspaceLinkRow>)> = vec![(own.clone(), None)];
    for link in st.db.list_workspace_links(&own.id).await? {
        let Some(other_id) = link.other(&own.id) else {
            continue;
        };
        if let Some(other) = st.db.get_workspace(other_id).await? {
            reachable.push((other, Some(link)));
        }
    }
    if let Some(filter) = workspace {
        reachable.retain(|(ws, _)| matches_filter(ws, filter));
        if reachable.is_empty() {
            return Err(ApiErr::not_found(&format!(
                "linked workspace \"{}\"",
                clean(filter)
            )));
        }
    }
    // An id first. A project outside the reachable workspaces gives the same answer as an
    // unknown id, so a caller cannot test ids of other workspaces.
    if let Some(found) = st.db.get_project(project).await? {
        if let Some((ws, link)) = reachable
            .into_iter()
            .find(|(ws, _)| ws.id == found.workspace_id)
        {
            return Ok((found, ws, link));
        }
        return Err(project_not_found(project));
    }
    let mut matches = Vec::new();
    for (ws, link) in reachable {
        for found in st.db.list_projects(&ws.id, false).await? {
            if found.name.eq_ignore_ascii_case(project) || found.slug.eq_ignore_ascii_case(project)
            {
                matches.push((found, ws.clone(), link.clone()));
            }
        }
    }
    match matches.len() {
        0 => Err(project_not_found(project)),
        1 => Ok(matches.remove(0)),
        _ => Err(ApiErr::conflict(format!(
            "more than one project is called \"{}\"; give the project id, or the workspace",
            clean(project)
        ))),
    }
}

/// Start a new top-level session with `text` as its first prompt. It uses the same code as the
/// app: [`super::sessions::create_session_core`] (a new worktree, the branch rules of the
/// project and the model of the workspace) and the delivery of a workspace message.
async fn start_session(
    st: &AppState,
    runner_workspace: WorkspaceId,
    session_id: SessionId,
    text: String,
    start: StartParams,
) -> ApiResult<(String, SessionId)> {
    if text.trim().is_empty() {
        return Err(ApiErr::bad_request("text must not be empty"));
    }
    if text.len() > MAX_MESSAGE_BYTES {
        return Err(ApiErr::bad_request("text is too long"));
    }
    let project_ref = start
        .project
        .as_deref()
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .ok_or_else(|| ApiErr::bad_request("give a session, or a project to start a session"))?;
    // 1. The sender, the project and the workspaces.
    let sender = sender_of(st, runner_workspace, session_id).await?;
    let from_ws = st
        .db
        .get_workspace(&sender.workspace_id)
        .await?
        .ok_or_else(|| ApiErr::not_found("workspace"))?;
    if from_ws.archived_at.is_some() {
        return Err(ApiErr::conflict("a workspace is archived"));
    }
    // 2. The link (resolve_project only finds the own and the linked workspaces).
    let (project, to_ws, link) =
        resolve_project(st, &from_ws, project_ref, start.workspace.as_deref()).await?;
    if to_ws.archived_at.is_some() {
        return Err(ApiErr::conflict("a workspace is archived"));
    }
    if project.archived_at.is_some() {
        return Err(ApiErr::conflict("the project is archived"));
    }
    // 3. The user.
    let user = acting_user(st, &sender).await?;
    if !st
        .db
        .can(&user.id, Action::UseSessions, Some(&to_ws.id))
        .await?
    {
        return Err(ApiErr::forbidden(format!(
            "user {} cannot use sessions in workspace {}",
            user_label(&user),
            to_ws.name
        )));
    }
    // 4. The rate limits. The record comes before the new session, and it is the count.
    let reservation = match st
        .db
        .reserve_workspace_start(link.as_ref().map(|l| l.id.as_str()), &sender.id, &user.id)
        .await
    {
        Ok(r) => r,
        Err(db::DbError::Conflict(_)) => {
            return Err(ApiErr::forbidden("the workspaces are not linked"));
        }
        Err(err) => return Err(err.into()),
    };
    let reserved = match reservation {
        MessageReservation::Reserved(id) => id,
        MessageReservation::SessionLimit => {
            return Err(rate_limited(
                "this session sent too many messages in 10 minutes (the limit is 20)",
            ));
        }
        MessageReservation::LinkLimit => {
            return Err(rate_limited(
                "the link carried too many messages in 10 minutes (the limit is 60)",
            ));
        }
        MessageReservation::StartLimit => return Err(start_limit_error()),
    };
    let release = |st: &AppState, id: String| {
        let db = st.db.clone();
        async move {
            if let Err(db_err) = db.release_workspace_message(&id).await {
                tracing::warn!(%db_err, "cannot release the record of a workspace start");
            }
        }
    };
    // The new session, as the app makes it. The title is the one of the asking model, else the
    // normal rules apply (the first prompt gives the title).
    let title = start.title.as_deref().map(clean).filter(|t| !t.is_empty());
    let created = super::sessions::create_session_core(
        st,
        super::sessions::NewSessionParams {
            project: &project,
            mode: p::SessionMode::Worktree,
            base_branch: None,
            title,
            model: None,
            trigger: SessionTrigger::Manual,
            schedule_run_id: None,
            created_by: user.id.clone(),
            client_request_id: None,
            // A session that a private session starts is private, with the same owner.
            private: sender.private,
        },
    )
    .await;
    let session = match created {
        Ok(session) => session,
        Err(err) => {
            release(st, reserved).await;
            return Err(err);
        }
    };
    let content = message_content(
        sender.title.as_deref(),
        &sender.id,
        &from_ws.name,
        &user_label(&user),
        &text,
    );
    let details = WorkspaceMessageDetails {
        from_workspace_id: mapping::id(&from_ws.id)?,
        from_workspace_name: from_ws.name.clone(),
        from_session_id: mapping::id(&sender.id)?,
        from_title: sender
            .title
            .clone()
            .filter(|t| !t.trim().is_empty())
            .unwrap_or_else(|| "Untitled".to_owned()),
        sent_by: Some(serde_json::json!({"id": user.id, "name": user_label(&user)})),
    };
    let delivered = async {
        // The record names the new session. A start without a target in the record is not done.
        st.db
            .set_workspace_message_target(&reserved, &session.id)
            .await?;
        // The creation takes time. Check again that the user can still start here: the project,
        // the right and (in `deliver`) the link and the workspaces.
        let current = st
            .db
            .get_project(&project.id)
            .await?
            .ok_or_else(|| ApiErr::not_found("project"))?;
        if current.archived_at.is_some() {
            return Err(ApiErr::conflict("the project is archived"));
        }
        if !st
            .db
            .can(&user.id, Action::UseSessions, Some(&to_ws.id))
            .await?
        {
            return Err(ApiErr::forbidden(format!(
                "user {} cannot use sessions in workspace {}",
                user_label(&user),
                to_ws.name
            )));
        }
        deliver(
            st,
            &session,
            &from_ws.id,
            link.as_ref(),
            &user.id,
            (content, details),
            MessageMode::Auto,
        )
        .await
    }
    .await;
    let session_id = mapping::id::<SessionId>(&session.id)?;
    match delivered {
        Ok(status) => {
            st.publish_session_updated(&session).await;
            Ok((status, session_id))
        }
        Err(err) => {
            // The session exists. Keep it, and keep the record (it counts), so that a retry does
            // not make a second session. As the app does for a first prompt that failed, mark
            // the session, so that a person can open it and send the prompt again.
            tracing::warn!(session = %session.id, code = err.code, "first prompt of a start failed");
            if let Err(e) = st
                .db
                .set_create_error(&session.id, Some(&err.message))
                .await
            {
                tracing::error!(%e, session = %session.id, "cannot keep the create error");
            }
            st.set_status(&session, SessionStatus::Error).await;
            if let Ok(Some(current)) = st.db.get_session(&session.id).await {
                st.publish_session_updated(&current).await;
            }
            Err(ApiErr::new(
                err.status,
                err.code,
                format!(
                    "the session {} was made, but its first prompt failed: {}",
                    session.id, err.message
                ),
            ))
        }
    }
}
