//! Sessions: create, read, update, prompt, abort, model, entries and UI responses.
//!
//! Rules:
//!
//! - The server never holds a database transaction across a runner call.
//! - The server never retries a runner call that timed out. The outcome is not known.
//! - Prompts go to pi as the `prompt` RPC command. Pi takes `streamingBehavior` for
//!   `steer` and `follow_up` (design section 9.3).
//! - `GET /sessions/{s}/entries` sends the pi command `get_entries` with the cursor as `since`
//!   and expects `{"success": true, "data": {"entries": [...], "cursor": "..."}}`.

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use perry_protocol::client_ws::ServerMsg;
use perry_protocol::rest::*;
use perry_protocol::runner::ENTRIES_PAGE_BYTES_KEY;
use perry_protocol::{self as p, ProjectId, SessionId, Topic, WorkspaceId};
use serde_json::{Value, json};

use super::error::{ApiErr, ApiResult};
use super::extract::{Auth, Body, Path, Query};
use super::mapping;
use super::runner::{RunnerError, StartSession};
use super::state::AppState;
use crate::db::{
    self, Action, NewSession, NewWorktree, SessionFilter, SessionStatus, UpdateSession,
};

/// The most sessions that a list returns.
const LIST_LIMIT: i64 = 500;

pub async fn list(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path(ws): Path<WorkspaceId>,
    Query(q): Query<ListSessionsQuery>,
) -> ApiResult<Json<SessionList>> {
    let ws_id = ws.to_string();
    st.authorize(&user, &ws_id, Action::View).await?;
    // Delegates are not top-level sessions. `parent` lists the delegates of one session.
    let delegates = match (q.parent, q.include_delegates) {
        (Some(parent), _) => db::DelegateFilter::Of(parent.to_string()),
        (None, Some(true)) => db::DelegateFilter::Include,
        (None, _) => db::DelegateFilter::Exclude,
    };
    // The list shows the shared sessions and the private sessions of the caller. An admin gets
    // the count of the private sessions of other users, and nothing else about them.
    let filter = SessionFilter {
        delegates,
        workspace_id: Some(ws_id),
        project_id: q.project.map(|p| p.to_string()),
        status: q.status.map(mapping::status_to_db),
        trigger: q.trigger.map(mapping::trigger_to_db),
        archived: q.archived,
        limit: Some(LIST_LIMIT),
        offset: None,
        viewer: Some(user.user_id.clone()),
    };
    let rows = st.db.list_sessions(filter.clone()).await?;
    let hidden_private = if user.is_admin {
        st.db.count_hidden_private(&filter, &user.user_id).await?
    } else {
        0
    };
    let mut items = Vec::with_capacity(rows.len());
    for row in &rows {
        items.push(st.session_view(row).await?);
    }
    Ok(Json(SessionList {
        items,
        hidden_private,
    }))
}

pub async fn get(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path(sid): Path<SessionId>,
) -> ApiResult<Json<p::Session>> {
    let (row, _) = st
        .session_access(&user, &sid.to_string(), Action::View, false)
        .await?;
    Ok(Json(st.session_view(&row).await?))
}

/// Check a pi RPC answer. `success: false` is a refusal by the agent.
pub(super) fn check_rpc(response: Value) -> ApiResult<Value> {
    if response.get("success").and_then(Value::as_bool) == Some(false) {
        let message = response
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("the agent refused the command");
        return Err(ApiErr::new(StatusCode::CONFLICT, "agent_rejected", message));
    }
    Ok(response)
}

/// Make a short name that is safe in a branch and in a path.
pub(super) fn new_slug() -> String {
    let id = db::new_id().replace('-', "");
    format!("s-{}", &id[id.len() - 8..])
}

/// One lock for each `(user, client_request_id)`. A repeated call waits until the first call
/// has finished, so it never sees a session that the first call still rolls back, and it
/// reads the final `prompt_error`.
pub(super) fn request_lock(key: &str) -> std::sync::Arc<tokio::sync::Mutex<()>> {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex, OnceLock};
    static LOCKS: OnceLock<Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>> = OnceLock::new();
    let mut map = LOCKS.get_or_init(Default::default).lock().unwrap();
    // Drop the locks that no call uses now.
    map.retain(|_, l| Arc::strong_count(l) > 1);
    map.entry(key.to_owned()).or_default().clone()
}

pub async fn create(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path(pid): Path<ProjectId>,
    Body(req): Body<CreateSessionRequest>,
) -> ApiResult<(StatusCode, Json<CreateSessionResponse>)> {
    let (project, _workspace) = st
        .project_access(&user, &pid.to_string(), Action::UseSessions, true)
        .await?;
    if project.archived_at.is_some() {
        return Err(ApiErr::conflict("the project is archived"));
    }
    create_inner(&st, &user, req, CreateTarget::Project(project)).await
}

/// `POST /workspaces/{ws}/sessions`: make a chat (a session without a project). The rules
/// are those of the project create: the same idempotency and the same `prompt_error`.
pub async fn create_chat(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path(ws): Path<WorkspaceId>,
    Body(req): Body<CreateChatRequest>,
) -> ApiResult<(StatusCode, Json<CreateSessionResponse>)> {
    let ws_id = ws.to_string();
    st.authorize_write(&user, &ws_id, Action::UseSessions)
        .await?;
    let req = CreateSessionRequest {
        mode: p::SessionMode::Checkout,
        base_branch: None,
        title: req.title,
        model: req.model,
        prompt: req.prompt,
        links: req.links,
        thinking: req.thinking,
        client_request_id: req.client_request_id,
        attachments: req.attachments,
        private: req.private,
    };
    create_inner(&st, &user, req, CreateTarget::Chat(ws_id)).await
}

/// What a create call makes.
enum CreateTarget {
    Project(db::Project),
    /// A chat in this workspace.
    Chat(String),
}

impl CreateTarget {
    /// Does an earlier session (found by `client_request_id`) belong to this target?
    fn owns(&self, row: &db::Session) -> bool {
        match self {
            Self::Project(project) => row.project_id.as_deref() == Some(project.id.as_str()),
            Self::Chat(ws) => row.project_id.is_none() && row.workspace_id == *ws,
        }
    }
}

