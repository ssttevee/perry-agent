//! `RunLauncher`: start the session of a claimed run.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use perry_protocol::SessionMode;
use perry_scheduler::{ClaimedRun, Clock, RunLauncher};

use super::publish_run;
use crate::api::sessions::{NewSessionParams, create_session_core, send_prompt};
use crate::api::{ApiErr, AppState};
use crate::db::{self, UpdateScheduleRun};

/// A launch error. It keeps the API error, so `run now` can return it.
#[derive(Debug)]
pub struct LaunchError {
    pub api: ApiErr,
}

impl std::fmt::Display for LaunchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.api.code, self.api.message)
    }
}

impl std::error::Error for LaunchError {}

impl From<ApiErr> for LaunchError {
    fn from(api: ApiErr) -> Self {
        Self { api }
    }
}

impl From<db::DbError> for LaunchError {
    fn from(error: db::DbError) -> Self {
        Self { api: error.into() }
    }
}

/// The launcher that the scheduler uses.
#[derive(Clone)]
pub struct SessionLauncher {
    state: AppState,
    clock: Arc<dyn Clock>,
}

impl SessionLauncher {
    pub fn new(state: AppState, clock: Arc<dyn Clock>) -> Self {
        Self { state, clock }
    }
}

impl RunLauncher for SessionLauncher {
    type Error = LaunchError;

    async fn launch(&self, schedule_id: &str, run: &ClaimedRun) -> Result<(), LaunchError> {
        let schedule = self
            .state
            .db
            .get_schedule(schedule_id)
            .await?
            .ok_or_else(|| ApiErr::not_found("schedule"))?;
        let row = self
            .state
            .db
            .get_schedule_run(&run.run_id)
            .await?
            .ok_or_else(|| ApiErr::not_found("schedule run"))?;
        launch_run(&self.state, &schedule, &row, &*self.clock).await
    }
}

/// Create the session of a run, link it, send the prompt and mark the run as started.
///
/// Order: the run row exists (claimed), then the session is created with `schedule_run_id`,
/// then the run gets `session_id`, then the prompt goes to pi, then the run gets `started_at`
/// (read from `clock` after pi accepted the prompt).
/// On an error the function does not finish the run. The caller does that.
pub(crate) async fn launch_run(
    st: &AppState,
    schedule: &db::Schedule,
    run: &db::ScheduleRun,
    clock: &dyn Clock,
) -> Result<(), LaunchError> {
    let workspace = st
        .db
        .get_workspace(&schedule.workspace_id)
        .await?
        .ok_or_else(|| ApiErr::not_found("workspace"))?;
    if workspace.archived_at.is_some() {
        return Err(ApiErr::conflict("the workspace is archived").into());
    }
    let project_id = schedule.project_id.as_deref().ok_or_else(|| {
        ApiErr::conflict("the schedule has no project, so the run has no place to start")
    })?;
    let project = st
        .db
        .get_project(project_id)
        .await?
        .ok_or_else(|| ApiErr::not_found("project"))?;
    if project.archived_at.is_some() {
        return Err(ApiErr::conflict("the project is archived").into());
    }
    // A `fixed_branch` run holds this lock from the checkout to the end of the launch, so
    // that two runs of one project do not switch the checkout under each other.
    let mut _checkout_lock = None;
    let mode = match schedule.worktree_mode {
        db::WorktreeMode::FreshWorktree => SessionMode::Worktree,
        db::WorktreeMode::Checkout => SessionMode::Checkout,
        db::WorktreeMode::FixedBranch => {
            _checkout_lock = Some(checkout_lock(&project.id).lock_owned().await);
            checkout_fixed_branch(st, schedule, &project).await?;
            SessionMode::Checkout
        }
    };

    let session = create_session_core(
        st,
        NewSessionParams {
            project: &project,
            mode,
            base_branch: None,
            title: Some(schedule.name.clone()),
            model: schedule.model.clone(),
            trigger: db::SessionTrigger::Schedule,
            schedule_run_id: Some(run.id.clone()),
            created_by: schedule.created_by.clone(),
            client_request_id: None,
            // The runs of a private schedule are private sessions of its owner.
            private: schedule.private,
        },
    )
    .await?;

    let link = st
        .db
        .update_schedule_run(
            &run.id,
            UpdateScheduleRun {
                session_id: Some(Some(session.id.clone())),
                ..Default::default()
            },
        )
        .await;
    if let Err(error) = link {
        // The run has no session. Stop pi and remove the session, so nothing is orphaned.
        if let (Ok(ws), Ok(sid)) = (
            crate::api::mapping::id(&session.workspace_id),
            crate::api::mapping::id(&session.id),
        ) && let Err(e) = st.runner.stop_session(ws, sid).await
        {
            tracing::error!(%e, session = %session.id, "cannot stop an unlinked session");
        }
        if let Err(e) = st.db.delete_session(&session.id).await {
            tracing::error!(%e, session = %session.id, "cannot remove an unlinked session");
        }
        return Err(error.into());
    }

    send_prompt(
        st,
        &schedule.created_by,
        &session,
        &schedule.prompt,
        perry_protocol::PromptBehavior::Prompt,
        &[],
    )
    .await?;

    let started = st
        .db
        .update_schedule_run(
            &run.id,
            UpdateScheduleRun {
                started_at: Some(Some(db::format_time(clock.now()))),
                ..Default::default()
            },
        )
        .await?;
    publish_run(st, &schedule.workspace_id, &started).await;
    if let Some(row) = st.db.get_session(&session.id).await? {
        st.publish_session_updated(&row).await;
    }
    Ok(())
}

