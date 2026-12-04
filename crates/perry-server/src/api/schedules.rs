//! Schedules: create, read, update, delete and list runs.
//!
//! The server validates the cron text and the time zone with `perry-scheduler`, and sets
//! `next_run_at`. The scheduler (`crate::scheduler`) runs the due schedules.

use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use chrono::{DateTime, Utc};
use perry_protocol::rest::*;
use perry_protocol::{self as p, ProjectId, ScheduleId, WorkspaceId};

use super::error::{ApiErr, ApiResult};
use super::extract::{Auth, Body, Path, if_match};
use super::mapping;
use super::state::AppState;
use crate::db::{self, Action, NewSchedule, UpdateSchedule};

fn scheduler_overlap(v: db::Overlap) -> perry_scheduler::Overlap {
    match v {
        db::Overlap::Skip => perry_scheduler::Overlap::Skip,
        db::Overlap::Queue => perry_scheduler::Overlap::Queue,
        db::Overlap::Parallel => perry_scheduler::Overlap::Parallel,
    }
}

fn scheduler_catch_up(v: db::CatchUp) -> perry_scheduler::CatchUp {
    match v {
        db::CatchUp::Skip => perry_scheduler::CatchUp::Skip,
        db::CatchUp::RunOnce => perry_scheduler::CatchUp::RunOnce,
    }
}

/// Validate the rule and give the next run time, or `None` if the schedule is off or never fires.
fn next_run(
    id: &str,
    cron: &str,
    timezone: &str,
    overlap: db::Overlap,
    catch_up: db::CatchUp,
    enabled: bool,
) -> ApiResult<Option<String>> {
    let schedule = perry_scheduler::Schedule::new(
        id,
        cron,
        timezone,
        scheduler_overlap(overlap),
        scheduler_catch_up(catch_up),
        enabled,
    )
    .map_err(|e| ApiErr::bad_request(e.to_string()))?;
    if !enabled {
        return Ok(None);
    }
    let now: DateTime<Utc> = Utc::now();
    Ok(schedule.next_run_after(now).map(db::format_time))
}

/// The project of a schedule must exist in the same workspace.
async fn check_project(st: &AppState, workspace_id: &str, project_id: &ProjectId) -> ApiResult<()> {
    match st.db.get_project(&project_id.to_string()).await? {
        Some(project) if project.workspace_id == workspace_id => Ok(()),
        _ => Err(ApiErr::bad_request("project not found in this workspace")),
    }
}

fn check_branch_rule(mode: db::WorktreeMode, branch: Option<&str>) -> ApiResult<()> {
    if mode == db::WorktreeMode::FixedBranch && branch.is_none_or(str::is_empty) {
        return Err(ApiErr::bad_request("fixed_branch needs a branch"));
    }
    if let Some(branch) = branch {
        super::validate_ref("branch", branch)?;
        if !is_branch_name(branch) {
            return Err(ApiErr::bad_request("branch is not a valid git branch name"));
        }
    }
    Ok(())
}

/// The rules of `git check-ref-format --branch`. The runner checks the name with git again at
/// run time. This check lets a schedule edit fail at once, and not at the first run.
fn is_branch_name(name: &str) -> bool {
    let bad_char = |c: char| {
        c.is_control() || c.is_whitespace() || matches!(c, '~' | '^' | ':' | '?' | '*' | '[' | '\\')
    };
    !(name.is_empty()
        || name == "@"
        || name.starts_with(['-', '/'])
        || name.ends_with(['/', '.'])
        || name.contains("..")
        || name.contains("//")
        || name.contains("@{")
        || name.chars().any(bad_char)
        || name
            .split('/')
            .any(|part| part.starts_with('.') || part.ends_with(".lock")))
}