async fn create_inner(
    st: &AppState,
    user: &crate::identity::AuthenticatedUser,
    req: CreateSessionRequest,
    target: CreateTarget,
) -> ApiResult<(StatusCode, Json<CreateSessionResponse>)> {
    if let Some(base) = &req.base_branch {
        super::validate_ref("base_branch", base)?;
    }
    if req.prompt.as_deref().is_some_and(|t| t.trim().is_empty()) {
        return Err(ApiErr::bad_request("prompt must not be empty"));
    }
    if req.thinking.as_deref().is_some_and(str::is_empty) {
        return Err(ApiErr::bad_request("thinking must not be empty"));
    }
    // The files of the first prompt: check them before anything is made.
    let workspace_id = match &target {
        CreateTarget::Project(project) => project.workspace_id.clone(),
        CreateTarget::Chat(ws_id) => ws_id.clone(),
    };
    let files = super::attachments::resolve(st, &workspace_id, &req.attachments).await?;
    if !files.is_empty() && req.prompt.is_none() {
        return Err(ApiErr::bad_request("attachments need a prompt"));
    }
    if !req.links.is_empty() && req.prompt.is_none() {
        return Err(ApiErr::bad_request("links need a prompt"));
    }
    // The links are checked before anything exists (WI-072).
    let link_workspace = match &target {
        CreateTarget::Project(project) => project.workspace_id.clone(),
        CreateTarget::Chat(ws) => ws.clone(),
    };
    let link_targets = super::links::check_links(
        st,
        user,
        &link_workspace,
        None,
        req.private,
        &req.links,
        p::PromptBehavior::Prompt,
    )
    .await?;
    // A repeated call with the same id waits here until the first call has finished.
    let _create_guard = match &req.client_request_id {
        Some(id) if !id.is_empty() && id.len() <= 128 => Some(
            request_lock(&format!("{}\n{id}", user.user_id))
                .lock_owned()
                .await,
        ),
        _ => None,
    };
    if let Some(id) = &req.client_request_id {
        if id.is_empty() || id.len() > 128 {
            return Err(ApiErr::bad_request("client_request_id is not valid"));
        }
        // A retry: return the session of the first call. Do not send the prompt again.
        if let Some(row) = st
            .db
            .get_session_by_client_request(&user.user_id, id)
            .await?
        {
            return replay(st, &row, &target).await;
        }
    }
    let created = match &target {
        CreateTarget::Project(project) => {
            create_session_core(
                st,
                NewSessionParams {
                    project,
                    mode: req.mode,
                    base_branch: req.base_branch.clone(),
                    title: req.title.clone(),
                    model: req.model.clone(),
                    trigger: db::SessionTrigger::Manual,
                    schedule_run_id: None,
                    created_by: user.user_id.clone(),
                    client_request_id: req.client_request_id.clone(),
                    private: req.private,
                },
            )
            .await
        }
        CreateTarget::Chat(ws_id) => {
            create_chat_core(
                st,
                ChatParams {
                    workspace_id: ws_id,
                    title: req.title.clone(),
                    model: req.model.clone(),
                    created_by: user.user_id.clone(),
                    client_request_id: req.client_request_id.clone(),
                    private: req.private,
                },
            )
            .await
        }
    };
    let session = match created {
        Ok(session) => session,
        Err(err) => {
            // A parallel call with the same id won the race. Return its session.
            if err.status == StatusCode::CONFLICT
                && let Some(id) = &req.client_request_id
                && let Some(row) = st
                    .db
                    .get_session_by_client_request(&user.user_id, id)
                    .await?
            {
                return replay(st, &row, &target).await;
            }
            return Err(err);
        }
    };

    // The session exists now. A failed step is a `prompt_error`: the client opens the session
    // and the user can send the prompt again (`ensure_started` starts the session from the
    // error state).
    let mut prompt_error = None;
    if let Err(err) = first_steps(st, &user.user_id, &session, &req, &link_targets, &files).await {
        tracing::warn!(session = %session.id, code = err.code, "first step failed");
        if let Err(e) = st
            .db
            .set_create_error(&session.id, Some(&err.message))
            .await
        {
            tracing::error!(%e, session = %session.id, "cannot keep the create error");
        }
        prompt_error = Some(err.message);
        st.set_status(&session, SessionStatus::Error).await;
    }
    let session = st
        .db
        .get_session(&session.id)
        .await?
        .ok_or_else(|| ApiErr::not_found("session"))?;
    st.publish_session_updated(&session).await;
    Ok((
        StatusCode::CREATED,
        Json(CreateSessionResponse {
            session: st.session_view(&session).await?,
            prompt_error,
        }),
    ))
}

/// The answer to a repeated create call.
async fn replay(
    st: &AppState,
    row: &db::Session,
    target: &CreateTarget,
) -> ApiResult<(StatusCode, Json<CreateSessionResponse>)> {
    if !target.owns(row) {
        return Err(ApiErr::conflict(
            "client_request_id belongs to a session of another project",
        ));
    }
    // Read the row again: the first call can have changed its status.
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

/// Set the thinking level and send the first prompt.
async fn first_steps(
    st: &AppState,
    user_id: &str,
    session: &db::Session,
    req: &CreateSessionRequest,
    link_targets: &[db::Session],
    files: &[db::Attachment],
) -> ApiResult<()> {
    if let Some(level) = &req.thinking {
        let ws: WorkspaceId = mapping::id(&session.workspace_id)?;
        let sid: SessionId = mapping::id(&session.id)?;
        ensure_started(st, session).await?;
        check_rpc(
            st.runner
                .rpc(
                    ws,
                    sid,
                    json!({"type": "set_thinking_level", "level": level}),
                )
                .await?,
        )?;
    }
    if let Some(text) = &req.prompt {
        let links = super::links::begin_delivery(st, user_id, session, link_targets).await?;
        send_prompt_with(
            st,
            user_id,
            session,
            text,
            p::PromptBehavior::Prompt,
            &[],
            PromptExtras {
                links: links.as_ref(),
                files,
                ..Default::default()
            },
        )
        .await?;
    }
    Ok(())
}

/// The input of [`create_session_core`].
pub(crate) struct NewSessionParams<'a> {
    pub project: &'a db::Project,
    pub mode: p::SessionMode,
    pub base_branch: Option<String>,
    pub title: Option<String>,
    pub model: Option<String>,
    pub trigger: db::SessionTrigger,
    pub schedule_run_id: Option<String>,
    pub created_by: String,
    pub client_request_id: Option<String>,
    /// Make a private session of `created_by`.
    pub private: bool,
}

/// Make the worktree (if needed), the session row and the pi process.
///
/// The caller checks access and sends the first prompt. On an error, the function removes
/// what it made. The API handler and the scheduler share this function.
pub(crate) async fn create_session_core(
    st: &AppState,
    params: NewSessionParams<'_>,
) -> ApiResult<db::Session> {
    let ws: WorkspaceId = mapping::id(&params.project.workspace_id)?;
    let project = params.project;

    // Worktree mode: make the worktree first. Nothing is in the database yet.
    let mut worktree: Option<db::Worktree> = None;
    let cwd = match params.mode {
        p::SessionMode::Checkout => project.path.clone(),
        p::SessionMode::Worktree => {
            let slug = new_slug();
            let base_branch = params
                .base_branch
                .clone()
                .or_else(|| project.default_branch.clone())
                .unwrap_or_else(|| mapping::FALLBACK_BRANCH.to_owned());
            let path = format!("{}/worktrees/{}/{slug}", st.ws_root, project.slug);
            let branch = format!("perry/{slug}");
            let added = st
                .runner
                .git(
                    ws,
                    perry_protocol::runner::GitOp::WorktreeAdd {
                        repo_path: project.path.clone(),
                        worktree_path: path.clone(),
                        branch: branch.clone(),
                        base_branch: base_branch.clone(),
                    },
                )
                .await?;
            // The commit that the branch starts at. A restore needs it when the archive
            // deleted the branch. An older runner does not send it.
            let base_commit = match added {
                perry_protocol::runner::GitResult::WorktreeAdd { base_commit } => base_commit,
                _ => None,
            };
            let created = st
                .db
                .create_worktree(NewWorktree {
                    project_id: project.id.clone(),
                    path: path.clone(),
                    branch: branch.clone(),
                    base_branch: base_branch.clone(),
                    base_commit,
                })
                .await;
            match created {
                Ok(row) => worktree = Some(row),
                Err(err) => {
                    remove_worktree_best_effort(st, ws, project, &path, &branch, &base_branch)
                        .await;
                    return Err(err.into());
                }
            }
            path
        }
    };

    let session = match st
        .db
        .create_session(NewSession {
            workspace_id: project.workspace_id.clone(),
            project_id: Some(project.id.clone()),
            title: params.title.clone(),
            cwd: cwd.clone(),
            worktree_id: worktree.as_ref().map(|w| w.id.clone()),
            model: params.model.clone(),
            trigger: params.trigger,
            schedule_run_id: params.schedule_run_id.clone(),
            created_by: params.created_by.clone(),
            client_request_id: params.client_request_id.clone(),
            private: params.private,
        })
        .await
    {
        Ok(row) => row,
        Err(err) => {
            undo_worktree(st, ws, project, worktree.as_ref()).await;
            return Err(err.into());
        }
    };
    let sid: SessionId = mapping::id(&session.id)?;

    crate::ssh_keys::prepare_session(st, ws, sid).await;
    let started = st
        .runner
        .start_session(
            ws,
            StartSession {
                session_id: sid,
                cwd,
                pi_session_file: None,
                model: params.model.clone(),
                env: super::git_author::session_env(st, &session).await,
                delegate: false,
                fork_from: None,
                side_chat_of: None,
            },
        )
        .await;
    let started = match started {
        Ok(started) => started,
        Err(err) => {
            // Roll back: the client gets an error and has no session ID to use.
            if let Err(e) = st.db.delete_session(&session.id).await {
                tracing::error!(%e, session = %session.id, "cannot roll back a session");
            }
            undo_worktree(st, ws, project, worktree.as_ref()).await;
            return Err(err.into());
        }
    };
    let session = match st
        .db
        .update_session(
            &session.id,
            UpdateSession {
                pi_session_id: Some(started.pi_session_id),
                pi_session_file: Some(started.pi_session_file),
                ..Default::default()
            },
        )
        .await
    {
        Ok(row) => row,
        Err(err) => {
            // Pi runs, but the client has no session ID. Stop it and roll back.
            if let Err(e) = st.runner.stop_session(ws, sid).await {
                tracing::error!(%e, session = %session.id, "cannot stop an orphan session");
            }
            if let Err(e) = st.db.delete_session(&session.id).await {
                tracing::error!(%e, session = %session.id, "cannot roll back a session");
            }
            undo_worktree(st, ws, project, worktree.as_ref()).await;
            return Err(err.into());
        }
    };
    Ok(session)
}