/// One lock for each project. It serializes the runs that switch the project checkout.
fn checkout_lock(project_id: &str) -> Arc<tokio::sync::Mutex<()>> {
    static LOCKS: OnceLock<Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>> = OnceLock::new();
    LOCKS
        .get_or_init(Mutex::default)
        .lock()
        .expect("checkout locks")
        .entry(project_id.to_owned())
        .or_default()
        .clone()
}

/// Check out the branch of a `fixed_branch` schedule in the project checkout.
///
/// The run fails (409) if a session that runs in the checkout is busy, because the new branch
/// would change its files. The runner refuses a dirty tree and a branch of another worktree.
async fn checkout_fixed_branch(
    st: &AppState,
    schedule: &db::Schedule,
    project: &db::Project,
) -> Result<(), LaunchError> {
    let branch = schedule
        .branch
        .as_deref()
        .filter(|b| !b.is_empty())
        .ok_or_else(|| ApiErr::conflict("the schedule has no branch for fixed_branch"))?;
    let sessions = st
        .db
        .list_sessions(db::SessionFilter {
            project_id: Some(project.id.clone()),
            ..Default::default()
        })
        .await?;
    // A session is busy if pi runs a turn, or if it belongs to a run that has not ended. The
    // status of a new session stays `idle` until the runner event arrives, so the open run
    // is the safer sign.
    let mut busy = false;
    for s in sessions
        .iter()
        .filter(|s| s.worktree_id.is_none() && s.cwd == project.path)
    {
        busy = matches!(
            s.status,
            db::SessionStatus::Running | db::SessionStatus::WaitingUi
        );
        if !busy && let Some(run_id) = &s.schedule_run_id {
            busy = st
                .db
                .get_schedule_run(run_id)
                .await?
                .is_some_and(|r| r.finished_at.is_none());
        }
        if busy {
            break;
        }
    }
    if busy {
        return Err(ApiErr::conflict(
            "a session is busy in the project checkout, so the branch cannot change",
        )
        .into());
    }
    let ws = crate::api::mapping::id(&project.workspace_id)?;
    st.runner
        .git(
            ws,
            perry_protocol::runner::GitOp::Checkout {
                repo_path: project.path.clone(),
                branch: branch.to_owned(),
            },
        )
        .await
        .map_err(ApiErr::from)?;
    Ok(())
}
