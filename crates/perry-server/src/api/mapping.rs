//! Mapping of `db` rows to `perry-protocol` types, and back for the enums.

use std::str::FromStr;

use perry_protocol as p;

use super::error::{ApiErr, ApiResult};
use crate::db as d;

/// Parse an ID from a database row. A bad value is a server error.
pub fn id<T: FromStr>(text: &str) -> ApiResult<T> {
    text.parse()
        .map_err(|_| ApiErr::internal(format!("stored value `{text}` is not a valid ID")))
}

macro_rules! enum_map {
    ($to_p:ident, $to_d:ident, $d:ty, $p:ty, [$($dv:ident <=> $pv:ident),+ $(,)?]) => {
        #[allow(dead_code)]
        pub fn $to_p(value: $d) -> $p {
            match value { $(<$d>::$dv => <$p>::$pv),+ }
        }
        #[allow(dead_code)]
        pub fn $to_d(value: $p) -> $d {
            match value { $(<$p>::$pv => <$d>::$dv),+ }
        }
    };
}

enum_map!(role, role_to_db, d::Role, p::Role, [Owner <=> Owner, Editor <=> Editor, Viewer <=> Viewer]);
enum_map!(
    status, status_to_db, d::SessionStatus, p::SessionStatus,
    [Idle <=> Idle, Running <=> Running, WaitingUi <=> WaitingUi, Error <=> Error, Stopped <=> Stopped]
);
enum_map!(trigger, trigger_to_db, d::SessionTrigger, p::SessionTrigger, [Manual <=> Manual, Schedule <=> Schedule, Delegate <=> Delegate, SideChat <=> SideChat]);
enum_map!(prompt_kind, prompt_kind_to_db, d::PromptKind, p::PromptBehavior, [Prompt <=> Prompt, Steer <=> Steer, FollowUp <=> FollowUp]);
enum_map!(
    worktree_mode, worktree_mode_to_db, d::WorktreeMode, p::WorktreeMode,
    [FreshWorktree <=> FreshWorktree, FixedBranch <=> FixedBranch, Checkout <=> Checkout]
);
enum_map!(overlap, overlap_to_db, d::Overlap, p::OverlapPolicy, [Skip <=> Skip, Queue <=> Queue, Parallel <=> Parallel]);
enum_map!(catch_up, catch_up_to_db, d::CatchUp, p::CatchUpPolicy, [Skip <=> Skip, RunOnce <=> RunOnce]);

/// Map the free text `runner_state`. The database default `none` and unknown values show as `stopped`.
pub fn runner_state(text: &str) -> p::RunnerState {
    match text {
        "starting" => p::RunnerState::Starting,
        "running" => p::RunnerState::Running,
        "error" => p::RunnerState::Error,
        _ => p::RunnerState::Stopped,
    }
}

pub fn user(row: &d::User) -> ApiResult<p::User> {
    Ok(p::User {
        id: id(&row.id)?,
        email: row.email.clone(),
        display_name: row.display_name.clone(),
        is_admin: row.is_admin,
        created_at: row.created_at.clone(),
        last_seen_at: Some(row.last_seen_at.clone()),
    })
}

pub fn workspace(row: &d::Workspace, my_role: Option<d::Role>) -> ApiResult<p::Workspace> {
    Ok(p::Workspace {
        id: id(&row.id)?,
        slug: row.slug.clone(),
        name: row.name.clone(),
        owner_id: id(&row.owner_id)?,
        runner_state: runner_state(&row.runner_state),
        runner_image: row.runner_image.clone(),
        image_override: row.image_override.clone(),
        cpus_override: row.cpus_override.map(|c| c.to_string()),
        memory_override: row.memory_override.clone(),
        created_at: row.created_at.clone(),
        archived_at: row.archived_at.clone(),
        my_role: my_role.map(role),
        runner_image_outdated: None,
        data_place: None,
        auto_continue: row.auto_continue,
    })
}

pub fn member(row: &d::Member, user_row: &d::User) -> ApiResult<p::Member> {
    Ok(p::Member {
        workspace_id: id(&row.workspace_id)?,
        user: user(user_row)?,
        role: role(row.role),
        added_by: Some(id(&row.added_by)?),
        added_at: row.added_at.clone(),
    })
}

/// The protocol requires a default branch. Storage allows `None`. `main` is the fallback.
pub const FALLBACK_BRANCH: &str = "main";

pub fn project(row: &d::Project) -> ApiResult<p::Project> {
    Ok(p::Project {
        id: id(&row.id)?,
        workspace_id: id(&row.workspace_id)?,
        slug: row.slug.clone(),
        name: row.name.clone(),
        git_url: row.git_url.clone(),
        default_branch: row
            .default_branch
            .clone()
            .unwrap_or_else(|| FALLBACK_BRANCH.to_owned()),
        path: row.path.clone(),
        created_at: row.created_at.clone(),
        archived_at: row.archived_at.clone(),
    })
}