/// The input of [`create_chat_core`].
struct ChatParams<'a> {
    workspace_id: &'a str,
    title: Option<String>,
    model: Option<String>,
    created_by: String,
    client_request_id: Option<String>,
    private: bool,
}

/// The directory of a chat: `<ws_root>/chats/<slug>`.
pub(super) fn chat_dir_path(st: &AppState, slug: &str) -> String {
    format!("{}/chats/{slug}", st.ws_root)
}

/// The slug of a chat `cwd`, or `None` when the path is not a chat directory.
pub(crate) fn chat_slug(st: &AppState, cwd: &str) -> Option<String> {
    let slug = cwd.strip_prefix(&format!("{}/chats/", st.ws_root))?;
    // A slug is one path component. The runner checks the characters again.
    (!slug.is_empty() && !slug.contains('/')).then(|| slug.to_owned())
}

/// Make the directory of the chat, the session row and the pi process.
///
/// The caller checks access and sends the first prompt. On an error, the function removes
/// what it made (the directory too).
async fn create_chat_core(st: &AppState, params: ChatParams<'_>) -> ApiResult<db::Session> {
    let ws: WorkspaceId = mapping::id(params.workspace_id)?;
    // A chat slug has 128 random bits: two chats never share a directory.
    let slug = format!("c-{}", db::new_id().replace('-', ""));
    let cwd = chat_dir_path(st, &slug);
    st.runner
        .chat_dir(
            ws,
            perry_protocol::runner::ChatDirOp::Create { slug: slug.clone() },
        )
        .await?;
    let undo = |st: &AppState| {
        let st = st.clone();
        let slug = slug.clone();
        async move {
            if let Err(e) = st
                .runner
                .chat_dir(ws, perry_protocol::runner::ChatDirOp::Remove { slug })
                .await
            {
                tracing::warn!(%e, "cannot remove the directory of a chat that failed to start");
            }
        }
    };
    let session = match st
        .db
        .create_session(NewSession {
            workspace_id: params.workspace_id.to_owned(),
            project_id: None,
            title: params.title.clone(),
            cwd: cwd.clone(),
            worktree_id: None,
            model: params.model.clone(),
            trigger: db::SessionTrigger::Manual,
            schedule_run_id: None,
            created_by: params.created_by.clone(),
            client_request_id: params.client_request_id.clone(),
            private: params.private,
        })
        .await
    {
        Ok(row) => row,
        Err(err) => {
            undo(st).await;
            return Err(err.into());
        }
    };
    let sid: SessionId = mapping::id(&session.id)?;
    crate::ssh_keys::prepare_session(st, ws, sid).await;
    let started = st
        .runner
        .start_session(
            ws,
            StartSession {
                session_id: sid,
                cwd,
                pi_session_file: None,
                model: params.model.clone(),
                env: super::git_author::session_env(st, &session).await,
                delegate: false,
                fork_from: None,
                side_chat_of: None,
            },
        )
        .await;
    let started = match started {
        Ok(started) => started,
        Err(err) => {
            if let Err(e) = st.db.delete_session(&session.id).await {
                tracing::error!(%e, session = %session.id, "cannot roll back a session");
            }
            undo(st).await;
            return Err(err.into());
        }
    };
    match st
        .db
        .update_session(
            &session.id,
            UpdateSession {
                pi_session_id: Some(started.pi_session_id),
                pi_session_file: Some(started.pi_session_file),
                ..Default::default()
            },
        )
        .await
    {
        Ok(row) => Ok(row),
        Err(err) => {
            if let Err(e) = st.runner.stop_session(ws, sid).await {
                tracing::error!(%e, session = %session.id, "cannot stop an orphan session");
            }
            if let Err(e) = st.db.delete_session(&session.id).await {
                tracing::error!(%e, session = %session.id, "cannot roll back a session");
            }
            undo(st).await;
            Err(err.into())
        }
    }
}

pub(super) async fn remove_worktree_best_effort(
    st: &AppState,
    ws: WorkspaceId,
    project: &db::Project,
    path: &str,
    branch: &str,
    base: &str,
) {
    let op = perry_protocol::runner::GitOp::WorktreeRemove {
        repo_path: project.path.clone(),
        worktree_path: path.to_owned(),
        branch: branch.to_owned(),
        base_branch: base.to_owned(),
    };
    if let Err(err) = st.runner.git(ws, op).await {
        tracing::warn!(%err, path, "cannot remove a worktree");
    }
}

pub(super) async fn undo_worktree(
    st: &AppState,
    ws: WorkspaceId,
    project: &db::Project,
    worktree: Option<&db::Worktree>,
) {
    let Some(wt) = worktree else { return };
    remove_worktree_best_effort(st, ws, project, &wt.path, &wt.branch, &wt.base_branch).await;
    if let Err(err) = st.db.mark_worktree_removed(&wt.id).await {
        tracing::warn!(%err, "cannot mark a worktree as removed");
    }
}

/// Make sure that the pi process runs. It stops after an idle timeout (design section 9.1).
pub(super) async fn ensure_started(st: &AppState, row: &db::Session) -> ApiResult<db::Session> {
    ensure_started_with(st, row, false).await
}

/// [`ensure_started`]. `keep_interruption` is for the continue: the record of the loss stays
/// until pi accepts the continue prompt.
async fn ensure_started_with(
    st: &AppState,
    row: &db::Session,
    keep_interruption: bool,
) -> ApiResult<db::Session> {
    if !matches!(row.status, SessionStatus::Stopped | SessionStatus::Error) {
        return Ok(row.clone());
    }
    let ws: WorkspaceId = mapping::id(&row.workspace_id)?;
    crate::ssh_keys::prepare_session(st, ws, mapping::id(&row.id)?).await;
    let started = st
        .runner
        .start_session(
            ws,
            StartSession {
                session_id: mapping::id(&row.id)?,
                cwd: row.cwd.clone(),
                pi_session_file: row.pi_session_file.clone(),
                model: row.model.clone(),
                env: super::git_author::session_env(st, row).await,
                delegate: row.is_child(),
                fork_from: side_chat_fork_source(st, row).await?,
                side_chat_of: super::side_chats::side_chat_of(st, row).await?,
            },
        )
        .await?;
    // The runner reports the fork point only when it knows no stored one.
    let fork_entry_id = match (&row.fork_entry_id, started.fork_entry_id) {
        (None, Some(id)) => Some(Some(id)),
        _ => None,
    };
    Ok(st
        .db
        .update_session(
            &row.id,
            UpdateSession {
                pi_session_id: Some(started.pi_session_id),
                pi_session_file: Some(started.pi_session_file),
                status: Some(SessionStatus::Idle),
                fork_entry_id,
                keep_interruption,
                ..Default::default()
            },
        )
        .await?)
}

