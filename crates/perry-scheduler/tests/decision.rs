use chrono::{DateTime, Duration, TimeZone, Utc};
use perry_scheduler::{
    CatchUp, DEFAULT_GRACE, Decision, Overlap, PlannedRun, Schedule, ScheduleState, decide,
};

fn utc(d: u32, h: u32, mi: u32, s: u32) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 6, d, h, mi, s).unwrap()
}

fn sched(cron: &str, overlap: Overlap, catch_up: CatchUp, enabled: bool) -> Schedule {
    Schedule::new("s1", cron, "UTC", overlap, catch_up, enabled).unwrap()
}

fn state(next: Option<DateTime<Utc>>, queued: Option<DateTime<Utc>>, open: usize) -> ScheduleState {
    ScheduleState {
        next_run_at: next,
        queued,
        open_runs: open,
        revision: 0,
    }
}

fn run(at: DateTime<Utc>) -> PlannedRun {
    PlannedRun { planned_at: at }
}

fn go(s: &Schedule, now: DateTime<Utc>, st: ScheduleState) -> Decision {
    decide(s, now, st, DEFAULT_GRACE)
}

#[test]
fn new_schedule_plans_from_now_and_starts_nothing() {
    let s = sched("* * * * *", Overlap::Skip, CatchUp::Skip, true);
    let d = go(&s, utc(1, 10, 0, 30), state(None, None, 0));
    assert!(d.starts.is_empty());
    assert_eq!(d.next_run_at, Some(utc(1, 10, 1, 0)));
}

#[test]
fn not_due_changes_nothing() {
    let s = sched("* * * * *", Overlap::Skip, CatchUp::Skip, true);
    let d = go(
        &s,
        utc(1, 10, 0, 30),
        state(Some(utc(1, 10, 1, 0)), None, 0),
    );
    assert_eq!(
        d,
        Decision {
            next_run_at: Some(utc(1, 10, 1, 0)),
            ..Decision::default()
        }
    );
}

#[test]
fn every_minute_ticks_start_one_run_each() {
    let s = sched("* * * * *", Overlap::Parallel, CatchUp::Skip, true);
    let mut next = Some(utc(1, 10, 1, 0));
    for minute in 1..=3 {
        // Each tick is 10 seconds late.
        let now = utc(1, 10, minute, 10);
        let d = go(&s, now, state(next, None, 0));
        assert_eq!(d.starts, vec![run(utc(1, 10, minute, 0))]);
        assert_eq!(d.next_run_at, Some(utc(1, 10, minute + 1, 0)));
        next = d.next_run_at;
    }
}

#[test]
fn catch_up_skip_drops_old_runs() {
    let s = sched("* * * * *", Overlap::Parallel, CatchUp::Skip, true);
    // The server was down for one hour.
    let d = go(
        &s,
        utc(1, 11, 0, 20),
        state(Some(utc(1, 10, 0, 0)), None, 0),
    );
    // Only the occurrence inside the grace window runs (11:00:00 is 20 seconds old).
    assert_eq!(d.starts, vec![run(utc(1, 11, 0, 0))]);
    assert_eq!(d.next_run_at, Some(utc(1, 11, 1, 0)));
}

#[test]
fn catch_up_skip_starts_nothing_when_all_runs_are_old() {
    let s = sched("0 * * * *", Overlap::Parallel, CatchUp::Skip, true);
    let d = go(
        &s,
        utc(1, 13, 30, 0),
        state(Some(utc(1, 10, 0, 0)), None, 0),
    );
    assert!(d.starts.is_empty());
    assert!(d.skipped.is_empty());
    assert_eq!(d.next_run_at, Some(utc(1, 14, 0, 0)));
}

#[test]
fn catch_up_run_once_starts_one_run_with_the_earliest_time() {
    let s = sched("0 * * * *", Overlap::Parallel, CatchUp::RunOnce, true);
    let d = go(
        &s,
        utc(1, 13, 30, 0),
        state(Some(utc(1, 10, 0, 0)), None, 0),
    );
    assert_eq!(d.starts, vec![run(utc(1, 10, 0, 0))]);
    assert_eq!(d.next_run_at, Some(utc(1, 14, 0, 0)));
}

#[test]
fn long_outage_is_cheap_and_bounded() {
    let s = sched("* * * * *", Overlap::Parallel, CatchUp::RunOnce, true);
    let now = utc(1, 10, 0, 0) + Duration::days(3000);
    let d = go(&s, now, state(Some(utc(1, 10, 0, 0)), None, 0));
    assert_eq!(d.starts, vec![run(utc(1, 10, 0, 0))]);
    assert_eq!(d.next_run_at, Some(now + Duration::minutes(1)));
}

#[test]
fn overlap_parallel_starts_with_open_runs() {
    let s = sched("* * * * *", Overlap::Parallel, CatchUp::Skip, true);
    let d = go(&s, utc(1, 10, 1, 5), state(Some(utc(1, 10, 1, 0)), None, 2));
    assert_eq!(d.starts, vec![run(utc(1, 10, 1, 0))]);
}

#[test]
fn overlap_skip_drops_the_run_when_one_is_open() {
    let s = sched("* * * * *", Overlap::Skip, CatchUp::Skip, true);
    let d = go(&s, utc(1, 10, 1, 5), state(Some(utc(1, 10, 1, 0)), None, 1));
    assert!(d.starts.is_empty());
    assert_eq!(d.skipped, vec![utc(1, 10, 1, 0)]);
    assert_eq!(d.queued, None);
    assert_eq!(d.next_run_at, Some(utc(1, 10, 2, 0)));
}

