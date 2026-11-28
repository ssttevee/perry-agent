use std::sync::Mutex;

use chrono::{DateTime, Duration, TimeZone, Utc};
use futures::executor::block_on;
use perry_scheduler::{
    CatchUp, ClaimedRun, CommitOutcome, DEFAULT_GRACE, Decision, DueSchedule, ManualClock, Overlap,
    RunLauncher, Schedule, ScheduleState, ScheduleStore, tick,
};

#[derive(Debug, thiserror::Error)]
#[error("{0}")]
struct TestError(String);

/// An in-memory store for one schedule.
struct FakeStore {
    schedule: Schedule,
    inner: Mutex<Inner>,
}

#[derive(Default)]
struct Inner {
    state: ScheduleState,
    next_id: usize,
    runs: Vec<(String, DateTime<Utc>)>,
    skipped: usize,
    failures: Vec<(String, String)>,
    force_conflict: bool,
    edit_after_list: bool,
}

impl FakeStore {
    fn new(schedule: Schedule, next: Option<DateTime<Utc>>) -> Self {
        let inner = Inner {
            state: ScheduleState {
                next_run_at: next,
                ..Default::default()
            },
            ..Default::default()
        };
        Self {
            schedule,
            inner: Mutex::new(inner),
        }
    }
}

impl ScheduleStore for FakeStore {
    type Error = TestError;

    async fn list_due(&self, now: DateTime<Utc>) -> Result<Vec<DueSchedule>, TestError> {
        let mut i = self.inner.lock().unwrap();
        let st = i.state;
        if i.edit_after_list {
            // A user edits the schedule after the tick read it.
            i.state.revision += 1;
        }
        drop(i);
        let due = st.next_run_at.is_none_or(|t| t <= now) || st.queued.is_some();
        Ok(if due {
            vec![DueSchedule {
                schedule: self.schedule.clone(),
                state: st,
            }]
        } else {
            vec![]
        })
    }

    async fn commit(
        &self,
        _id: &str,
        expected: ScheduleState,
        d: &Decision,
    ) -> Result<CommitOutcome, TestError> {
        let mut i = self.inner.lock().unwrap();
        if i.force_conflict || i.state != expected {
            return Ok(CommitOutcome::Conflict);
        }
        i.state.revision += 1;
        i.state.next_run_at = d.next_run_at;
        i.state.queued = d.queued;
        i.state.open_runs += d.starts.len();
        i.skipped += d.skipped.len();
        let mut claims = vec![];
        for s in &d.starts {
            i.next_id += 1;
            let run_id = format!("run-{}", i.next_id);
            i.runs.push((run_id.clone(), s.planned_at));
            claims.push(ClaimedRun {
                run_id,
                planned_at: s.planned_at,
            });
        }
        Ok(CommitOutcome::Applied(claims))
    }

    async fn record_launch_failure(&self, run_id: &str, message: &str) -> Result<(), TestError> {
        let mut i = self.inner.lock().unwrap();
        i.failures.push((run_id.into(), message.into()));
        i.state.open_runs -= 1;
        Ok(())
    }
}

struct FakeLauncher {
    fail: bool,
    launched: Mutex<Vec<String>>,
}

impl RunLauncher for FakeLauncher {
    type Error = TestError;

    async fn launch(&self, _id: &str, run: &ClaimedRun) -> Result<(), TestError> {
        if self.fail {
            return Err(TestError("runner is down".into()));
        }
        self.launched.lock().unwrap().push(run.run_id.clone());
        Ok(())
    }
}

fn t(h: u32, mi: u32, s: u32) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 6, 1, h, mi, s).unwrap()
}

fn setup(overlap: Overlap) -> (FakeStore, FakeLauncher, ManualClock) {
    let s = Schedule::new("s1", "* * * * *", "UTC", overlap, CatchUp::Skip, true).unwrap();
    (
        FakeStore::new(s, Some(t(10, 1, 0))),
        FakeLauncher {
            fail: false,
            launched: Mutex::default(),
        },
        ManualClock::new(t(10, 0, 30)),
    )
}

#[test]
fn tick_before_due_time_does_nothing() {
    let (store, launcher, clock) = setup(Overlap::Skip);
    let r = block_on(tick(&clock, &store, &launcher, DEFAULT_GRACE)).unwrap();
    assert_eq!((r.examined, r.started), (0, 0));
}