/// The pi session file that a side chat forks from. `None` for all other sessions, and for a
/// side chat that has its own session file (it resumes the file). A start that failed after the
/// runner made the fork has no stored file; the runner then finds its file by the session id.
pub(crate) async fn side_chat_fork_source(
    st: &AppState,
    row: &db::Session,
) -> ApiResult<Option<String>> {
    if row.trigger != db::SessionTrigger::SideChat || row.pi_session_file.is_some() {
        return Ok(None);
    }
    let Some(parent_id) = &row.parent_session_id else {
        return Ok(None);
    };
    Ok(st
        .db
        .get_session(parent_id)
        .await?
        .and_then(|parent| parent.pi_session_file))
}

/// Send a prompt to pi and record who sent it.
pub(crate) async fn send_prompt(
    st: &AppState,
    user_id: &str,
    row: &db::Session,
    text: &str,
    behavior: p::PromptBehavior,
    images: &[ImageInput],
) -> ApiResult<()> {
    send_prompt_with(
        st,
        user_id,
        row,
        text,
        behavior,
        images,
        PromptExtras::default(),
    )
    .await
}

/// What a prompt carries besides its text and images.
#[derive(Default)]
pub(crate) struct PromptExtras<'a> {
    /// The links of the prompt (WI-072).
    pub links: Option<&'a super::links::LinkDelivery>,
    /// The uploaded files (WI-071).
    pub files: &'a [db::Attachment],
    /// The prompt is a continue: keep the record of the loss until pi accepts it.
    pub keep_interruption: bool,
    /// The prompt is a message from a linked workspace (WI-143). `text` is the content of the
    /// message. The command to pi runs the extension command that makes the custom message.
    pub workspace_message: Option<&'a perry_protocol::runner::WorkspaceMessageContext>,
}

/// [`send_prompt`] with the links of the prompt (WI-072). The runner takes the context out of
/// the command and keeps it until the prompt ends. When pi refuses the prompt, the links of the
/// delivery go away.
pub(crate) async fn send_prompt_with(
    st: &AppState,
    user_id: &str,
    row: &db::Session,
    text: &str,
    behavior: p::PromptBehavior,
    images: &[ImageInput],
    extras: PromptExtras<'_>,
) -> ApiResult<()> {
    let PromptExtras {
        links,
        files,
        keep_interruption,
        workspace_message,
    } = extras;
    // Pi gets the text with the list of the files. The prompt record keeps the same text,
    // so that the UI can match it to the user message of the transcript.
    let typed = text;
    let text = &super::attachments::text_with_files(text, files);
    // A start that fails means that the prompt never reached pi: the links go away.
    let row = match ensure_started_with(st, row, keep_interruption).await {
        Ok(row) => row,
        Err(err) => {
            if let Some(links) = links {
                super::links::abandon_delivery(st, &row.id, links).await;
            }
            return Err(err);
        }
    };
    let ws: WorkspaceId = mapping::id(&row.workspace_id)?;
    let sid: SessionId = mapping::id(&row.id)?;
    let mut command = json!({"type": "prompt", "message": text});
    if let Some(message) = workspace_message {
        command["message"] = json!(super::workspace_links::command_text(&message.delivery_id));
        command[perry_protocol::runner::WORKSPACE_MESSAGE_COMMAND_KEY] = json!(message);
    }
    match behavior {
        p::PromptBehavior::Prompt => {}
        p::PromptBehavior::Steer => command["streamingBehavior"] = json!("steer"),
        p::PromptBehavior::FollowUp => command["streamingBehavior"] = json!("followUp"),
    }
    if !images.is_empty() {
        command["images"] = images
            .iter()
            .map(|i| json!({"type": "image", "data": i.data, "mimeType": i.mime_type}))
            .collect();
    }
    if let Some(links) = links {
        command[perry_protocol::runner::THREAD_LINKS_COMMAND_KEY] = json!(&links.context);
    }
    // A refused prompt (an error answer) drops the links. A lost answer keeps them: pi can
    // have the prompt, and the message in the transcript marks them later.
    let response = st.runner.rpc(ws, sid, command).await?;
    if let Err(err) = check_rpc(response) {
        if let Some(links) = links {
            super::links::abandon_delivery(st, &row.id, links).await;
        }
        return Err(err);
    }
    // Pi has the prompt. Do not fail the request if the audit row fails: a retry would send
    // the prompt twice.
    // The callers publish `session_updated` after this. It carries the new `activity_rev`.
    match st
        .db
        .add_session_prompt_with_attachments(
            &row.id,
            user_id,
            mapping::prompt_kind_to_db(behavior),
            text,
            &files.iter().map(|f| f.id.clone()).collect::<Vec<_>>(),
        )
        .await
    {
        Ok(prompt) => {
            if let Some(links) = links {
                super::links::record_prompt(st, &links.context.delivery_id, &prompt.id).await;
            }
        }
        Err(err) => {
            tracing::error!(%err, session = %row.id, "cannot record a prompt that pi accepted");
        }
    }
    // A side chat is named after its first prompt (design-v4 section 5.4).
    if let Err(err) = super::side_chats::title_from_first_prompt(st, &row, typed).await {
        tracing::warn!(%err.message, session = %row.id, "cannot set the title of a side chat");
    }
    Ok(())
}

pub async fn prompt(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path(sid): Path<SessionId>,
    Body(req): Body<PromptRequest>,
) -> ApiResult<Json<Empty>> {
    let (row, _) = st
        .session_access(&user, &sid.to_string(), Action::UseSessions, true)
        .await?;
    if row.archived_at.is_some() {
        return Err(ApiErr::conflict("the session is archived"));
    }
    if req.text.trim().is_empty() && req.images.is_empty() && req.attachments.is_empty() {
        return Err(ApiErr::bad_request("text must not be empty"));
    }
    let files = super::attachments::resolve(&st, &row.workspace_id, &req.attachments).await?;
    // A side chat: the parent lock, then the side chat lock (design-v4 section 5.0).
    let (_side_chat_locks, row) = super::side_chats::lock_side_chat(&st, &row).await?;
    // A main session takes its own lock, so that an archive cannot run between the checks and
    // the send. The lock stays until pi accepts the prompt.
    let _own_lock = if row.is_child() {
        None
    } else {
        Some(st.parent_lock(&row.id).lock_owned().await)
    };
    let row = if _own_lock.is_some() {
        let fresh = st
            .db
            .get_session(&row.id)
            .await?
            .ok_or_else(|| ApiErr::not_found("session"))?;
        if fresh.archived_at.is_some() {
            return Err(ApiErr::conflict("the session is archived"));
        }
        fresh
    } else {
        row
    };
    let targets = super::links::check_links(
        &st,
        &user,
        &row.workspace_id,
        Some(&row.id),
        row.private,
        &req.links,
        req.behavior,
    )
    .await?;
    let links = super::links::begin_delivery(&st, &user.user_id, &row, &targets).await?;
    send_prompt_with(
        &st,
        &user.user_id,
        &row,
        &req.text,
        req.behavior,
        &req.images,
        PromptExtras {
            links: links.as_ref(),
            files: &files,
            ..Default::default()
        },
    )
    .await?;
    if let Some(row) = st.db.get_session(&row.id).await? {
        st.publish_session_updated(&row).await;
    }
    Ok(Json(Empty {}))
}