#[test]
fn overlap_skip_starts_the_run_when_idle() {
    let s = sched("* * * * *", Overlap::Skip, CatchUp::Skip, true);
    let d = go(&s, utc(1, 10, 1, 5), state(Some(utc(1, 10, 1, 0)), None, 0));
    assert_eq!(d.starts, vec![run(utc(1, 10, 1, 0))]);
    assert!(d.skipped.is_empty());
}

#[test]
fn overlap_queue_holds_one_run_while_busy() {
    let s = sched("* * * * *", Overlap::Queue, CatchUp::Skip, true);
    let d = go(&s, utc(1, 10, 1, 5), state(Some(utc(1, 10, 1, 0)), None, 1));
    assert!(d.starts.is_empty());
    assert_eq!(d.queued, Some(utc(1, 10, 1, 0)));
    // A later due time joins the older queue entry.
    let d = go(&s, utc(1, 10, 2, 5), state(d.next_run_at, d.queued, 1));
    assert!(d.starts.is_empty());
    assert_eq!(d.queued, Some(utc(1, 10, 1, 0)));
    assert_eq!(d.coalesced, vec![utc(1, 10, 2, 0)]);
}

#[test]
fn overlap_queue_releases_when_idle_even_if_nothing_is_due() {
    let s = sched("* * * * *", Overlap::Queue, CatchUp::Skip, true);
    let d = go(
        &s,
        utc(1, 10, 1, 30),
        state(Some(utc(1, 10, 2, 0)), Some(utc(1, 10, 1, 0)), 0),
    );
    assert_eq!(d.starts, vec![run(utc(1, 10, 1, 0))]);
    assert_eq!(d.queued, None);
    assert_eq!(d.next_run_at, Some(utc(1, 10, 2, 0)));
}

#[test]
fn overlap_queue_starts_old_entry_and_queues_new_candidate() {
    let s = sched("* * * * *", Overlap::Queue, CatchUp::Skip, true);
    let d = go(
        &s,
        utc(1, 10, 2, 5),
        state(Some(utc(1, 10, 2, 0)), Some(utc(1, 10, 1, 0)), 0),
    );
    assert_eq!(d.starts, vec![run(utc(1, 10, 1, 0))]);
    assert_eq!(d.queued, Some(utc(1, 10, 2, 0)));
}

#[test]
fn overlap_queue_starts_directly_when_idle() {
    let s = sched("* * * * *", Overlap::Queue, CatchUp::Skip, true);
    let d = go(&s, utc(1, 10, 1, 5), state(Some(utc(1, 10, 1, 0)), None, 0));
    assert_eq!(d.starts, vec![run(utc(1, 10, 1, 0))]);
    assert_eq!(d.queued, None);
}

#[test]
fn queued_run_is_released_when_policy_changes_to_parallel() {
    let s = sched("* * * * *", Overlap::Parallel, CatchUp::Skip, true);
    let d = go(
        &s,
        utc(1, 10, 1, 30),
        state(Some(utc(1, 10, 2, 0)), Some(utc(1, 10, 1, 0)), 3),
    );
    assert_eq!(d.starts, vec![run(utc(1, 10, 1, 0))]);
    assert_eq!(d.queued, None);
}

#[test]
fn disabled_schedule_starts_nothing_and_clears_the_plan() {
    let s = sched("* * * * *", Overlap::Queue, CatchUp::RunOnce, false);
    let d = go(
        &s,
        utc(1, 10, 5, 0),
        state(Some(utc(1, 10, 1, 0)), Some(utc(1, 10, 0, 0)), 0),
    );
    assert!(d.starts.is_empty());
    assert_eq!(d.next_run_at, None);
    assert_eq!(d.queued, None);
    assert_eq!(d.coalesced, vec![utc(1, 10, 0, 0)]);
}

#[test]
fn re_enabled_schedule_does_not_catch_up() {
    let s = sched("* * * * *", Overlap::Parallel, CatchUp::RunOnce, true);
    let d = go(&s, utc(2, 8, 0, 0), state(None, None, 0));
    assert!(d.starts.is_empty());
    assert_eq!(d.next_run_at, Some(utc(2, 8, 1, 0)));
}

#[test]
fn spring_gap_run_starts_at_its_stored_time() {
    // 02:30 does not exist on 2026-03-08 in New York. The plan is 03:00 EDT = 07:00 UTC.
    let s = Schedule::new(
        "s",
        "30 2 * * *",
        "America/New_York",
        Overlap::Skip,
        CatchUp::Skip,
        true,
    )
    .unwrap();
    let due = s
        .next_run_after(Utc.with_ymd_and_hms(2026, 3, 7, 12, 0, 0).unwrap())
        .unwrap();
    assert_eq!(due, Utc.with_ymd_and_hms(2026, 3, 8, 7, 0, 0).unwrap());
    for late in [0, 20] {
        let now = due + Duration::seconds(late);
        let d = go(&s, now, state(Some(due), None, 0));
        assert_eq!(d.starts, vec![run(due)]);
        assert_eq!(
            d.next_run_at,
            Some(Utc.with_ymd_and_hms(2026, 3, 9, 6, 30, 0).unwrap())
        );
    }
}
