//! Projects.

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use perry_protocol::rest::*;
use perry_protocol::runner::{GitOp, GitResult};
use perry_protocol::{self as p, ProjectId, WorkspaceId};

use super::error::{ApiErr, ApiResult};
use super::extract::{Auth, Body, Path, Query};
use super::mapping::{self, FALLBACK_BRANCH};
use super::state::AppState;
use super::{validate_ref, validate_slug};
use crate::db::{Action, NewProject, UpdateProject};

pub async fn list(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path(ws): Path<WorkspaceId>,
) -> ApiResult<Json<List<p::Project>>> {
    let ws_id = ws.to_string();
    st.authorize(&user, &ws_id, Action::View).await?;
    let rows = st.db.list_projects(&ws_id, false).await?;
    let items = rows
        .iter()
        .map(mapping::project)
        .collect::<Result<_, _>>()?;
    Ok(Json(List { items }))
}

pub async fn create(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path(ws): Path<WorkspaceId>,
    Body(req): Body<CreateProjectRequest>,
) -> ApiResult<(StatusCode, Json<p::Project>)> {
    let ws_id = ws.to_string();
    st.authorize_write(&user, &ws_id, Action::ManageProjects)
        .await?;
    validate_slug(&req.slug)?;
    if req.name.trim().is_empty() {
        return Err(ApiErr::bad_request("name must not be empty"));
    }
    if let Some(url) = &req.git_url {
        validate_ref("git_url", url)?;
    }
    if let Some(branch) = &req.default_branch {
        validate_ref("default_branch", branch)?;
    }
    if st
        .db
        .get_project_by_slug(&ws_id, &req.slug)
        .await?
        .is_some()
    {
        return Err(ApiErr::conflict("a project with this slug exists"));
    }
    let path = format!("{}/projects/{}", st.ws_root, req.slug);
    let default_branch = match &req.git_url {
        Some(url) => {
            let op = GitOp::Clone {
                url: url.clone(),
                path: path.clone(),
                branch: req.default_branch.clone(),
            };
            match st.runner.git(ws, op).await? {
                GitResult::Clone { default_branch } => default_branch,
                other => return Err(ApiErr::internal(format!("unexpected git result {other:?}"))),
            }
        }
        None => {
            let branch = req
                .default_branch
                .clone()
                .unwrap_or_else(|| FALLBACK_BRANCH.to_owned());
            let op = GitOp::Init {
                path: path.clone(),
                default_branch: branch.clone(),
            };
            st.runner.git(ws, op).await?;
            branch
        }
    };
    let row = st
        .db
        .create_project(NewProject {
            workspace_id: ws_id,
            slug: req.slug,
            name: req.name,
            git_url: req.git_url,
            default_branch: Some(default_branch),
            path,
        })
        .await?;
    Ok((StatusCode::CREATED, Json(mapping::project(&row)?)))
}

pub async fn get(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path(pid): Path<ProjectId>,
) -> ApiResult<Json<p::Project>> {
    let (row, _) = st
        .project_access(&user, &pid.to_string(), Action::View, false)
        .await?;
    Ok(Json(mapping::project(&row)?))
}

pub async fn update(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path(pid): Path<ProjectId>,
    Body(req): Body<UpdateProjectRequest>,
) -> ApiResult<Json<p::Project>> {
    let id = pid.to_string();
    let (mut row, _) = st
        .project_access(&user, &id, Action::ManageProjects, true)
        .await?;
    if req.name.as_deref().is_some_and(|n| n.trim().is_empty()) {
        return Err(ApiErr::bad_request("name must not be empty"));
    }
    if let Some(branch) = &req.default_branch {
        validate_ref("default_branch", branch)?;
    }
    if req.name.is_some() || req.default_branch.is_some() {
        row = st
            .db
            .update_project(
                &id,
                UpdateProject {
                    name: req.name,
                    default_branch: req.default_branch.map(Some),
                    ..Default::default()
                },
            )
            .await?;
    }
    match req.archived {
        Some(true) => row = st.db.archive_project(&id).await?,
        Some(false) => row = st.db.unarchive_project(&id).await?,
        None => {}
    }
    Ok(Json(mapping::project(&row)?))
}

/// `DELETE` archives the project. The files stay in the runner.
pub async fn delete(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path(pid): Path<ProjectId>,
) -> ApiResult<Json<Empty>> {
    let id = pid.to_string();
    st.project_access(&user, &id, Action::ManageProjects, true)
        .await?;
    st.db.archive_project(&id).await?;
    Ok(Json(Empty {}))
}

/// The most branches that `GET /projects/{p}/branches` answers with.
const BRANCH_LIMIT: u32 = 50;

/// `GET /projects/{p}/branches?q=&limit=` lists the local and remote-tracking branches of the
/// project repository, for the base branch input.
pub async fn branches(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path(pid): Path<ProjectId>,
    Query(q): Query<BranchesQuery>,
) -> ApiResult<Json<List<BranchItem>>> {
    let (row, ws) = st
        .project_access(&user, &pid.to_string(), Action::View, false)
        .await?;
    let ws_id: WorkspaceId = ws
        .id
        .parse()
        .map_err(|_| ApiErr::internal("bad workspace id"))?;
    let op = GitOp::ListBranches {
        repo_path: row.path.clone(),
        query: q.q.filter(|t| !t.is_empty()),
        limit: q.limit.unwrap_or(BRANCH_LIMIT).clamp(1, BRANCH_LIMIT),
    };
    match st.runner.git(ws_id, op).await? {
        GitResult::Branches { items } => Ok(Json(List { items })),
        other => Err(ApiErr::internal(format!("unexpected git result {other:?}"))),
    }
}

/// `POST /projects/{p}/initial-commit` makes the empty first commit of a project
/// that has no commit. It repairs a project that gets `base_not_commit`.
pub async fn initial_commit(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path(pid): Path<ProjectId>,
) -> ApiResult<Json<InitialCommitResponse>> {
    let (row, ws) = st
        .project_access(&user, &pid.to_string(), Action::ManageProjects, true)
        .await?;
    let ws_id: WorkspaceId = ws
        .id
        .parse()
        .map_err(|_| ApiErr::internal("bad workspace id"))?;
    let op = GitOp::InitialCommit {
        repo_path: row.path.clone(),
    };
    match st.runner.git(ws_id, op).await? {
        GitResult::InitialCommit { created } => Ok(Json(InitialCommitResponse { created })),
        other => Err(ApiErr::internal(format!("unexpected git result {other:?}"))),
    }
}