/// Send a prompt from the system user, for example the result of an update (WI-114). It takes
/// the same locks as a user prompt. A turn that runs gets the text as a follow-up. The caller
/// checks that the session exists and is not archived.
pub(crate) async fn send_system_prompt(
    st: &AppState,
    session: &db::Session,
    text: &str,
) -> ApiResult<()> {
    let (_side_chat_locks, first) = super::side_chats::lock_side_chat(st, session).await?;
    let _own_lock = if first.is_child() {
        None
    } else {
        Some(st.parent_lock(&first.id).lock_owned().await)
    };
    let row = st
        .db
        .get_session(&first.id)
        .await?
        .ok_or_else(|| ApiErr::not_found("session"))?;
    if row.archived_at.is_some() {
        return Err(ApiErr::conflict("the session is archived"));
    }
    let behavior = if matches!(
        row.status,
        db::SessionStatus::Running | db::SessionStatus::WaitingUi
    ) {
        p::PromptBehavior::FollowUp
    } else {
        p::PromptBehavior::Prompt
    };
    send_prompt_with(
        st,
        db::SYSTEM_USER_ID,
        &row,
        text,
        behavior,
        &[],
        PromptExtras::default(),
    )
    .await?;
    if let Some(current) = st.db.get_session(&row.id).await? {
        st.publish_session_updated(&current).await;
    }
    Ok(())
}

/// The text of the continue prompt (design v8 section 4).
pub(crate) fn continue_prompt(row: &db::Session) -> String {
    let cause = match row.interrupt_reason.as_deref() {
        Some("process_exit") => "the agent process exited (the process stopped while it worked)",
        Some("recreate") => "the workspace container restarted (it was created again)",
        Some("new_image") => "the workspace container restarted (a new image)",
        Some("unknown_session") => {
            "the workspace container restarted (the runner lost the session)"
        }
        _ => "the workspace container restarted (the runner was down or is new)",
    };
    let mut text = format!("[Perry] Your last turn stopped because {cause}.");
    if row.interrupted_waiting_ui {
        text.push_str(" You asked the user a question, and the question got no answer.");
    }
    text.push_str(
        " The last tool call may not have finished, and its result may be missing. \
         Check the state of your work, and then continue the task.",
    );
    text
}

/// Continue the turn that a restart stopped. `manual` is true for the "Continue" button: it
/// ignores the setting and the 60-second rule. The automatic call (`manual` false) needs the
/// state `pending`.
///
/// The claim in the database is atomic, so two callers (the runner event, the connect event,
/// the button) send one prompt at most. Returns `true` when this call sent the prompt.
pub(crate) async fn continue_session(
    st: &AppState,
    session_id: &str,
    manual: bool,
) -> ApiResult<bool> {
    let Some(first) = st.db.get_session(session_id).await? else {
        return Ok(false);
    };
    // The same locks as a user prompt: a side chat takes the lock of its parent first. The
    // stop and the archive take them too, so a stop or an archive that comes first wins.
    let (_side_chat_locks, first) = match super::side_chats::lock_side_chat(st, &first).await {
        Ok(locked) => locked,
        // An archived side chat has nothing to continue.
        Err(_) => return Ok(false),
    };
    let lock = st.parent_lock(&first.id);
    let _own_lock = if first.is_child() {
        None
    } else {
        Some(lock.lock_owned().await)
    };
    let Some(row) = st.db.claim_continue(session_id, manual).await? else {
        return Ok(false);
    };
    // An archived workspace does not start a runner for a continue.
    if st
        .db
        .get_workspace(&row.workspace_id)
        .await?
        .is_none_or(|w| w.archived_at.is_some())
    {
        st.db.release_continue(&row.id).await?;
        return Ok(false);
    }
    let text = continue_prompt(&row);
    let sent = send_prompt_with(
        st,
        db::SYSTEM_USER_ID,
        &row,
        &text,
        p::PromptBehavior::Prompt,
        &[],
        PromptExtras {
            keep_interruption: true,
            ..Default::default()
        },
    )
    .await;
    if let Err(err) = sent {
        tracing::warn!(session = %row.id, %err.message, "cannot send the continue prompt");
        // The record stays. The user can press "Continue".
        if let Some(changed) = st.db.release_continue(&row.id).await? {
            st.publish_session_updated(&changed).await;
        }
        return Err(err);
    }
    // Pi has the prompt: the record of the loss is not needed any more.
    st.db.clear_interruption(&row.id).await?;
    if let Some(current) = st.db.get_session(&row.id).await? {
        st.publish_session_updated(&current).await;
    }
    Ok(true)
}

/// `POST /sessions/{s}/continue`: the "Continue" button. It continues the turn that a restart
/// stopped, also when the setting is off or the 60-second rule held the automatic continue.
/// A session with nothing to continue gets `409`.
pub async fn continue_turn(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path(sid): Path<SessionId>,
) -> ApiResult<Json<Empty>> {
    let (row, _) = st
        .session_access(&user, &sid.to_string(), Action::UseSessions, true)
        .await?;
    if row.archived_at.is_some() {
        return Err(ApiErr::conflict("the session is archived"));
    }
    if !continue_session(&st, &row.id, true).await? {
        return Err(ApiErr::conflict("no stopped turn to continue"));
    }
    Ok(Json(Empty {}))
}

/// Continue all the sessions that wait for it, in all workspaces (after a server start).
pub(crate) async fn continue_all(st: &AppState) {
    let rows = match st.db.list_all_pending_continues().await {
        Ok(rows) => rows,
        Err(err) => {
            tracing::error!(%err, "cannot list the sessions to continue");
            return;
        }
    };
    let mut workspaces: Vec<String> = rows.into_iter().map(|r| r.workspace_id).collect();
    workspaces.sort();
    workspaces.dedup();
    for workspace_id in workspaces {
        continue_workspace(st, &workspace_id).await;
    }
}

/// Continue all the sessions of a workspace that wait for it.
pub(crate) async fn continue_workspace(st: &AppState, workspace_id: &str) {
    let rows = match st.db.list_pending_continues(workspace_id).await {
        Ok(rows) => rows,
        Err(err) => {
            tracing::error!(%err, "cannot list the sessions to continue");
            return;
        }
    };
    for row in rows {
        if let Err(err) = continue_session(st, &row.id, false).await {
            tracing::warn!(session = %row.id, %err.message, "the automatic continue failed");
        }
    }
}

pub async fn abort(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path(sid): Path<SessionId>,
) -> ApiResult<Json<Empty>> {
    let (row, workspace) = st
        .session_access(&user, &sid.to_string(), Action::UseSessions, true)
        .await?;
    if row.archived_at.is_some() {
        return Err(ApiErr::conflict("the session is archived"));
    }
    // A user who stops the session cancels a continue that waits (design v8 section 4).
    {
        let lock = st.parent_lock(&row.id);
        let _guard = lock.lock().await;
        if let Some(changed) = st.db.cancel_continue(&row.id).await? {
            st.publish_session_updated(&changed).await;
        }
    }
    check_rpc(
        st.runner
            .rpc(mapping::id(&workspace.id)?, sid, json!({"type": "abort"}))
            .await?,
    )?;
    Ok(Json(Empty {}))
}

pub async fn set_model(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path(sid): Path<SessionId>,
    Body(req): Body<SetModelRequest>,
) -> ApiResult<Json<p::Session>> {
    let (row, workspace) = st
        .session_access(&user, &sid.to_string(), Action::UseSessions, true)
        .await?;
    if row.archived_at.is_some() {
        return Err(ApiErr::conflict("the session is archived"));
    }
    if req.provider.is_empty() || req.model_id.is_empty() {
        return Err(ApiErr::bad_request("provider and model_id are required"));
    }
    let ws: WorkspaceId = mapping::id(&workspace.id)?;
    let (_side_chat_locks, row) = super::side_chats::lock_side_chat(&st, &row).await?;
    let row = ensure_started(&st, &row).await?;
    check_rpc(
        st.runner
            .rpc(
                ws,
                sid,
                json!({"type": "set_model", "provider": req.provider, "modelId": req.model_id}),
            )
            .await?,
    )?;
    if let Some(level) = &req.thinking {
        check_rpc(
            st.runner
                .rpc(
                    ws,
                    sid,
                    json!({"type": "set_thinking_level", "level": level}),
                )
                .await?,
        )?;
    }
    let row = st
        .db
        .update_session(
            &row.id,
            UpdateSession {
                model: Some(Some(req.model_id)),
                ..Default::default()
            },
        )
        .await?;
    st.publish_session_updated(&row).await;
    Ok(Json(st.session_view(&row).await?))
}