pub async fn list(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path(ws): Path<WorkspaceId>,
) -> ApiResult<Json<List<p::Schedule>>> {
    let ws_id = ws.to_string();
    st.authorize(&user, &ws_id, Action::View).await?;
    let rows = st
        .db
        .list_schedules(db::ScheduleFilter {
            workspace_id: Some(ws_id),
            viewer: Some(user.user_id.clone()),
            ..Default::default()
        })
        .await?;
    let items = rows
        .iter()
        .map(mapping::schedule)
        .collect::<Result<_, _>>()?;
    Ok(Json(List { items }))
}

pub async fn create(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path(ws): Path<WorkspaceId>,
    Body(req): Body<CreateScheduleRequest>,
) -> ApiResult<(StatusCode, Json<p::Schedule>)> {
    let ws_id = ws.to_string();
    st.authorize_write(&user, &ws_id, Action::ManageSchedules)
        .await?;
    if req.name.trim().is_empty() || req.prompt.trim().is_empty() {
        return Err(ApiErr::bad_request("name and prompt must not be empty"));
    }
    // v1 rule (design section 12): a schedule must have a project.
    let Some(project_id) = &req.project_id else {
        return Err(ApiErr::bad_request("a schedule needs a project_id"));
    };
    check_project(&st, &ws_id, project_id).await?;
    let mode = mapping::worktree_mode_to_db(req.worktree_mode);
    check_branch_rule(mode, req.branch.as_deref())?;
    let overlap = mapping::overlap_to_db(req.overlap);
    let catch_up = mapping::catch_up_to_db(req.catch_up);
    let next_run_at = next_run(
        "new",
        &req.cron,
        &req.timezone,
        overlap,
        catch_up,
        req.enabled,
    )?;
    let row = st
        .db
        .create_schedule(NewSchedule {
            workspace_id: ws_id,
            project_id: req.project_id.map(|p| p.to_string()),
            name: req.name,
            cron: req.cron,
            timezone: req.timezone,
            prompt: req.prompt,
            model: req.model,
            worktree_mode: mode,
            branch: req.branch,
            overlap,
            catch_up,
            enabled: req.enabled,
            next_run_at,
            created_by: user.user_id.clone(),
            private: req.private,
        })
        .await
        .map_err(|e| match e {
            // The project does not exist or belongs to another workspace.
            db::DbError::NotFound => ApiErr::bad_request("project not found in this workspace"),
            other => other.into(),
        })?;
    Ok((StatusCode::CREATED, Json(mapping::schedule(&row)?)))
}

pub async fn get(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path(id): Path<ScheduleId>,
) -> ApiResult<Json<p::Schedule>> {
    let (row, _) = st
        .schedule_access(&user, &id.to_string(), Action::View, false)
        .await?;
    Ok(Json(mapping::schedule(&row)?))
}

