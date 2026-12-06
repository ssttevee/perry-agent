//! Delegates (design-v2 section 7): the `create_delegate` runner request and
//! `GET /sessions/{s}/delegates`.
//!
//! Rules:
//!
//! - A runner request never runs on the reader of the runner connection. The pool runs the
//!   handler in its own task, because the handler calls `start_session` on the same runner.
//! - One lock for each parent session serializes `create_delegate` and the archive of the
//!   parent (see `sessions::archive`). The creation reads the parent again under the lock.
//! - `delegate_key` makes the request idempotent. A key that exists returns its session and
//!   does not start it again.
//! - A failure after the row insert removes the row and the process, so a retry with the same
//!   key starts again.

use async_trait::async_trait;
use axum::Json;
use axum::extract::State;
use perry_protocol::rest::List;
use perry_protocol::runner::{RunnerRequest, RunnerResponse};
use perry_protocol::{self as p, PromptBehavior, SessionId, WorkspaceId};

use super::error::{ApiErr, ApiResult};
use super::extract::{Auth, Path};
use super::mapping;
use super::runner::{RunnerRequestHandler, StartSession};
use super::sessions::send_prompt;
use super::state::AppState;
use crate::db::{
    self, Action, DelegateFilter, NewDelegateSession, SessionFilter, SessionStatus, SessionTrigger,
};

/// The most bytes of a delegate task. The runner has its own limit for the HTTP body.
const MAX_TASK_BYTES: usize = 512 * 1024;

pub async fn list(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path(sid): Path<SessionId>,
) -> ApiResult<Json<List<p::Session>>> {
    let (row, _) = st
        .session_access(&user, &sid.to_string(), Action::View, false)
        .await?;
    let rows = st
        .db
        .list_sessions(SessionFilter {
            delegates: DelegateFilter::Of(row.id.clone()),
            // Side chats are children too, but this list has the delegates only.
            trigger: Some(SessionTrigger::Delegate),
            workspace_id: Some(row.workspace_id.clone()),
            viewer: Some(user.user_id.clone()),
            // Oldest first: the order in which the parent made them.
            ..Default::default()
        })
        .await?;
    let mut items = Vec::with_capacity(rows.len());
    for row in rows.iter().rev() {
        items.push(st.session_view(row).await?);
    }
    Ok(Json(List { items }))
}

/// The input of [`create_delegate`].
pub(crate) struct DelegateParams {
    pub delegate_key: String,
    pub parent: SessionId,
    pub task: String,
    pub title: Option<String>,
    pub model: Option<String>,
}

/// Make a delegate session and start it with `task` as the prompt. Returns its id.
pub(crate) async fn create_delegate(
    st: &AppState,
    workspace: WorkspaceId,
    params: DelegateParams,
) -> ApiResult<SessionId> {
    if params.task.trim().is_empty() {
        return Err(ApiErr::bad_request("task must not be empty"));
    }
    if params.task.len() > MAX_TASK_BYTES {
        return Err(ApiErr::bad_request("task is too long"));
    }
    let parent_id = params.parent.to_string();
    let prefix = format!("{parent_id}/");
    if !params.delegate_key.starts_with(&prefix) || params.delegate_key.len() == prefix.len() {
        return Err(ApiErr::bad_request(
            "delegate_key must be <parent_session_id>/<toolCallId>",
        ));
    }
    // The runner of one workspace may only act for the sessions of that workspace.
    let parent = st
        .db
        .get_session(&parent_id)
        .await?
        .filter(|row| row.workspace_id == workspace.to_string())
        .ok_or_else(|| ApiErr::not_found("parent session"))?;

    let lock = st.parent_lock(&parent.id);
    let _guard = lock.lock().await;

    let (row, created) = st
        .db
        .create_delegate_session(NewDelegateSession {
            parent_session_id: parent.id.clone(),
            delegate_key: params.delegate_key,
            title: params.title.filter(|t| !t.trim().is_empty()),
            model: params.model.filter(|m| !m.trim().is_empty()),
        })
        .await?;
    let sid: SessionId = mapping::id(&row.id)?;
    if !created {
        return Ok(sid);
    }
    match start_delegate(st, workspace, &row, &params.task).await {
        Ok(()) => {
            if let Some(row) = st.db.get_session(&row.id).await? {
                st.publish_session_updated(&row).await;
                // `child_count` of the parent changed.
                st.publish_parent_updated(&row).await;
            }
            Ok(sid)
        }
        Err(err) => {
            rollback(st, workspace, &row).await;
            Err(err)
        }
    }
}

/// Start the process of a new delegate and send its task.
async fn start_delegate(
    st: &AppState,
    workspace: WorkspaceId,
    row: &db::Session,
    task: &str,
) -> ApiResult<()> {
    let sid: SessionId = mapping::id(&row.id)?;
    crate::ssh_keys::prepare_session(st, workspace, sid).await;
    let started = st
        .runner
        .start_session(
            workspace,
            StartSession {
                session_id: sid,
                cwd: row.cwd.clone(),
                pi_session_file: None,
                model: row.model.clone(),
                env: super::git_author::session_env(st, row).await,
                delegate: true,
                fork_from: None,
                side_chat_of: None,
            },
        )
        .await?;
    let row = st
        .db
        .update_session(
            &row.id,
            db::UpdateSession {
                pi_session_id: Some(started.pi_session_id),
                pi_session_file: Some(started.pi_session_file),
                ..Default::default()
            },
        )
        .await?;
    st.publish_session_updated(&row).await;
    send_prompt(st, &row.created_by, &row, task, PromptBehavior::Prompt, &[]).await
}