/// The size of one page of `GET /sessions/{s}/entries` (WI-136). It is well under the frame
/// limit of the runner link.
const ENTRIES_PAGE_BYTES: usize = 4 * 1024 * 1024;

pub async fn entries(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path(sid): Path<SessionId>,
    Query(q): Query<EntriesQuery>,
) -> ApiResult<Json<EntriesResponse>> {
    let (row, workspace) = st
        .session_access(&user, &sid.to_string(), Action::View, false)
        .await?;
    // A read of a stopped side chat starts it again. The status can change while we wait for
    // the lock, so a side chat that is not archived always takes the locks (the row is read
    // again under them).
    let (_side_chat_locks, row) = if row.archived_at.is_none() {
        super::side_chats::lock_side_chat(&st, &row).await?
    } else {
        (None, row)
    };
    let row = ensure_started(&st, &row).await?;
    let mut command = json!({"type": "get_entries"});
    if let Some(since) = q.since {
        command["since"] = json!(since);
    } else if q.paged || q.before.is_some() {
        // One page of the history (WI-136): the newest entries, or the entries before
        // `before`. A runner that does not know paging ignores the keys and sends all entries.
        // Then `data.paged` is not set, and the answer has `paged: false`.
        command[ENTRIES_PAGE_BYTES_KEY] = json!(ENTRIES_PAGE_BYTES);
        if let Some(before) = q.before {
            command["before"] = json!(before);
        }
    }
    // The runner reads the position of the event stream before pi builds the entries. Live
    // events continue after `last_seq`.
    let (response, mark) = st
        .runner
        .rpc_marked(mapping::id(&workspace.id)?, mapping::id(&row.id)?, command)
        .await?;
    let response = check_rpc(response)?;
    let data = response.get("data").unwrap_or(&Value::Null);
    let entries = data
        .get("entries")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let cursor = data
        .get("cursor")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let paged = data.get("paged").and_then(Value::as_bool) == Some(true);
    let next_before = data
        .get("next_before")
        .and_then(Value::as_str)
        .map(str::to_owned);
    // Links whose message the entries have are delivered (WI-072).
    super::links::reconcile(&st, &row, &entries).await;
    Ok(Json(EntriesResponse {
        entries,
        cursor,
        next_before,
        paged,
        epoch: mark.epoch,
        last_seq: mark.last_seq,
        queue: mark.queue,
    }))
}

pub async fn ui_response(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path(sid): Path<SessionId>,
    Body(req): Body<UiResponseRequest>,
) -> ApiResult<Json<Empty>> {
    let (row, workspace) = st
        .session_access(&user, &sid.to_string(), Action::UseSessions, true)
        .await?;
    let r = &req.response;
    let given = [
        r.value.is_some(),
        r.confirmed.is_some(),
        r.cancelled.is_some(),
    ];
    if given.into_iter().filter(|g| *g).count() != 1 {
        return Err(ApiErr::bad_request(
            "send exactly one of value, confirmed or cancelled",
        ));
    }
    // A confirmation of an agent action (WI-158) is a request of the server. The server
    // handles the answer itself and never gives it to the runner. Only the user of the
    // action can answer (design-v10 section 5).
    let answer = if r.confirmed == Some(true) {
        Some(true)
    } else if r.confirmed == Some(false) || r.cancelled == Some(true) {
        Some(false)
    } else {
        None
    };
    if req
        .request_id
        .starts_with(super::agent_actions::confirm::ID_PREFIX)
        && answer.is_none()
        && r.value.is_none()
    {
        return Err(ApiErr::bad_request(
            "answer this request with confirmed or cancelled",
        ));
    }
    // A password dialog of the server (an SSH key unlock, WI-164) takes a text. The text goes
    // only to the waiting call. It is not stored, and the event that ends the dialog has no
    // answer.
    let text_answer = req
        .request_id
        .starts_with(super::agent_actions::confirm::ID_PREFIX)
        .then(|| r.value.clone())
        .flatten();
    if let Some(text) = text_answer {
        use super::agent_actions::confirm::AnswerOutcome;
        return match st
            .agent_confirms
            .answer_text(sid, &req.request_id, &user.user_id, text)
        {
            AnswerOutcome::Accepted => Ok(Json(Empty {})),
            AnswerOutcome::WrongUser => Err(ApiErr::forbidden(
                "only the user of this session can answer this request",
            )),
            AnswerOutcome::WrongKind => Err(ApiErr::bad_request(
                "answer this request with confirmed or cancelled",
            )),
            AnswerOutcome::NotServer | AnswerOutcome::NotPending => Err(ApiErr::new(
                StatusCode::CONFLICT,
                "ui_not_pending",
                "the request is not open (it is already answered or it does not exist)",
            )),
        };
    }
    if let Some(allow) = answer {
        use super::agent_actions::confirm::AnswerOutcome;
        match st
            .agent_confirms
            .answer(sid, &req.request_id, &user.user_id, allow)
        {
            AnswerOutcome::NotServer => {}
            AnswerOutcome::Accepted => return Ok(Json(Empty {})),
            AnswerOutcome::WrongKind => {
                return Err(ApiErr::bad_request(
                    "answer this request with a value or cancelled",
                ));
            }
            AnswerOutcome::WrongUser => {
                return Err(ApiErr::forbidden(
                    "only the user of this session can answer this request",
                ));
            }
            AnswerOutcome::NotPending => {
                return Err(ApiErr::new(
                    StatusCode::CONFLICT,
                    "ui_not_pending",
                    "the request is not open (it is already answered or it does not exist)",
                ));
            }
        }
    }
    // The first answer wins. Only one caller gets the claim.
    let Some(claim) = st.hub.claim_pending_ui(sid, &req.request_id) else {
        return Err(ApiErr::new(
            StatusCode::CONFLICT,
            "ui_not_pending",
            "the request is not open (it is already answered or it does not exist)",
        ));
    };
    let ws: WorkspaceId = mapping::id(&workspace.id)?;
    match st
        .runner
        .ui_response(ws, sid, &req.request_id, req.response.clone())
        .await
    {
        Ok(()) => {}
        Err(err @ (RunnerError::Timeout | RunnerError::Disconnected)) => {
            // The runner may have forwarded the answer. Do not open the request again.
            return Err(err.into());
        }
        Err(err) => {
            st.hub.restore_pending_ui(sid, &req.request_id, claim);
            return Err(err.into());
        }
    }
    st.hub.publish(
        ws,
        &[Topic::Session(sid)],
        &ServerMsg::UiResolved {
            session_id: sid,
            request_id: req.request_id,
        },
    );
    if !st.hub.has_pending_ui(sid)
        && let Some(current) = st.db.get_session(&row.id).await?
        && current.status == SessionStatus::WaitingUi
    {
        st.set_status(&current, SessionStatus::Running).await;
    }
    Ok(Json(Empty {}))
}

