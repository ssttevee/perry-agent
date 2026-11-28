//! The server-facing traits and the `tick` driver.
//!
//! The server implements [`ScheduleStore`] (SQLite) and [`RunLauncher`] (runner API).
//! Both traits return futures that are `Send`. The crate does not need an async runtime.
//!
//! # Flow of one tick
//!
//! 1. Read the clock once.
//! 2. `store.list_due(now)` returns the enabled schedules that have work.
//! 3. For each schedule, [`decide`] gives a [`Decision`].
//! 4. `store.commit(...)` applies the decision in one atomic step. It creates the run rows
//!    ("claims"), sets `next_run_at` and the queue, and records skipped runs.
//!    The store checks that the stored state still equals the state that the tick read.
//!    If not, it returns [`CommitOutcome::Conflict`] and the tick ignores the schedule.
//! 5. `launcher.launch(...)` starts a session for each claimed run.
//!    If it fails, the tick calls `store.record_launch_failure(...)`.
//!
//! The tick does not retry a failed launch. A crash between step 4 and step 5 leaves a
//! claimed run without a session, and that run counts as open. The server must close such
//! runs at startup (see the follow-ups of work item WI-006).

use std::future::Future;

use chrono::{DateTime, Duration, Utc};

use crate::clock::Clock;
use crate::decision::{Decision, ScheduleState, decide};
use crate::schedule::Schedule;

/// A schedule that needs a decision.
#[derive(Debug, Clone)]
pub struct DueSchedule {
    /// The schedule.
    pub schedule: Schedule,
    /// Its stored state.
    pub state: ScheduleState,
}

/// A run that the store created and the launcher must start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaimedRun {
    /// The `schedule_runs` ID.
    pub run_id: String,
    /// The planned time.
    pub planned_at: DateTime<Utc>,
}

/// The result of `ScheduleStore::commit`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommitOutcome {
    /// The store applied the decision. It returns one claim for each entry of `starts`.
    Applied(Vec<ClaimedRun>),
    /// The stored state changed after the read. The store applied nothing.
    Conflict,
}

/// Persistence for schedules and runs.
pub trait ScheduleStore: Send + Sync {
    /// The store error type.
    type Error: std::error::Error + Send + Sync + 'static;

    /// Return the enabled schedules where `next_run_at` is `NULL` or at most `now`,
    /// and the enabled schedules that have a queued run.
    /// Return the disabled schedules that still have a `next_run_at` or a queued run.
    fn list_due(
        &self,
        now: DateTime<Utc>,
    ) -> impl Future<Output = Result<Vec<DueSchedule>, Self::Error>> + Send;

    /// Apply a decision in one transaction.
    ///
    /// `expected` is the state that `list_due` returned. Compare all its fields, including
    /// `revision`, with the stored state. Bump `revision` in the same transaction.
    fn commit(
        &self,
        schedule_id: &str,
        expected: ScheduleState,
        decision: &Decision,
    ) -> impl Future<Output = Result<CommitOutcome, Self::Error>> + Send;

    /// Record that a claimed run could not start.
    fn record_launch_failure(
        &self,
        run_id: &str,
        message: &str,
    ) -> impl Future<Output = Result<(), Self::Error>> + Send;
}

/// Starts a session for a claimed run.
pub trait RunLauncher: Send + Sync {
    /// The launcher error type.
    type Error: std::error::Error + Send + Sync + 'static;

    /// Start a session with `trigger = schedule` and send the prompt.
    fn launch(
        &self,
        schedule_id: &str,
        run: &ClaimedRun,
    ) -> impl Future<Output = Result<(), Self::Error>> + Send;
}

/// A launch that failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchFailure {
    /// The schedule ID.
    pub schedule_id: String,
    /// The run ID.
    pub run_id: String,
    /// The error text.
    pub message: String,
}

/// A summary of one tick.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TickReport {
    /// The number of schedules that the tick looked at.
    pub examined: usize,
    /// The number of runs that started.
    pub started: usize,
    /// The number of runs dropped by `overlap = skip`.
    pub skipped: usize,
    /// The number of schedules ignored because the stored state changed.
    pub conflicts: usize,
    /// Launches that failed.
    pub launch_failures: Vec<LaunchFailure>,
    /// Schedules where the store failed. The text is for logs.
    pub store_errors: Vec<(String, String)>,
}

/// Run one scheduler tick.
///
/// Returns `Err` only when `list_due` fails. A failure for one schedule goes into the report
/// and does not stop the other schedules.
pub async fn tick<S, L>(
    clock: &dyn Clock,
    store: &S,
    launcher: &L,
    grace: Duration,
) -> Result<TickReport, S::Error>
where
    S: ScheduleStore,
    L: RunLauncher,
{
    let now = clock.now();
    let due = store.list_due(now).await?;
    let mut report = TickReport {
        examined: due.len(),
        ..TickReport::default()
    };
    for item in due {
        let id = item.schedule.id().to_owned();
        let decision = decide(&item.schedule, now, item.state, grace);
        let claims = match store.commit(&id, item.state, &decision).await {
            Ok(CommitOutcome::Applied(claims)) => claims,
            Ok(CommitOutcome::Conflict) => {
                report.conflicts += 1;
                continue;
            }
            Err(e) => {
                report.store_errors.push((id, e.to_string()));
                continue;
            }
        };
        report.skipped += decision.skipped.len();
        for claim in claims {
            match launcher.launch(&id, &claim).await {
                Ok(()) => report.started += 1,
                Err(e) => {
                    let message = e.to_string();
                    if let Err(se) = store.record_launch_failure(&claim.run_id, &message).await {
                        report.store_errors.push((id.clone(), se.to_string()));
                    }
                    report.launch_failures.push(LaunchFailure {
                        schedule_id: id.clone(),
                        run_id: claim.run_id,
                        message,
                    });
                }
            }
        }
    }
    Ok(report)
}