/// Remove what a failed creation made, so a retry with the same key starts again.
async fn rollback(st: &AppState, workspace: WorkspaceId, row: &db::Session) {
    if let Ok(sid) = mapping::id::<SessionId>(&row.id)
        && let Err(err) = st.runner.remove_session(workspace, sid).await
    {
        tracing::warn!(%err, session = %row.id, "cannot remove a failed delegate in the runner");
    }
    if let Err(err) = st.db.delete_session(&row.id).await {
        tracing::error!(%err, session = %row.id, "cannot roll back a delegate session");
        // The row stays. Show it as an error, so that it does not look alive.
        st.set_status(row, SessionStatus::Error).await;
    }
    st.publish_parent_updated(row).await;
}

#[async_trait]
impl RunnerRequestHandler for AppState {
    async fn handle(&self, workspace: WorkspaceId, body: RunnerRequest) -> RunnerResponse {
        match body {
            RunnerRequest::CreateDelegate {
                delegate_key,
                parent_session_id,
                task,
                title,
                model,
            } => {
                let params = DelegateParams {
                    delegate_key,
                    parent: parent_session_id,
                    task,
                    title,
                    model,
                };
                match create_delegate(self, workspace, params).await {
                    Ok(session_id) => RunnerResponse::DelegateCreated { session_id },
                    Err(err) => RunnerResponse::Error {
                        code: err.code.to_owned(),
                        message: err.message,
                    },
                }
            }
            RunnerRequest::ReadableThreads { session_id } => {
                // The session must belong to the workspace of the runner that asks.
                let row = match self.db.get_session(&session_id.to_string()).await {
                    Ok(Some(row)) if row.workspace_id == workspace.to_string() => row,
                    Ok(_) => {
                        return RunnerResponse::Error {
                            code: "not_found".into(),
                            message: "no such session".into(),
                        };
                    }
                    Err(err) => {
                        return RunnerResponse::Error {
                            code: "internal".into(),
                            message: err.to_string(),
                        };
                    }
                };
                match super::links::readable_threads(self, &row).await {
                    Ok(threads) => RunnerResponse::ReadableThreads { threads },
                    Err(err) => RunnerResponse::Error {
                        code: err.code.to_owned(),
                        message: err.message,
                    },
                }
            }
            RunnerRequest::ReadLinkedThread {
                session_id,
                thread_id,
                before,
                limit,
                max_chars_per_item,
            } => match super::linked_read::read_linked_thread(
                self,
                workspace,
                session_id,
                thread_id,
                super::linked_read::PageQuery {
                    before,
                    limit,
                    max_chars_per_item,
                },
            )
            .await
            {
                Ok(page) => RunnerResponse::LinkedThreadPage { page },
                Err(err) => super::workspace_links::error_response(err),
            },
            RunnerRequest::SearchThreads {
                session_id,
                query,
                workspace: filter,
                thread,
                limit,
            } => match super::linked_read::search_threads(
                self, workspace, session_id, query, filter, thread, limit,
            )
            .await
            {
                Ok((hits, notes)) => RunnerResponse::ThreadSearch { hits, notes },
                Err(err) => super::workspace_links::error_response(err),
            },
            RunnerRequest::ReadWorkspaceFiles {
                session_id,
                thread,
                project,
                workspace: filter,
                path,
                query,
                offset,
                limit,
            } => match super::linked_read::read_workspace_files(
                self,
                workspace,
                session_id,
                super::linked_read::FilesQuery {
                    thread,
                    project,
                    workspace: filter,
                    path,
                    query,
                    offset,
                    limit,
                },
            )
            .await
            {
                Ok(result) => RunnerResponse::WorkspaceFiles { result },
                Err(err) => super::workspace_links::error_response(err),
            },
            RunnerRequest::LinkedSessions {
                session_id,
                workspace: filter,
                limit,
            } => match super::workspace_links::linked_sessions(
                self, workspace, session_id, filter, limit,
            )
            .await
            {
                Ok(workspaces) => RunnerResponse::LinkedSessions { workspaces },
                Err(err) => super::workspace_links::error_response(err),
            },
            RunnerRequest::MessageSession {
                session_id,
                target_session_id,
                text,
                mode,
                project,
                workspace: target_workspace,
                title,
            } => match super::workspace_links::message_or_start(
                self,
                workspace,
                session_id,
                target_session_id,
                text,
                mode,
                super::workspace_links::StartParams {
                    project,
                    workspace: target_workspace,
                    title,
                },
            )
            .await
            {
                Ok((status, session)) => RunnerResponse::MessageDelivered { status, session },
                Err(err) => super::workspace_links::error_response(err),
            },
            RunnerRequest::AgentAction {
                session_id,
                tool,
                action,
                args,
            } => {
                super::agent_actions::handle(self, workspace, session_id, tool, action, args).await
            }
            RunnerRequest::SshUnlock {
                session_id,
                key_id,
                retry,
            } => super::ssh_unlock::handle(self, workspace, session_id, key_id, retry).await,
            RunnerRequest::StartUpdate { session_id, tag } => {
                super::updates::runner_start(self, workspace, session_id, tag).await
            }
            RunnerRequest::LoadImages { session_id, images } => {
                super::updates::runner_load_images(self, workspace, session_id, images).await
            }
            body @ (RunnerRequest::ListExecutors { .. }
            | RunnerRequest::ResolveExecutor { .. }
            | RunnerRequest::ExecStart { .. }) => {
                self.handle_executor_request(workspace, body).await
            }
        }
    }
}