pub async fn update(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path(sid): Path<SessionId>,
    Body(req): Body<UpdateSessionRequest>,
) -> ApiResult<Json<UpdateSessionResponse>> {
    let (mut row, _) = st
        .session_access(&user, &sid.to_string(), Action::UseSessions, true)
        .await?;
    // An archive is final (design-v5 section 6). Refuse before any other change.
    if req.archived == Some(false) {
        return Err(ApiErr::new(
            StatusCode::CONFLICT,
            "archived_final",
            "an archive cannot be undone",
        ));
    }
    // A shared session cannot become private: other people can have put input into its
    // context (design v10 section 2.2). Refuse before any other change, too.
    if req.private == Some(true) && !row.private {
        return Err(ApiErr::new(
            StatusCode::CONFLICT,
            "private_final",
            "a shared session cannot become private",
        ));
    }
    if req.private == Some(false) && row.private {
        // Only the owner reaches this point (`session_access`). The user keys leave the
        // runner first (WI-164): the session and its private children lose their agent and
        // their open unlock dialogs end before any of them is shared. If the runner cannot
        // do it, the session stays private. The runner may hold an agent only when its owner
        // has user keys.
        let ws: WorkspaceId = mapping::id(&row.workspace_id)?;
        let mut ids = st.db.private_children_of(&row.id).await?;
        ids.insert(0, row.id.clone());
        ids.sort();
        let mut sessions = Vec::new();
        for id in &ids {
            sessions.push(mapping::id::<SessionId>(id)?);
        }
        // The locks stay until the sessions are shared: a late send of keys (a start, a key
        // change) then waits, and finds a shared session.
        let mut guards = Vec::new();
        for session in &sessions {
            guards.push(crate::ssh_keys::lock_session(*session).await);
        }
        let owner_has_keys = !st
            .db
            .list_ssh_keys(crate::db::SecretScope::User, Some(&row.created_by))
            .await?
            .is_empty();
        if owner_has_keys || sessions.iter().any(|s| crate::ssh_keys::is_unsynced(*s)) {
            for session in &sessions {
                if let Err(err) = crate::ssh_keys::revoke_session(&st, ws, *session).await {
                    tracing::warn!(%session, %err, "cannot take the SSH keys from the runner");
                    return Err(ApiErr::new(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "ssh_keys_in_use",
                        "the SSH keys of this session cannot be taken from the runner now, \
                         so the session stays private. Try again when the runner is online",
                    ));
                }
            }
        }
        // The children follow, in one transaction.
        let changed = st.db.make_session_shared(&row.id).await?;
        drop(guards);
        for child in changed.iter().filter(|c| c.id != row.id) {
            st.publish_session_updated(child).await;
        }
        row = st
            .db
            .get_session(&row.id)
            .await?
            .ok_or_else(|| ApiErr::not_found("session"))?;
    }
    if let Some(title) = req.title {
        let title = (!title.trim().is_empty()).then_some(title);
        row = st
            .db
            .update_session(
                &row.id,
                UpdateSession {
                    title: Some(title),
                    ..Default::default()
                },
            )
            .await?;
    }
    if req.archived == Some(true) {
        row = archive(&st, &row).await?;
    }
    st.publish_session_updated(&row).await;
    // An archive of a child changes `child_count` of its parent.
    st.publish_parent_updated(&row).await;
    Ok(Json(UpdateSessionResponse {
        session: st.session_view(&row).await?,
        restored_from: None,
    }))
}

/// Archive a session.
///
/// For a parent the order is (design-v2 section 7.2.3): mark the parent archived first, so
/// that `create_delegate` fails from now on; then archive and stop its delegates; then
/// remove the session in the runner (stop the process and drop its events), remove the
/// worktree and set the state to `stopped`. One lock for each parent serializes this with
/// `create_delegate`. Runner failures are logged.
///
/// The state `stopped` is the last step. So an archived session that is not `stopped`, that
/// has an open worktree, or that has delegates that are not finished, is an archive that
/// stopped half way (a failure, or a server restart). A repeat runs all steps again. They are
/// safe to repeat.
async fn archive(st: &AppState, row: &db::Session) -> ApiResult<db::Session> {
    // The lock of the parent comes first (the same order as in the cascade of the parent), so
    // a child never changes while its parent archives or restores. The cascade does not use
    // this function: it holds the lock of the parent already.
    let _parent_guard = match &row.parent_session_id {
        Some(parent_id) => Some(st.parent_lock(parent_id).lock_owned().await),
        None => None,
    };
    archive_locked(st, row).await
}

/// [`archive`] for a caller that holds the lock of the parent (or has no parent).
async fn archive_locked(st: &AppState, row: &db::Session) -> ApiResult<db::Session> {
    let lock = st.parent_lock(&row.id);
    let _guard = lock.lock().await;
    // The row can have changed while we waited for the lock.
    let row = st
        .db
        .get_session(&row.id)
        .await?
        .ok_or_else(|| ApiErr::not_found("session"))?;
    let open_children = open_children(st, &row).await?;
    if row.archived_at.is_some() && open_children.is_empty() && cleanup_done(st, &row).await? {
        return Ok(row);
    }
    let marked_here = row.archived_at.is_none();
    if marked_here {
        st.db.archive_session(&row.id).await?;
        // An archive cancels a continue that waits.
        st.db.cancel_continue(&row.id).await?;
    }
    let finish = async {
        for delegate in &open_children {
            // Boxed: `archive_locked` calls itself for each child (delegates and side chats).
            let delegate = Box::pin(archive_locked(st, delegate)).await?;
            st.publish_session_updated(&delegate).await;
        }
        stop_and_remove(st, &row).await
    };
    if let Err(err) = finish.await {
        // The process may still run, and the worktree stays. Open the parent again, so that
        // the user can try again. The delegates that are archived stay archived.
        if marked_here && let Err(e) = st.db.unarchive_session(&row.id).await {
            tracing::error!(%e, session = %row.id, "cannot undo the archive mark");
        }
        // The children that are archived stay archived, so `child_count` of the parent
        // changed. Tell the clients before the error goes out.
        if let Ok(Some(current)) = st.db.get_session(&row.id).await {
            st.publish_session_updated(&current).await;
        }
        return Err(err);
    }
    st.db
        .update_session(
            &row.id,
            UpdateSession {
                status: Some(SessionStatus::Stopped),
                ..Default::default()
            },
        )
        .await?;
    remove_worktree_if_unused(st, &row).await?;
    Ok(st.db.archive_session(&row.id).await?)
}

/// True when an archived session has nothing left to clean up.
async fn cleanup_done(st: &AppState, row: &db::Session) -> ApiResult<bool> {
    if row.status != SessionStatus::Stopped {
        return Ok(false);
    }
    if let Some(worktree_id) = &row.worktree_id
        && let Some(wt) = st.db.get_worktree(worktree_id).await?
        && wt.removed_at.is_none()
        && !worktree_in_use(st, worktree_id, &row.id).await?
    {
        return Ok(false);
    }
    Ok(true)
}

/// True when a session that is not archived, other than `except`, uses the worktree.
/// Children run in the directory of their parent and have no `worktree_id` of their own:
/// the parent counts for them.
async fn worktree_in_use(st: &AppState, worktree_id: &str, except: &str) -> ApiResult<bool> {
    Ok(st
        .db
        .count_open_sessions_on_worktree(worktree_id, except)
        .await?
        > 0)
}

/// Serializes the check and the removal of worktrees, so that two threads that share a
/// worktree and archive at the same time remove it once.
static WORKTREE_REMOVAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// The children (delegates and side chats) of a session that the archive must still handle: those that are not
/// archived, and those that are archived but not cleaned up.
async fn open_children(st: &AppState, row: &db::Session) -> ApiResult<Vec<db::Session>> {
    // A child can have children too (the cascade goes to all depths).
    let mut out = Vec::new();
    for archived in [false, true] {
        let rows = st
            .db
            .list_sessions(SessionFilter {
                delegates: db::DelegateFilter::Of(row.id.clone()),
                archived: Some(archived),
                ..Default::default()
            })
            .await?;
        for delegate in rows {
            if !archived || delegate.status != SessionStatus::Stopped {
                out.push(delegate);
            }
        }
    }
    Ok(out)
}

