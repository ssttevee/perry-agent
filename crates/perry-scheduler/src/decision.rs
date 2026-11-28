//! The decision function. It applies the `overlap` and `catch_up` rules.
//!
//! The function has no side effects and no loops over missed times. Its cost does not
//! depend on the length of an outage.
//!
//! # Rules
//!
//! - A schedule is *due* when `next_run_at <= now`.
//! - An occurrence is *on time* when it is at most `grace` before `now`. The server ticks
//!   every 15 seconds, so a small delay is normal and not a missed run.
//! - `catch_up = skip`: the schedule starts at most one run per tick. It uses the first
//!   on-time occurrence. It discards older occurrences.
//! - `catch_up = run_once`: the schedule starts one run for all due occurrences.
//!   The run uses the earliest due time as `planned_at`.
//! - After a decision, `next_run_at` is the first occurrence strictly after `now`.
//! - `overlap = parallel`: always start the run.
//! - `overlap = skip`: if a run is open, drop the candidate and report it in `skipped`.
//! - `overlap = queue`: if a run is open, keep the candidate in `queued`. The queue holds
//!   one entry. A newer candidate joins the older entry (`coalesced`). The queued run starts
//!   on the first decision that sees no open run, even when nothing is due.
//! - A disabled schedule starts nothing. The decision clears `next_run_at` and `queued`.
//!   When the schedule is enabled again, a `None` `next_run_at` starts a new plan from `now`.

use chrono::{DateTime, Duration, Utc};

use crate::schedule::Schedule;

/// The default window for an on-time occurrence.
pub const DEFAULT_GRACE: Duration = Duration::seconds(60);

/// What to do when a run is still open at the next due time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Overlap {
    /// Do not start a new run.
    Skip,
    /// Start the new run after the open runs end.
    Queue,
    /// Start the new run now.
    Parallel,
}

/// What to do for runs that were due while the server was down.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CatchUp {
    /// Discard the missed runs.
    Skip,
    /// Start one run for all missed runs.
    RunOnce,
}

/// The stored state of a schedule.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ScheduleState {
    /// The next planned time. `None` for a new schedule.
    pub next_run_at: Option<DateTime<Utc>>,
    /// The planned time of the queued run, if one waits (`overlap = queue`).
    pub queued: Option<DateTime<Utc>>,
    /// The number of runs that have not finished.
    pub open_runs: usize,
    /// A counter that the store increases on every schedule edit (cron, time zone, policies,
    /// enabled flag) and on every commit. The store compares it in `commit`, so an edit
    /// between `list_due` and `commit` gives a conflict.
    pub revision: u64,
}

/// A run to start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlannedRun {
    /// The planned time of the run.
    pub planned_at: DateTime<Utc>,
}

/// The result of [`decide`]. The store applies it in one atomic step.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Decision {
    /// Runs to start now, oldest first.
    pub starts: Vec<PlannedRun>,
    /// Planned times dropped by `overlap = skip` (the store records outcome `skipped`).
    pub skipped: Vec<DateTime<Utc>>,
    /// Planned times merged into an older queue entry, or dropped by a disabled schedule.
    pub coalesced: Vec<DateTime<Utc>>,
    /// The queued run after this decision.
    pub queued: Option<DateTime<Utc>>,
    /// The new `next_run_at`. `None` means the schedule has no plan.
    pub next_run_at: Option<DateTime<Utc>>,
}

/// Decide what to do for one schedule.
pub fn decide(
    schedule: &Schedule,
    now: DateTime<Utc>,
    state: ScheduleState,
    grace: Duration,
) -> Decision {
    if !schedule.enabled {
        return Decision {
            coalesced: state.queued.into_iter().collect(),
            ..Decision::default()
        };
    }

    let (candidate, next_run_at) = match state.next_run_at {
        // New or re-enabled schedule: plan from now. Nothing is missed.
        None => (None, schedule.next_run_after(now)),
        Some(due) if due <= now => (
            candidate(schedule, now, due, grace),
            schedule.next_run_after(now),
        ),
        Some(due) => (None, Some(due)),
    };

    // The queued run is older than the new candidate. Keep the order.
    let candidates: Vec<DateTime<Utc>> = state.queued.into_iter().chain(candidate).collect();
    let mut decision = Decision {
        next_run_at,
        ..Decision::default()
    };
    let Some((&first, rest)) = candidates.split_first() else {
        return decision;
    };
    let idle = state.open_runs == 0;
    match schedule.overlap {
        Overlap::Parallel => {
            decision.starts = candidates
                .iter()
                .map(|&planned_at| PlannedRun { planned_at })
                .collect();
        }
        Overlap::Skip => {
            if idle {
                decision.starts.push(PlannedRun { planned_at: first });
                decision.skipped.extend_from_slice(rest);
            } else {
                decision.skipped = candidates;
            }
        }
        Overlap::Queue => {
            if idle {
                decision.starts.push(PlannedRun { planned_at: first });
                decision.queued = rest.first().copied();
                decision.coalesced.extend(rest.iter().skip(1));
            } else {
                decision.queued = Some(first);
                decision.coalesced.extend_from_slice(rest);
            }
        }
    }
    decision
}

/// Choose the planned time of the run for this tick, if any.
fn candidate(
    schedule: &Schedule,
    now: DateTime<Utc>,
    due: DateTime<Utc>,
    grace: Duration,
) -> Option<DateTime<Utc>> {
    match schedule.catch_up {
        CatchUp::RunOnce => Some(due),
        CatchUp::Skip => {
            let window_start = now - grace;
            if due >= window_start {
                // The stored time is on time. Trust it. A new cron lookup can give a
                // different answer for a DST gap time (the stored time is already shifted).
                Some(due)
            } else {
                // The first occurrence in [now - grace, now]. One cron lookup.
                schedule
                    .next_run_at_or_after(window_start)
                    .filter(|t| *t <= now)
            }
        }
    }
}
