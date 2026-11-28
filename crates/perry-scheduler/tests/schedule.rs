use chrono::{DateTime, TimeZone, Utc};
use perry_scheduler::{CatchUp, Error, Overlap, Schedule};

fn utc(y: i32, mo: u32, d: u32, h: u32, mi: u32, s: u32) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(y, mo, d, h, mi, s).unwrap()
}

fn sched(cron: &str, tz: &str) -> Schedule {
    Schedule::new("s1", cron, tz, Overlap::Skip, CatchUp::Skip, true).unwrap()
}

#[test]
fn every_minute_is_strictly_after() {
    let s = sched("* * * * *", "UTC");
    assert_eq!(
        s.next_run_after(utc(2026, 1, 1, 10, 0, 0)),
        Some(utc(2026, 1, 1, 10, 1, 0))
    );
    assert_eq!(
        s.next_run_after(utc(2026, 1, 1, 10, 0, 30)),
        Some(utc(2026, 1, 1, 10, 1, 0))
    );
    assert_eq!(
        s.next_run_after(utc(2026, 1, 1, 10, 0, 59)),
        Some(utc(2026, 1, 1, 10, 1, 0))
    );
}

#[test]
fn time_zone_offsets_apply() {
    // 09:00 in Tokyo is 00:00 UTC.
    let s = sched("0 9 * * *", "Asia/Tokyo");
    assert_eq!(
        s.next_run_after(utc(2026, 6, 1, 0, 0, 0)),
        Some(utc(2026, 6, 2, 0, 0, 0))
    );
}

#[test]
fn daily_rule_follows_the_dst_shift() {
    // New York: EST (UTC-5) before 2026-03-08, EDT (UTC-4) after.
    let s = sched("0 9 * * *", "America/New_York");
    assert_eq!(
        s.next_run_after(utc(2026, 3, 7, 15, 0, 0)),
        Some(utc(2026, 3, 8, 13, 0, 0))
    );
    assert_eq!(
        s.next_run_after(utc(2026, 3, 6, 15, 0, 0)),
        Some(utc(2026, 3, 7, 14, 0, 0))
    );
    // After the fall change on 2026-11-01 the offset is UTC-5 again.
    assert_eq!(
        s.next_run_after(utc(2026, 10, 31, 14, 0, 0)),
        Some(utc(2026, 11, 1, 14, 0, 0))
    );
}

#[test]
fn spring_forward_gap() {
    // 02:30 does not exist on 2026-03-08 in New York.
    let s = sched("30 2 * * *", "America/New_York");
    let run = s.next_run_after(utc(2026, 3, 7, 12, 0, 0)).unwrap();
    // The run moves to the first valid time after the gap: 03:00 EDT = 07:00 UTC.
    assert_eq!(run, utc(2026, 3, 8, 7, 0, 0));
    // The next day runs at 02:30 EDT = 06:30 UTC.
    let after = s.next_run_after(utc(2026, 3, 8, 12, 0, 0)).unwrap();
    assert_eq!(after, utc(2026, 3, 9, 6, 30, 0));
}

#[test]
fn fall_back_overlap() {
    // 01:30 happens twice on 2026-11-01 in New York.
    let s = sched("30 1 * * *", "America/New_York");
    let first = s.next_run_after(utc(2026, 10, 31, 12, 0, 0)).unwrap();
    // The first instant (EDT) runs.
    assert_eq!(first, utc(2026, 11, 1, 5, 30, 0));
    // The second 01:30 (EST, 06:30 UTC) does not run again.
    let next = s.next_run_after(first).unwrap();
    assert_eq!(next, utc(2026, 11, 2, 6, 30, 0));
}

#[test]
fn invalid_cron_is_an_error() {
    let err =
        Schedule::new("s", "not a cron", "UTC", Overlap::Skip, CatchUp::Skip, true).unwrap_err();
    assert!(matches!(err, Error::InvalidCron { .. }), "{err}");
    let err = Schedule::new("s", "* * * *", "UTC", Overlap::Skip, CatchUp::Skip, true).unwrap_err();
    assert!(matches!(err, Error::InvalidCron { .. }));
    // Six fields (with seconds) are not allowed.
    let err = Schedule::new(
        "s",
        "0 * * * * *",
        "UTC",
        Overlap::Skip,
        CatchUp::Skip,
        true,
    )
    .unwrap_err();
    assert!(matches!(err, Error::InvalidCron { .. }));
}

#[test]
fn invalid_time_zone_is_an_error() {
    let err = Schedule::new(
        "s",
        "* * * * *",
        "Mars/Olympus",
        Overlap::Skip,
        CatchUp::Skip,
        true,
    )
    .unwrap_err();
    assert_eq!(err, Error::InvalidTimeZone("Mars/Olympus".into()));
}