pub fn worktree(row: &d::Worktree) -> ApiResult<p::Worktree> {
    Ok(p::Worktree {
        id: id(&row.id)?,
        project_id: id(&row.project_id)?,
        path: row.path.clone(),
        branch: row.branch.clone(),
        base_branch: row.base_branch.clone(),
        created_at: row.created_at.clone(),
        removed_at: row.removed_at.clone(),
    })
}

pub fn session(row: &d::Session, worktree_row: Option<&d::Worktree>) -> ApiResult<p::Session> {
    Ok(p::Session {
        id: id(&row.id)?,
        workspace_id: id(&row.workspace_id)?,
        project_id: row.project_id.as_deref().map(id).transpose()?,
        pi_session_id: row.pi_session_id.clone(),
        title: row.title.clone(),
        cwd: row.cwd.clone(),
        worktree: worktree_row.map(worktree).transpose()?,
        model: row.model.clone(),
        status: status(row.status),
        trigger: trigger(row.trigger),
        schedule_run_id: row.schedule_run_id.as_deref().map(id).transpose()?,
        parent_session_id: row.parent_session_id.as_deref().map(id).transpose()?,
        created_by: Some(id(&row.created_by)?),
        private: row.private,
        created_at: row.created_at.clone(),
        last_activity_at: Some(row.last_activity_at.clone()),
        archived_at: row.archived_at.clone(),
        cost_usd: row.cost_usd,
        tokens_in: row.tokens_in.max(0) as u64,
        tokens_out: row.tokens_out.max(0) as u64,
        activity_rev: row.activity_rev.max(0) as u64,
        rev: row.rev.max(0) as u64,
        last_prompt_at: row.last_prompt_at.clone(),
        last_run_ended_at: row.last_run_ended_at.clone(),
        child_count: u64::try_from(row.child_count).unwrap_or(0),
        fork_entry_id: row.fork_entry_id.clone(),
        forked_from: row.forked_from.as_deref().map(id).transpose()?,
        links: Vec::new(),
        interruption: interruption(row),
    })
}

/// The interruption of a stopped session for the clients (`idle` too: a continue that failed
/// after the process started). `None` when the row has none.
fn interruption(row: &d::Session) -> Option<p::SessionInterruption> {
    if !matches!(
        row.status,
        d::SessionStatus::Stopped | d::SessionStatus::Idle
    ) {
        return None;
    }
    Some(p::SessionInterruption {
        at: row.interrupted_at.clone()?,
        reason: match row.interrupt_reason.as_deref() {
            Some("unknown_session") => p::InterruptReason::UnknownSession,
            Some("process_exit") => p::InterruptReason::ProcessExit,
            _ => p::InterruptReason::Restart,
        },
        waiting_ui: row.interrupted_waiting_ui,
        continue_state: match row.continue_state.as_deref() {
            Some("pending") => p::ContinueState::Pending,
            Some("sent") => p::ContinueState::Sent,
            _ => p::ContinueState::Manual,
        },
    })
}

pub fn session_marks(row: &d::SessionMarks) -> ApiResult<p::SessionMarks> {
    Ok(p::SessionMarks {
        session_id: id(&row.session_id)?,
        settled_rev: row.settled_rev.map(|v| v.max(0) as u64),
        settled_at: row.settled_at.clone(),
        unsettled_at: row.unsettled_at.clone(),
        seen_rev: row.seen_rev.map(|v| v.max(0) as u64),
        version: row.version.max(0) as u64,
    })
}

pub fn schedule(row: &d::Schedule) -> ApiResult<p::Schedule> {
    Ok(p::Schedule {
        id: id(&row.id)?,
        workspace_id: id(&row.workspace_id)?,
        project_id: row.project_id.as_deref().map(id).transpose()?,
        name: row.name.clone(),
        cron: row.cron.clone(),
        timezone: row.timezone.clone(),
        prompt: row.prompt.clone(),
        model: row.model.clone(),
        worktree_mode: worktree_mode(row.worktree_mode),
        branch: row.branch.clone(),
        overlap: overlap(row.overlap),
        catch_up: catch_up(row.catch_up),
        enabled: row.enabled,
        next_run_at: row.next_run_at.clone(),
        created_by: Some(id(&row.created_by)?),
        created_at: row.created_at.clone(),
        revision: u64::try_from(row.edit_revision).unwrap_or(0),
        private: row.private,
    })
}

pub fn schedule_run(row: &d::ScheduleRun) -> ApiResult<p::ScheduleRun> {
    Ok(p::ScheduleRun {
        id: id(&row.id)?,
        schedule_id: id(&row.schedule_id)?,
        session_id: row.session_id.as_deref().map(id).transpose()?,
        planned_at: row.planned_at.clone(),
        started_at: row.started_at.clone(),
        finished_at: row.finished_at.clone(),
        outcome: row.outcome.clone(),
    })
}
