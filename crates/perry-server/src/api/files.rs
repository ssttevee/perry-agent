//! The Files API (design-v2 section 8.2): list and read files of a session `cwd`, and the
//! changed files with their diffs.
//!
//! All four endpoints need the `View` right. They use the `cwd` that the server stores for
//! the session and ask the runner of the workspace. The session does not need to run: the
//! runner reads the directory and runs git, and it needs no pi process.

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use perry_protocol::SessionId;
use perry_protocol::rest::*;
use perry_protocol::runner::{FsOp, FsResult};

use super::error::{ApiErr, ApiResult};
use super::extract::{Auth, Path, Query};
use super::mapping;
use super::runner::RunnerError;
use super::state::AppState;
use crate::db::Action;

/// Map the errors of the runner file system operations.
fn map_error(err: RunnerError) -> ApiErr {
    match err {
        RunnerError::Rejected { code, message } => match code.as_str() {
            "invalid_path" | "invalid_input" | "not_a_directory" | "not_a_file" => {
                ApiErr::new(StatusCode::BAD_REQUEST, "invalid_path", message)
            }
            "not_found" => ApiErr::new(StatusCode::NOT_FOUND, "not_found", message),
            "not_a_repository" => ApiErr::new(StatusCode::CONFLICT, "not_a_repository", message),
            _ => RunnerError::Rejected { code, message }.into(),
        },
        other => other.into(),
    }
}

/// Check the session access and send one operation to the runner.
async fn call(
    st: &AppState,
    user: &crate::identity::AuthenticatedUser,
    sid: SessionId,
    op: FsOp,
) -> ApiResult<FsResult> {
    let (row, workspace) = st
        .session_access(user, &sid.to_string(), Action::View, false)
        .await?;
    st.runner
        .fs(mapping::id(&workspace.id)?, row.cwd, op)
        .await
        .map_err(map_error)
}

fn unexpected() -> ApiErr {
    ApiErr::new(
        StatusCode::BAD_GATEWAY,
        "runner_error",
        "the workspace container sent an answer for another operation",
    )
}

pub async fn list(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path(sid): Path<SessionId>,
    Query(q): Query<FilesQuery>,
) -> ApiResult<Json<FilesResponse>> {
    let op = FsOp::List {
        path: q.path.unwrap_or_default(),
    };
    match call(&st, &user, sid, op).await? {
        FsResult::List { items, truncated } => Ok(Json(FilesResponse { items, truncated })),
        _ => Err(unexpected()),
    }
}

pub async fn content(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path(sid): Path<SessionId>,
    Query(q): Query<FilePathQuery>,
) -> ApiResult<Json<FileContent>> {
    match call(&st, &user, sid, FsOp::Read { path: q.path }).await? {
        FsResult::Read { content } => Ok(Json(content)),
        _ => Err(unexpected()),
    }
}

pub async fn changes(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path(sid): Path<SessionId>,
) -> ApiResult<Json<ChangesResponse>> {
    match call(&st, &user, sid, FsOp::Changes).await? {
        FsResult::Changes { items } => Ok(Json(ChangesResponse { items })),
        _ => Err(unexpected()),
    }
}

pub async fn diff(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path(sid): Path<SessionId>,
    Query(q): Query<FilePathQuery>,
) -> ApiResult<Json<FileDiff>> {
    match call(&st, &user, sid, FsOp::Diff { path: q.path }).await? {
        FsResult::Diff { diff } => Ok(Json(diff)),
        _ => Err(unexpected()),
    }
}

/// The git state of the worktree of a session: the branch, the commits ahead of and behind the
/// base branch, and the number of changed files. A session without a worktree (or with a removed
/// one) has `status: null`.
pub async fn worktree_status(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path(sid): Path<SessionId>,
) -> ApiResult<Json<WorktreeStatusResponse>> {
    let (row, workspace) = st
        .session_access(&user, &sid.to_string(), Action::View, false)
        .await?;
    let Some(worktree_id) = &row.worktree_id else {
        return Ok(Json(WorktreeStatusResponse { status: None }));
    };
    let Some(wt) = st
        .db
        .get_worktree(worktree_id)
        .await?
        .filter(|wt| wt.removed_at.is_none())
    else {
        return Ok(Json(WorktreeStatusResponse { status: None }));
    };
    let op = perry_protocol::runner::GitOp::Status {
        worktree_path: wt.path,
        base_branch: wt.base_branch,
    };
    match st
        .runner
        .git(mapping::id(&workspace.id)?, op)
        .await
        .map_err(|err| match err {
            // The user can see this: the base branch is gone, or the directory is not a worktree.
            RunnerError::Rejected { code, message }
                if code == "git_failed" || code == "base_not_commit" =>
            {
                ApiErr::new(StatusCode::CONFLICT, "status_unavailable", message)
            }
            other => other.into(),
        })? {
        perry_protocol::runner::GitResult::Status { status } => Ok(Json(WorktreeStatusResponse {
            status: Some(status),
        })),
        _ => Err(unexpected()),
    }
}