pub async fn update(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path(id): Path<ScheduleId>,
    headers: HeaderMap,
    Body(req): Body<UpdateScheduleRequest>,
) -> ApiResult<Json<p::Schedule>> {
    let id = id.to_string();
    let expected_revision = if_match(&headers)?;
    let (cur, _) = st
        .schedule_access(&user, &id, Action::ManageSchedules, true)
        .await?;
    // The checks below read `cur`. The update repeats the test in SQL, so no edit can come
    // between the checks and the write.
    if expected_revision.is_some_and(|r| r != cur.edit_revision) {
        return Err(db::DbError::RevisionMismatch.into());
    }
    match &req.project_id {
        Some(Some(project_id)) => check_project(&st, &cur.workspace_id, project_id).await?,
        // A schedule must keep a project (design section 12).
        Some(None) => return Err(ApiErr::bad_request("a schedule needs a project_id")),
        None => {}
    }
    let mode = req
        .worktree_mode
        .map(mapping::worktree_mode_to_db)
        .unwrap_or(cur.worktree_mode);
    let branch = match &req.branch {
        Some(new) => new.clone(),
        None => cur.branch.clone(),
    };
    check_branch_rule(mode, branch.as_deref())?;
    let cron = req.cron.clone().unwrap_or_else(|| cur.cron.clone());
    let timezone = req.timezone.clone().unwrap_or_else(|| cur.timezone.clone());
    let overlap = req
        .overlap
        .map(mapping::overlap_to_db)
        .unwrap_or(cur.overlap);
    let catch_up = req
        .catch_up
        .map(mapping::catch_up_to_db)
        .unwrap_or(cur.catch_up);
    let enabled = req.enabled.unwrap_or(cur.enabled);
    if req.name.as_deref().is_some_and(|n| n.trim().is_empty())
        || req.prompt.as_deref().is_some_and(|n| n.trim().is_empty())
    {
        return Err(ApiErr::bad_request("name and prompt must not be empty"));
    }
    // Validate the rule. Plan again only when the timing changes. A rename or a prompt edit
    // must not move a plan that is due and waits for the next tick.
    let planned = next_run(&id, &cron, &timezone, overlap, catch_up, enabled)?;
    let timing_changed = cron != cur.cron || timezone != cur.timezone || enabled != cur.enabled;
    let next_run_at = timing_changed.then_some(planned);
    let row = st
        .db
        .update_schedule(
            &id,
            UpdateSchedule {
                project_id: req
                    .project_id
                    .map(|v: Option<ProjectId>| v.map(|p| p.to_string())),
                name: req.name,
                cron: req.cron,
                timezone: req.timezone,
                prompt: req.prompt,
                model: req.model,
                worktree_mode: req.worktree_mode.map(mapping::worktree_mode_to_db),
                branch: req.branch,
                overlap: req.overlap.map(mapping::overlap_to_db),
                catch_up: req.catch_up.map(mapping::catch_up_to_db),
                enabled: req.enabled,
                next_run_at,
                expected_revision,
            },
        )
        .await
        .map_err(|e| match e {
            db::DbError::NotFound => ApiErr::not_found("schedule"),
            other => other.into(),
        })?;
    Ok(Json(mapping::schedule(&row)?))
}

pub async fn delete(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path(id): Path<ScheduleId>,
) -> ApiResult<Json<Empty>> {
    let id = id.to_string();
    st.schedule_access(&user, &id, Action::ManageSchedules, true)
        .await?;
    st.db.delete_schedule(&id).await?;
    Ok(Json(Empty {}))
}

pub async fn runs(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path(id): Path<ScheduleId>,
) -> ApiResult<Json<List<p::ScheduleRun>>> {
    let id = id.to_string();
    st.schedule_access(&user, &id, Action::View, false).await?;
    let rows = st.db.list_schedule_runs(&id, false, Some(100)).await?;
    let items = rows
        .iter()
        .map(mapping::schedule_run)
        .collect::<Result<_, _>>()?;
    Ok(Json(List { items }))
}

/// Start a run now. See [`crate::scheduler::run_now`] for the rules.
pub async fn run_now(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path(id): Path<ScheduleId>,
) -> ApiResult<Json<RunScheduleResponse>> {
    let (schedule, _) = st
        .schedule_access(&user, &id.to_string(), Action::ManageSchedules, true)
        .await?;
    let run = crate::scheduler::run_now(&st, &schedule).await?;
    Ok(Json(RunScheduleResponse {
        run: mapping::schedule_run(&run)?,
    }))
}

#[cfg(test)]
mod tests {
    use super::is_branch_name;

    #[test]
    fn branch_names_follow_the_git_rules() {
        for ok in ["main", "release/1.2", "feature/a-b_c", "v1.0", "a@b"] {
            assert!(is_branch_name(ok), "{ok}");
        }
        for bad in [
            "", "-x", "/a", "a/", "a..b", "a//b", "a b", "a~1", "a^", "a:b", "a?", "a*", "a[",
            "a\\b", "a.", "@", "a@{1}", ".hidden", "x/.y", "x.lock", "x/y.lock", "a\tb",
        ] {
            assert!(!is_branch_name(bad), "{bad:?}");
        }
    }
}
