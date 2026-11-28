//! Pure scheduling logic for Perry workspace schedules (design section 12).
//!
//! This crate has no database and no network code. It has four parts:
//!
//! - [`schedule`]: a validated cron rule with a time zone, and `next_run_after`.
//! - [`decision`]: the pure function that applies the `overlap` and `catch_up` rules.
//! - [`clock`]: the [`Clock`] trait, so tests control time.
//! - [`driver`]: the [`ScheduleStore`] and [`RunLauncher`] traits and the [`tick`] function.

pub mod clock;
pub mod decision;
pub mod driver;
pub mod error;
pub mod schedule;

pub use clock::{Clock, ManualClock, SystemClock};
pub use decision::{CatchUp, DEFAULT_GRACE, Decision, Overlap, PlannedRun, ScheduleState, decide};
pub use driver::{
    ClaimedRun, CommitOutcome, DueSchedule, LaunchFailure, RunLauncher, ScheduleStore, TickReport,
    tick,
};
pub use error::Error;
pub use schedule::Schedule;