/// Remove the worktree of an archived session when no other session needs it. The caller has
/// set the state of the session to `stopped`. A session that is not archived, or that is
/// archived but not `stopped` yet (its process or its children can still run), keeps the
/// worktree. Whoever finishes last removes it: one lock makes the check and the removal one
/// step. A failure is logged; a repeat of the archive tries again.
async fn remove_worktree_if_unused(st: &AppState, row: &db::Session) -> ApiResult<()> {
    let ws: WorkspaceId = mapping::id(&row.workspace_id)?;
    let _removal = WORKTREE_REMOVAL.lock().await;
    if let Some(worktree_id) = &row.worktree_id
        && let Some(wt) = st.db.get_worktree(worktree_id).await?
        && wt.removed_at.is_none()
        && !worktree_in_use(st, worktree_id, &row.id).await?
        && let Some(project_id) = &row.project_id
        && let Some(project) = st.db.get_project(project_id).await?
    {
        let op = perry_protocol::runner::GitOp::WorktreeRemove {
            repo_path: project.path,
            worktree_path: wt.path.clone(),
            branch: wt.branch.clone(),
            base_branch: wt.base_branch.clone(),
        };
        match st.runner.git(ws, op).await {
            Ok(_) => {
                st.db.mark_worktree_removed(&wt.id).await?;
            }
            Err(err) => tracing::warn!(%err, session = %row.id, "cannot remove the worktree"),
        }
    }
    Ok(())
}

/// Stop the session in the runner and drop its terminals and its pending UI requests.
async fn stop_and_remove(st: &AppState, row: &db::Session) -> ApiResult<()> {
    let ws: WorkspaceId = mapping::id(&row.workspace_id)?;
    let sid: SessionId = mapping::id(&row.id)?;
    match st.runner.remove_session(ws, sid).await {
        Ok(()) => {}
        // Without a runner connection the server cannot remove the worktree either, so the
        // worktree row stays open and a later archive can finish the work.
        Err(RunnerError::Unavailable(reason)) => {
            tracing::warn!(session = %row.id, reason, "runner is not available at archive");
        }
        // The runner has no live process for this session. Nothing runs in the worktree.
        Err(RunnerError::Rejected { code, .. })
            if code == "unknown_session" || code == "not_running" => {}
        // The process may still run. Do not remove its working directory.
        Err(err) => return Err(err.into()),
    }
    st.terminals.session_gone(&st.hub, sid);
    // Executors drop their checkout of the session (WI-088).
    st.queue_checkout_removals(&row.id).await;
    for request_id in st.hub.take_session_pending_ui(sid) {
        st.hub.publish(
            ws,
            &[Topic::Session(sid)],
            &ServerMsg::UiResolved {
                session_id: sid,
                request_id,
            },
        );
    }
    Ok(())
}

/// Query of `DELETE /sessions/{s}`.
#[derive(Debug, Default, serde::Deserialize)]
pub struct DeleteQuery {
    /// An instance admin deletes a private session of another user (design v10 section 2.2).
    #[serde(default)]
    force: bool,
}

/// `DELETE` removes the row of an archived session.
///
/// An instance admin who is not the owner can delete a private session with `?force=true`,
/// for example after a user left. The server archives the session first. The admin cannot
/// see or change the session in any other way. Without `force`, or for another user, the
/// session is "not found".
pub async fn delete(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path(sid): Path<SessionId>,
    Query(q): Query<DeleteQuery>,
) -> ApiResult<Json<Empty>> {
    let (row, _) = st
        .session_access_any(&user, &sid.to_string(), Action::UseSessions, true)
        .await?;
    let forced = !row.visible_to(&user.user_id);
    if forced && !(q.force && user.is_admin) {
        return Err(ApiErr::not_found("session"));
    }
    let row = if forced && row.archived_at.is_none() {
        // The owner cannot archive it now. The cleanup is the one of an archive.
        archive(&st, &row).await?
    } else {
        row
    };
    if row.archived_at.is_none() {
        return Err(ApiErr::conflict("archive the session before you delete it"));
    }
    // The same locks as the archive and the restore (the parent first): a restore must not
    // make a worktree for a row that goes away.
    let _parent_guard = match &row.parent_session_id {
        Some(parent_id) => Some(st.parent_lock(parent_id).lock_owned().await),
        None => None,
    };
    let lock = st.parent_lock(&row.id);
    let _guard = lock.lock().await;
    let Some(row) = st.db.get_session(&row.id).await? else {
        return Ok(Json(Empty {}));
    };
    if row.archived_at.is_none() {
        return Err(ApiErr::conflict("archive the session before you delete it"));
    }
    // The archive removed the session in the runner. Try again in case the runner was not
    // reachable then. A failure is not an error: the row goes away anyway.
    // (A chat does this strictly in `delete_chat_dir`.)
    let is_chat = row.project_id.is_none() && row.parent_session_id.is_none();
    if !is_chat {
        remove_in_runner_best_effort(&st, &row).await;
        // The rows of the children go with the parent (a cascade of the database). Their
        // processes are gone already after the archive. Try again for each of them too.
        for child in children_of(&st, &row).await? {
            remove_in_runner_best_effort(&st, &child).await;
        }
    }
    // A chat owns a directory that its delegates share. Stop the children in the runner, then
    // remove the directory, then the rows (the children go with their parent). A failure
    // keeps the row, so the user can delete again.
    if is_chat {
        delete_chat_dir(&st, &row).await?;
    }
    st.db.delete_session(&row.id).await?;
    // The delete needs an archived row, and an archived child is not in `child_count`.
    Ok(Json(Empty {}))
}

/// All children of a session (delegates and side chats), archived or not.
async fn children_of(st: &AppState, row: &db::Session) -> ApiResult<Vec<db::Session>> {
    let mut out = Vec::new();
    for archived in [None, Some(true)] {
        out.extend(
            st.db
                .list_sessions(SessionFilter {
                    delegates: db::DelegateFilter::Of(row.id.clone()),
                    archived,
                    ..Default::default()
                })
                .await?,
        );
    }
    Ok(out)
}

/// Remove a session in the runner. A failure is only logged.
async fn remove_in_runner_best_effort(st: &AppState, row: &db::Session) {
    // A checkout that an executor still holds goes too (a retry of the archive).
    st.queue_checkout_removals(&row.id).await;
    if let (Ok(ws), Ok(sid)) = (
        mapping::id::<WorkspaceId>(&row.workspace_id),
        mapping::id::<SessionId>(&row.id),
    ) && let Err(err) = st.runner.remove_session(ws, sid).await
    {
        tracing::debug!(%err, session = %row.id, "cannot remove the session in the runner");
    }
}

/// Remove the runner state of a chat and of its children (live and archived), then its
/// directory. A failure stops the delete (the row stays), so no process keeps a directory
/// that goes away. Only an answer "the runner does not know this session" counts as done.
async fn delete_chat_dir(st: &AppState, row: &db::Session) -> ApiResult<()> {
    let ws: WorkspaceId = mapping::id(&row.workspace_id)?;
    let mut ids = vec![row.id.clone()];
    ids.extend(children_of(st, row).await?.into_iter().map(|c| c.id));
    for id in ids {
        let sid: SessionId = mapping::id(&id)?;
        match st.runner.remove_session(ws, sid).await {
            Ok(()) => {}
            Err(RunnerError::Rejected { code, .. })
                if code == "unknown_session" || code == "not_running" => {}
            Err(err) => return Err(err.into()),
        }
    }
    let Some(slug) = chat_slug(st, &row.cwd) else {
        tracing::warn!(session = %row.id, cwd = %row.cwd, "the chat cwd is not a chat directory");
        return Ok(());
    };
    st.runner
        .chat_dir(ws, perry_protocol::runner::ChatDirOp::Remove { slug })
        .await?;
    Ok(())
}