#[test]
fn tick_claims_then_launches_once() {
    let (store, launcher, clock) = setup(Overlap::Skip);
    clock.set(t(10, 1, 5));
    let r = block_on(tick(&clock, &store, &launcher, DEFAULT_GRACE)).unwrap();
    assert_eq!(r.started, 1);
    assert_eq!(launcher.launched.lock().unwrap().as_slice(), ["run-1"]);
    // The same instant again: the plan moved on, so nothing is due.
    let r = block_on(tick(&clock, &store, &launcher, DEFAULT_GRACE)).unwrap();
    assert_eq!((r.examined, r.started), (0, 0));
    assert_eq!(store.inner.lock().unwrap().runs.len(), 1);
}

#[test]
fn tick_applies_overlap_skip_with_an_open_run() {
    let (store, launcher, clock) = setup(Overlap::Skip);
    clock.set(t(10, 1, 5));
    block_on(tick(&clock, &store, &launcher, DEFAULT_GRACE)).unwrap();
    clock.advance(Duration::minutes(1));
    let r = block_on(tick(&clock, &store, &launcher, DEFAULT_GRACE)).unwrap();
    assert_eq!((r.started, r.skipped), (0, 1));
    assert_eq!(store.inner.lock().unwrap().skipped, 1);
}

#[test]
fn tick_releases_a_queued_run_after_the_open_run_ends() {
    let (store, launcher, clock) = setup(Overlap::Queue);
    clock.set(t(10, 1, 5));
    block_on(tick(&clock, &store, &launcher, DEFAULT_GRACE)).unwrap();
    clock.advance(Duration::seconds(60));
    let r = block_on(tick(&clock, &store, &launcher, DEFAULT_GRACE)).unwrap();
    assert_eq!(r.started, 0);
    assert_eq!(store.inner.lock().unwrap().state.queued, Some(t(10, 2, 0)));
    // The open run ends. The next tick starts the queued run.
    store.inner.lock().unwrap().state.open_runs = 0;
    clock.advance(Duration::seconds(10));
    let r = block_on(tick(&clock, &store, &launcher, DEFAULT_GRACE)).unwrap();
    assert_eq!(r.started, 1);
    assert_eq!(store.inner.lock().unwrap().state.queued, None);
}

#[test]
fn launch_failure_is_recorded_and_reported() {
    let (store, mut launcher, clock) = setup(Overlap::Skip);
    launcher.fail = true;
    clock.set(t(10, 1, 5));
    let r = block_on(tick(&clock, &store, &launcher, DEFAULT_GRACE)).unwrap();
    assert_eq!(r.started, 0);
    assert_eq!(r.launch_failures.len(), 1);
    assert_eq!(r.launch_failures[0].run_id, "run-1");
    assert_eq!(store.inner.lock().unwrap().failures.len(), 1);
}

#[test]
fn conflict_launches_nothing() {
    let (store, launcher, clock) = setup(Overlap::Skip);
    store.inner.lock().unwrap().force_conflict = true;
    clock.set(t(10, 1, 5));
    let r = block_on(tick(&clock, &store, &launcher, DEFAULT_GRACE)).unwrap();
    assert_eq!((r.conflicts, r.started), (1, 0));
    assert!(launcher.launched.lock().unwrap().is_empty());
}

#[test]
fn edit_between_read_and_commit_gives_a_conflict() {
    let (store, launcher, clock) = setup(Overlap::Skip);
    store.inner.lock().unwrap().edit_after_list = true;
    clock.set(t(10, 1, 5));
    let r = block_on(tick(&clock, &store, &launcher, DEFAULT_GRACE)).unwrap();
    assert_eq!((r.conflicts, r.started), (1, 0));
    assert!(store.inner.lock().unwrap().runs.is_empty());
}

#[test]
fn tick_starts_the_spring_gap_run() {
    let s = Schedule::new(
        "s1",
        "30 2 * * *",
        "America/New_York",
        Overlap::Skip,
        CatchUp::Skip,
        true,
    )
    .unwrap();
    let due = Utc.with_ymd_and_hms(2026, 3, 8, 7, 0, 0).unwrap();
    let store = FakeStore::new(s, Some(due));
    let launcher = FakeLauncher {
        fail: false,
        launched: Mutex::default(),
    };
    let clock = ManualClock::new(due + Duration::seconds(5));
    let r = block_on(tick(&clock, &store, &launcher, DEFAULT_GRACE)).unwrap();
    assert_eq!(r.started, 1);
    assert_eq!(store.inner.lock().unwrap().runs[0].1, due);
}
