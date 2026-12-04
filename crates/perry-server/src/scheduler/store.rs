//! `ScheduleStore` on SQLite.

use chrono::{DateTime, Utc};
use perry_scheduler::{
    CatchUp, ClaimedRun, CommitOutcome, Decision, DueSchedule, Overlap, Schedule, ScheduleState,
    ScheduleStore,
};

use super::publish_run;
use crate::api::AppState;
use crate::db::{self, SchedulePlanCommit};

/// A store error.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("database error: {0}")]
    Db(#[from] db::DbError),
}

/// The SQLite implementation of [`ScheduleStore`].
#[derive(Clone)]
pub struct SqliteStore {
    state: AppState,
}

impl SqliteStore {
    pub fn new(state: AppState) -> Self {
        Self { state }
    }
}

fn parse_time(text: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(text)
        .ok()
        .map(|t| t.with_timezone(&Utc))
}

/// Convert a stored row. Returns `None` (with a log) for a row that no longer validates.
fn due_schedule(row: &db::Schedule, open_runs: i64) -> Option<DueSchedule> {
    let overlap = match row.overlap {
        db::Overlap::Skip => Overlap::Skip,
        db::Overlap::Queue => Overlap::Queue,
        db::Overlap::Parallel => Overlap::Parallel,
    };
    let catch_up = match row.catch_up {
        db::CatchUp::Skip => CatchUp::Skip,
        db::CatchUp::RunOnce => CatchUp::RunOnce,
    };
    let schedule = match Schedule::new(
        &row.id,
        &row.cron,
        &row.timezone,
        overlap,
        catch_up,
        row.enabled,
    ) {
        Ok(schedule) => schedule,
        Err(error) => {
            tracing::warn!(schedule = %row.id, %error, "skipping a schedule that is not valid");
            return None;
        }
    };
    let parse = |field: &str, value: &Option<String>| match value {
        None => Ok(None),
        Some(text) => parse_time(text).map(Some).ok_or_else(|| {
            tracing::warn!(schedule = %row.id, field, "skipping a schedule with a bad time");
        }),
    };
    let next_run_at = parse("next_run_at", &row.next_run_at).ok()?;
    let queued = parse("queued_at", &row.queued_at).ok()?;
    Some(DueSchedule {
        schedule,
        state: ScheduleState {
            next_run_at,
            queued,
            open_runs: usize::try_from(open_runs).unwrap_or(0),
            revision: u64::try_from(row.revision).unwrap_or(0),
        },
    })
}

impl ScheduleStore for SqliteStore {
    type Error = super::StoreError;

    async fn list_due(&self, now: DateTime<Utc>) -> Result<Vec<DueSchedule>, Self::Error> {
        let rows = self
            .state
            .db
            .list_due_schedules(&db::format_time(now))
            .await?;
        Ok(rows
            .iter()
            .filter_map(|(row, open)| due_schedule(row, *open))
            .collect())
    }

    async fn commit(
        &self,
        schedule_id: &str,
        expected: ScheduleState,
        decision: &Decision,
    ) -> Result<CommitOutcome, Self::Error> {
        let fmt = |t: &DateTime<Utc>| db::format_time(*t);
        let commit = SchedulePlanCommit {
            claimed_by: super::process_token().to_owned(),
            expected_revision: i64::try_from(expected.revision).unwrap_or(i64::MAX),
            expected_next_run_at: expected.next_run_at.as_ref().map(fmt),
            expected_queued_at: expected.queued.as_ref().map(fmt),
            expected_open_runs: i64::try_from(expected.open_runs).unwrap_or(i64::MAX),
            new_next_run_at: decision.next_run_at.as_ref().map(fmt),
            new_queued_at: decision.queued.as_ref().map(fmt),
            starts: decision.starts.iter().map(|s| fmt(&s.planned_at)).collect(),
            skipped: decision.skipped.iter().map(fmt).collect(),
        };
        let Some(done) = self
            .state
            .db
            .commit_schedule_plan(schedule_id, commit)
            .await?
        else {
            return Ok(CommitOutcome::Conflict);
        };
        // The claims are committed. A failure below must not hide them from the driver.
        // The driver would not launch or fail them, and they would block later runs.
        match self.state.db.get_schedule(schedule_id).await {
            Ok(Some(schedule)) => {
                for run in done.skipped.iter().chain(&done.started) {
                    publish_run(&self.state, &schedule.workspace_id, run).await;
                }
            }
            Ok(None) => {}
            Err(error) => tracing::warn!(%error, "cannot publish schedule runs"),
        }
        let claims = done
            .started
            .iter()
            .filter_map(|run| {
                parse_time(&run.planned_at).map(|planned_at| ClaimedRun {
                    run_id: run.id.clone(),
                    planned_at,
                })
            })
            .collect();
        Ok(CommitOutcome::Applied(claims))
    }

    async fn record_launch_failure(&self, run_id: &str, message: &str) -> Result<(), Self::Error> {
        tracing::warn!(run = run_id, message, "recording a failed launch");
        if let Some(run) = self.state.db.get_schedule_run(run_id).await?
            && let Some(schedule) = self.state.db.get_schedule(&run.schedule_id).await?
        {
            super::runs::finish(&self.state, &schedule.workspace_id, run_id, "failed").await;
        }
        Ok(())
    }
}
