//! Tests of the scheduler loop with a manual clock, SQLite (in memory) and the fake runner.

use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use perry_protocol::client_ws::ServerMsg;
use perry_protocol::runner::GitOp;
use perry_protocol::{SessionStatus as WireStatus, Topic, WorkspaceId};
use perry_scheduler::{CommitOutcome, ManualClock, ScheduleStore};
use perry_server::api::fake::{Call, FakeRunner};
use perry_server::api::{ApiConfig, AppState, RunnerError, RunnerEvent};
use perry_server::db::{
    CatchUp, Db, NewProject, NewSchedule, NewWorkspace, OidcLogin, Overlap, Schedule, ScheduleRun,
    SecretsKey, SessionStatus, UpdateSchedule, UpdateSession, WorktreeMode,
};
use perry_server::scheduler::{Scheduler, SchedulerConfig, SqliteStore, run_now};

struct H {
    db: Db,
    runner: Arc<FakeRunner>,
    state: AppState,
    clock: Arc<ManualClock>,
    scheduler: Scheduler,
    user: String,
    workspace: String,
    project: String,
}

fn at(text: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(text)
        .unwrap()
        .with_timezone(&Utc)
}

async fn harness_at(start: DateTime<Utc>) -> H {
    let db = Db::open_memory(SecretsKey::from_slice(&[7u8; 32]).unwrap())
        .await
        .unwrap();
    db.migrate().await.unwrap();
    let runner = Arc::new(FakeRunner::new());
    let state = AppState::new(db.clone(), runner.clone(), &ApiConfig::default());
    let user = db
        .upsert_user_from_oidc(OidcLogin {
            issuer: "test".into(),
            sub: "alice".into(),
            email: None,
            display_name: None,
            is_admin: false,
        })
        .await
        .unwrap();
    let ws = db
        .create_workspace(NewWorkspace {
            slug: "ws".into(),
            name: "ws".into(),
            owner_id: user.id.clone(),
            runner_image: None,
        })
        .await
        .unwrap();
    let project = db
        .create_project(NewProject {
            workspace_id: ws.id.clone(),
            slug: "app".into(),
            name: "app".into(),
            git_url: None,
            default_branch: Some("main".into()),
            path: "/ws/projects/app".into(),
        })
        .await
        .unwrap();
    let clock = Arc::new(ManualClock::new(start));
    let scheduler =
        Scheduler::with_clock(state.clone(), &SchedulerConfig::default(), clock.clone());
    H {
        db,
        runner,
        state,
        clock,
        scheduler,
        user: user.id,
        workspace: ws.id,
        project: project.id,
    }
}

async fn harness() -> H {
    harness_at(at("2030-01-01T12:00:30Z")).await
}

struct Spec {
    cron: &'static str,
    timezone: &'static str,
    overlap: Overlap,
    catch_up: CatchUp,
    mode: WorktreeMode,
    project: bool,
}

impl Default for Spec {
    fn default() -> Self {
        Self {
            cron: "* * * * *",
            timezone: "UTC",
            overlap: Overlap::Skip,
            catch_up: CatchUp::Skip,
            mode: WorktreeMode::FreshWorktree,
            project: true,
        }
    }
}

impl H {
    async fn schedule(&self, spec: Spec) -> Schedule {
        self.db
            .create_schedule(NewSchedule {
                workspace_id: self.workspace.clone(),
                project_id: spec.project.then(|| self.project.clone()),
                name: "Nightly".into(),
                cron: spec.cron.into(),
                timezone: spec.timezone.into(),
                prompt: "Run the tests".into(),
                model: None,
                worktree_mode: spec.mode,
                branch: (spec.mode == WorktreeMode::FixedBranch).then(|| "release".to_owned()),
                overlap: spec.overlap,
                catch_up: spec.catch_up,
                enabled: true,
                next_run_at: None,
                created_by: self.user.clone(),
                private: false,
            })
            .await
            .unwrap()
    }

    async fn runs(&self, schedule: &Schedule) -> Vec<ScheduleRun> {
        let mut runs = self
            .db
            .list_schedule_runs(&schedule.id, false, None)
            .await
            .unwrap();
        runs.reverse();
        runs
    }

    async fn next_run(&self, schedule: &Schedule) -> Option<String> {
        self.db
            .get_schedule(&schedule.id)
            .await
            .unwrap()
            .unwrap()
            .next_run_at
    }

    /// Plan a new schedule and move the clock to the next minute plus 5 seconds.
    async fn plan_and_advance(&self, schedule: &Schedule) {
        let report = self.scheduler.tick_once().await.unwrap();
        assert_eq!(report.started, 0);
        assert!(self.next_run(schedule).await.is_some());
        self.clock.advance(chrono::Duration::seconds(40));
    }

    fn prompts(&self) -> usize {
        self.runner
            .calls()
            .iter()
            .filter(|c| matches!(c, Call::Rpc { command, .. } if command["type"] == "prompt"))
            .count()
    }

    async fn set_status(&self, run: &ScheduleRun, status: SessionStatus) {
        self.db
            .update_session(
                run.session_id.as_ref().unwrap(),
                UpdateSession {
                    status: Some(status),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn a_due_schedule_starts_one_session_with_the_prompt() {
    let h = harness().await;
    let s = h.schedule(Spec::default()).await;
    // The first tick plans from now. Nothing is due.
    h.plan_and_advance(&s).await;
    assert_eq!(
        h.next_run(&s).await.as_deref(),
        Some("2030-01-01T12:01:00.000Z")
    );

    let report = h.scheduler.tick_once().await.unwrap();
    assert_eq!((report.started, report.conflicts), (1, 0));
    assert_eq!(
        h.next_run(&s).await.as_deref(),
        Some("2030-01-01T12:02:00.000Z")
    );

    let runs = h.runs(&s).await;
    assert_eq!(runs.len(), 1);
    let run = &runs[0];
    assert_eq!(run.planned_at, "2030-01-01T12:01:00.000Z");
    assert!(run.started_at.is_some() && run.finished_at.is_none() && run.outcome.is_none());
    let session =
        h.db.get_session(run.session_id.as_ref().unwrap())
            .await
            .unwrap()
            .unwrap();
    assert_eq!(session.schedule_run_id.as_deref(), Some(run.id.as_str()));
    assert_eq!(session.created_by, h.user);
    assert!(session.worktree_id.is_some());
    assert_eq!(h.prompts(), 1);
    let calls = h.runner.calls();
    assert!(matches!(
        &calls[0],
        Call::Git { op: GitOp::WorktreeAdd { base_branch, .. }, .. } if base_branch == "main"
    ));

    // The same tick time again gives no second run.
    let report = h.scheduler.tick_once().await.unwrap();
    assert_eq!(report.started, 0);
    assert_eq!(h.runs(&s).await.len(), 1);
    assert_eq!(h.prompts(), 1);
}

#[tokio::test]
async fn checkout_mode_makes_no_worktree() {
    let h = harness().await;
    let s = h
        .schedule(Spec {
            mode: WorktreeMode::Checkout,
            ..Spec::default()
        })
        .await;
    h.plan_and_advance(&s).await;
    h.scheduler.tick_once().await.unwrap();
    let calls = h.runner.calls();
    assert!(!calls.iter().any(|c| matches!(c, Call::Git { .. })));
    let run = &h.runs(&s).await[0];
    let session =
        h.db.get_session(run.session_id.as_ref().unwrap())
            .await
            .unwrap()
            .unwrap();
    assert_eq!(session.cwd, "/ws/projects/app");
    assert!(session.worktree_id.is_none());
}

#[tokio::test]
async fn a_missing_project_fails_the_run() {
    let h = harness().await;
    let s = h
        .schedule(Spec {
            project: false,
            ..Spec::default()
        })
        .await;
    h.plan_and_advance(&s).await;
    let report = h.scheduler.tick_once().await.unwrap();
    assert_eq!(report.launch_failures.len(), 1);
    let runs = h.runs(&s).await;
    assert_eq!(runs[0].outcome.as_deref(), Some("failed"));
    assert!(runs[0].finished_at.is_some() && runs[0].session_id.is_none());
    assert!(h.runner.calls().is_empty());
}

#[tokio::test]
async fn a_fixed_branch_run_checks_out_the_branch_first() {
    let h = harness().await;
    let s = h
        .schedule(Spec {
            mode: WorktreeMode::FixedBranch,
            ..Spec::default()
        })
        .await;
    h.plan_and_advance(&s).await;
    let report = h.scheduler.tick_once().await.unwrap();
    assert_eq!((report.started, report.launch_failures.len()), (1, 0));
    let calls = h.runner.calls();
    assert!(matches!(
        &calls[0],
        Call::Git { op: GitOp::Checkout { repo_path, branch }, .. }
            if repo_path == "/ws/projects/app" && branch == "release"
    ));
    assert!(!calls.iter().any(|c| matches!(
        c,
        Call::Git {
            op: GitOp::WorktreeAdd { .. },
            ..
        }
    )));
    let run = &h.runs(&s).await[0];
    let session =
        h.db.get_session(run.session_id.as_ref().unwrap())
            .await
            .unwrap()
            .unwrap();
    assert_eq!(session.cwd, "/ws/projects/app");
    assert!(session.worktree_id.is_none());
    assert_eq!(h.prompts(), 1);
}

#[tokio::test]
async fn a_failed_checkout_fails_the_run_without_a_session_or_prompt() {
    let h = harness().await;
    let s = h
        .schedule(Spec {
            mode: WorktreeMode::FixedBranch,
            ..Spec::default()
        })
        .await;
    h.plan_and_advance(&s).await;
    h.runner.fail_next_git(RunnerError::Rejected {
        code: "dirty_tree".into(),
        message: "the working tree has uncommitted changes".into(),
    });
    let report = h.scheduler.tick_once().await.unwrap();
    assert_eq!(report.launch_failures.len(), 1);
    let runs = h.runs(&s).await;
    assert_eq!(runs[0].outcome.as_deref(), Some("failed"));
    assert!(runs[0].session_id.is_none());
    assert_eq!(h.prompts(), 0);
}

#[tokio::test]
async fn a_fixed_branch_run_does_not_switch_a_busy_checkout() {
    let h = harness().await;
    let s = h
        .schedule(Spec {
            mode: WorktreeMode::FixedBranch,
            overlap: Overlap::Parallel,
            ..Spec::default()
        })
        .await;
    h.plan_and_advance(&s).await;
    assert_eq!(h.scheduler.tick_once().await.unwrap().started, 1);
    // The first session is still `idle` (the runner event has not come), but its run is open.
    // The next run finds a busy checkout and fails, with no second checkout.
    h.clock.advance(chrono::Duration::seconds(60));
    let report = h.scheduler.tick_once().await.unwrap();
    assert_eq!(report.launch_failures.len(), 1);
    let checkouts = h
        .runner
        .calls()
        .iter()
        .filter(|c| {
            matches!(
                c,
                Call::Git {
                    op: GitOp::Checkout { .. },
                    ..
                }
            )
        })
        .count();
    assert_eq!(checkouts, 1);
}

#[tokio::test]
async fn a_runner_failure_fails_the_run_and_rolls_back_the_session() {
    let h = harness().await;
    let s = h.schedule(Spec::default()).await;
    h.plan_and_advance(&s).await;
    h.runner
        .fail_next_start(RunnerError::Unavailable("down".into()));
    let report = h.scheduler.tick_once().await.unwrap();
    assert_eq!(report.launch_failures.len(), 1);
    let runs = h.runs(&s).await;
    assert_eq!(runs[0].outcome.as_deref(), Some("failed"));
    let sessions =
        h.db.list_sessions(perry_server::db::SessionFilter {
            workspace_id: Some(h.workspace.clone()),
            ..Default::default()
        })
        .await
        .unwrap();
    assert!(sessions.is_empty());
    // A failed run is not open. The next minute starts a new run.
    h.clock.advance(chrono::Duration::seconds(60));
    assert_eq!(h.scheduler.tick_once().await.unwrap().started, 1);
}

#[tokio::test]
async fn overlap_skip_records_a_skipped_run() {
    let h = harness().await;
    let s = h.schedule(Spec::default()).await;
    h.plan_and_advance(&s).await;
    h.scheduler.tick_once().await.unwrap();
    h.clock.advance(chrono::Duration::seconds(60));
    let report = h.scheduler.tick_once().await.unwrap();
    assert_eq!((report.started, report.skipped), (0, 1));
    let runs = h.runs(&s).await;
    assert_eq!(runs.len(), 2);
    assert_eq!(runs[1].outcome.as_deref(), Some("skipped"));
    assert!(runs[1].finished_at.is_some());
    assert_eq!(h.prompts(), 1);
}

#[tokio::test]
async fn overlap_parallel_starts_a_second_run() {
    let h = harness().await;
    let s = h
        .schedule(Spec {
            overlap: Overlap::Parallel,
            ..Spec::default()
        })
        .await;
    h.plan_and_advance(&s).await;
    h.scheduler.tick_once().await.unwrap();
    h.clock.advance(chrono::Duration::seconds(60));
    assert_eq!(h.scheduler.tick_once().await.unwrap().started, 1);
    assert_eq!(h.prompts(), 2);
    assert_eq!(h.db.count_open_runs(&s.id).await.unwrap(), 2);
}

#[tokio::test]
async fn overlap_queue_starts_the_queued_run_after_the_open_run_ends() {
    let h = harness().await;
    let s = h
        .schedule(Spec {
            overlap: Overlap::Queue,
            ..Spec::default()
        })
        .await;
    h.plan_and_advance(&s).await;
    h.scheduler.tick_once().await.unwrap();
    // Second minute: the first run is open. The new planned time waits in the queue.
    h.clock.advance(chrono::Duration::seconds(60));
    let report = h.scheduler.tick_once().await.unwrap();
    assert_eq!(report.started, 0);
    let row = h.db.get_schedule(&s.id).await.unwrap().unwrap();
    assert_eq!(row.queued_at.as_deref(), Some("2030-01-01T12:02:00.000Z"));
    assert_eq!(h.runs(&s).await.len(), 1);

    // The first run ends (the session ran and went idle). Nothing is due, but the queue runs.
    let first = h.runs(&s).await.remove(0);
    h.set_status(&first, SessionStatus::Running).await;
    h.scheduler.tick_once().await.unwrap();
    h.set_status(&first, SessionStatus::Idle).await;
    h.clock.advance(chrono::Duration::seconds(5));
    let report = h.scheduler.tick_once().await.unwrap();
    assert_eq!(report.started, 1);
    let runs = h.runs(&s).await;
    assert_eq!(runs[0].outcome.as_deref(), Some("success"));
    assert_eq!(runs[1].planned_at, "2030-01-01T12:02:00.000Z");
    assert!(
        h.db.get_schedule(&s.id)
            .await
            .unwrap()
            .unwrap()
            .queued_at
            .is_none()
    );
}

#[tokio::test]
async fn catch_up_after_downtime() {
    for (catch_up, expected_runs) in [(CatchUp::Skip, 0), (CatchUp::RunOnce, 1)] {
        let h = harness().await;
        let s = h
            .schedule(Spec {
                cron: "0 * * * *",
                catch_up,
                ..Spec::default()
            })
            .await;
        h.scheduler.tick_once().await.unwrap();
        assert_eq!(
            h.next_run(&s).await.as_deref(),
            Some("2030-01-01T13:00:00.000Z")
        );
        // The server was down for a day and a half.
        h.clock.set(at("2030-01-02T18:20:00Z"));
        let report = h.scheduler.tick_once().await.unwrap();
        assert_eq!(report.started, expected_runs, "{catch_up:?}");
        assert_eq!(
            h.next_run(&s).await.as_deref(),
            Some("2030-01-02T19:00:00.000Z")
        );
        let runs = h.runs(&s).await;
        assert_eq!(runs.len(), expected_runs);
        if let Some(run) = runs.first() {
            assert_eq!(run.planned_at, "2030-01-01T13:00:00.000Z");
        }
    }
}

#[tokio::test]
async fn a_late_tick_inside_the_grace_window_is_not_a_missed_run() {
    let h = harness().await;
    let s = h.schedule(Spec::default()).await;
    h.scheduler.tick_once().await.unwrap();
    h.clock.set(at("2030-01-01T12:01:45Z"));
    assert_eq!(h.scheduler.tick_once().await.unwrap().started, 1);
    assert_eq!(h.runs(&s).await[0].planned_at, "2030-01-01T12:01:00.000Z");
}

#[tokio::test]
async fn time_zones_and_dst() {
    // 09:00 in New York: 14:00 UTC in winter, 13:00 UTC after the change on 2026-03-08.
    let h = harness_at(at("2026-03-06T00:00:00Z")).await;
    let s = h
        .schedule(Spec {
            cron: "0 9 * * *",
            timezone: "America/New_York",
            overlap: Overlap::Parallel,
            ..Spec::default()
        })
        .await;
    h.scheduler.tick_once().await.unwrap();
    assert_eq!(
        h.next_run(&s).await.as_deref(),
        Some("2026-03-06T14:00:00.000Z")
    );
    for (now, next) in [
        ("2026-03-06T14:00:05Z", "2026-03-07T14:00:00.000Z"),
        ("2026-03-07T14:00:05Z", "2026-03-08T13:00:00.000Z"),
    ] {
        h.clock.set(at(now));
        assert_eq!(h.scheduler.tick_once().await.unwrap().started, 1);
        assert_eq!(h.next_run(&s).await.as_deref(), Some(next));
    }
}

#[tokio::test]
async fn an_edit_between_read_and_commit_gives_a_conflict() {
    let h = harness().await;
    let s = h.schedule(Spec::default()).await;
    let store = SqliteStore::new(h.state.clone());
    h.clock.set(at("2030-01-01T12:00:30Z"));
    let due = store.list_due(at("2030-01-01T12:00:30Z")).await.unwrap();
    assert_eq!(due.len(), 1);
    // The user edits the schedule after the read.
    h.db.update_schedule(
        &s.id,
        UpdateSchedule {
            name: Some("renamed".into()),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let item = &due[0];
    let decision = perry_scheduler::decide(
        &item.schedule,
        at("2030-01-01T12:00:30Z"),
        item.state,
        chrono::Duration::seconds(60),
    );
    let outcome = store.commit(&s.id, item.state, &decision).await.unwrap();
    assert_eq!(outcome, CommitOutcome::Conflict);
    assert!(h.next_run(&s).await.is_none());
}

#[tokio::test]
async fn disabling_a_schedule_clears_its_plan_and_stops_runs() {
    let h = harness().await;
    let s = h.schedule(Spec::default()).await;
    h.plan_and_advance(&s).await;
    h.db.update_schedule(
        &s.id,
        UpdateSchedule {
            enabled: Some(false),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    // The disabled schedule still has a plan. The tick clears it and starts nothing.
    let report = h.scheduler.tick_once().await.unwrap();
    assert_eq!(report.started, 0);
    assert!(h.next_run(&s).await.is_none());
    assert!(h.runs(&s).await.is_empty());
}

#[tokio::test]
async fn a_schedule_that_does_not_validate_is_skipped() {
    let h = harness().await;
    let bad = h
        .schedule(Spec {
            cron: "not a cron",
            ..Spec::default()
        })
        .await;
    let good = h.schedule(Spec::default()).await;
    let report = h.scheduler.tick_once().await.unwrap();
    assert_eq!(report.examined, 1);
    assert!(h.next_run(&bad).await.is_none());
    assert!(h.next_run(&good).await.is_some());
}

#[tokio::test]
async fn runs_finish_when_the_session_settles() {
    let h = harness_at(Utc::now()).await;
    let s = h
        .schedule(Spec {
            overlap: Overlap::Parallel,
            ..Spec::default()
        })
        .await;
    h.scheduler.tick_once().await.unwrap();
    for _ in 0..3 {
        h.clock.advance(chrono::Duration::seconds(61));
        assert_eq!(h.scheduler.tick_once().await.unwrap().started, 1);
    }
    let runs = h.runs(&s).await;
    assert_eq!(runs.len(), 3);

    // Run 0: running, then idle -> success.
    h.set_status(&runs[0], SessionStatus::Running).await;
    h.scheduler.tick_once().await.unwrap();
    assert!(h.runs(&s).await[0].finished_at.is_none());
    h.set_status(&runs[0], SessionStatus::Idle).await;
    h.scheduler.tick_once().await.unwrap();
    // Run 1: error -> failed.
    h.set_status(&runs[1], SessionStatus::Error).await;
    // Run 2: the session is deleted -> cancelled.
    h.db.delete_session(runs[2].session_id.as_ref().unwrap())
        .await
        .unwrap();
    h.scheduler.tick_once().await.unwrap();
    let runs = h.runs(&s).await;
    assert_eq!(runs[0].outcome.as_deref(), Some("success"));
    assert_eq!(runs[1].outcome.as_deref(), Some("failed"));
    assert_eq!(runs[2].outcome.as_deref(), Some("cancelled"));
    assert!(runs.iter().all(|r| r.finished_at.is_some()));
}

#[tokio::test]
async fn an_idle_session_that_never_showed_running_ends_after_the_timeout() {
    let h = harness_at(Utc::now()).await;
    let s = h.schedule(Spec::default()).await;
    h.scheduler.tick_once().await.unwrap();
    h.clock.advance(chrono::Duration::seconds(61));
    assert_eq!(h.scheduler.tick_once().await.unwrap().started, 1);
    // The session is idle. The initial idle state is not the end of the run.
    h.clock.advance(chrono::Duration::seconds(30));
    h.scheduler.tick_once().await.unwrap();
    assert!(h.runs(&s).await[0].finished_at.is_none());
    h.clock.advance(chrono::Duration::seconds(300));
    h.scheduler.tick_once().await.unwrap();
    assert_eq!(h.runs(&s).await[0].outcome.as_deref(), Some("success"));
}

#[tokio::test]
async fn runner_events_finish_a_run_without_waiting_for_a_tick() {
    let h = harness().await;
    let s = h.schedule(Spec::default()).await;
    h.plan_and_advance(&s).await;
    h.scheduler.tick_once().await.unwrap();
    let run = h.runs(&s).await.remove(0);
    let session_id = run.session_id.clone().unwrap();
    let ws: WorkspaceId = h.workspace.parse().unwrap();

    let scheduler = Arc::new(h.scheduler);
    let task = {
        let scheduler = scheduler.clone();
        tokio::spawn(async move { scheduler.run().await })
    };
    tokio::time::sleep(Duration::from_millis(100)).await;
    for status in [WireStatus::Running, WireStatus::Idle] {
        h.runner.emit(RunnerEvent::SessionState {
            workspace_id: ws,
            session_id: session_id.parse().unwrap(),
            status,
            process_alive: true,
            last_seq: 1,
        });
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let mut outcome = None;
    for _ in 0..40 {
        let row = h.db.get_schedule_run(&run.id).await.unwrap().unwrap();
        if row.finished_at.is_some() {
            outcome = row.outcome;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    task.abort();
    assert_eq!(outcome.as_deref(), Some("success"));
}

#[tokio::test]
async fn recovery_closes_stale_claims_and_keeps_started_runs() {
    let h = harness().await;
    let s = h.schedule(Spec::default()).await;
    // A claim from the earlier process: no session, no start.
    let stale =
        h.db.create_schedule_run(&s.id, "2030-01-01T11:59:00.000Z")
            .await
            .unwrap();
    // A manual run that this process claimed. Its planned time is old on purpose: recovery
    // uses the claim token, not the time.
    // The schedule allows parallel runs here, so the claim works beside the stale claim.
    h.db.update_schedule(
        &s.id,
        UpdateSchedule {
            overlap: Some(Overlap::Parallel),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let manual =
        h.db.claim_manual_run(
            &s.id,
            "2030-01-01T11:00:00.000Z",
            perry_server::scheduler::process_token(),
        )
        .await
        .unwrap()
        .unwrap();
    // A started run.
    let started =
        h.db.create_schedule_run(&s.id, "2030-01-01T11:58:00.000Z")
            .await
            .unwrap();
    h.db.update_schedule_run(
        &started.id,
        perry_server::db::UpdateScheduleRun {
            started_at: Some(Some("2030-01-01T11:58:05.000Z".into())),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    h.scheduler.recover().await;
    let get = |id: String| {
        let db = h.db.clone();
        async move { db.get_schedule_run(&id).await.unwrap().unwrap() }
    };
    assert_eq!(get(stale.id).await.outcome.as_deref(), Some("failed"));
    assert!(get(manual.id).await.finished_at.is_none());
    assert!(get(started.id).await.finished_at.is_none());
}

#[tokio::test]
async fn recovery_links_an_orphan_session() {
    let h = harness().await;
    let s = h.schedule(Spec::default()).await;
    let stale =
        h.db.create_schedule_run(&s.id, "2030-01-01T11:59:00.000Z")
            .await
            .unwrap();
    let session =
        h.db.create_session(perry_server::db::NewSession {
            workspace_id: h.workspace.clone(),
            project_id: Some(h.project.clone()),
            title: None,
            cwd: "/ws/projects/app".into(),
            worktree_id: None,
            model: None,
            trigger: perry_server::db::SessionTrigger::Schedule,
            schedule_run_id: Some(stale.id.clone()),
            created_by: h.user.clone(),
            client_request_id: None,
            private: false,
        })
        .await
        .unwrap();
    h.scheduler.recover().await;
    let run = h.db.get_schedule_run(&stale.id).await.unwrap().unwrap();
    assert_eq!(run.session_id.as_deref(), Some(session.id.as_str()));
    assert_eq!(run.outcome.as_deref(), Some("failed"));
}

#[tokio::test]
async fn run_now_follows_the_overlap_rule_and_keeps_the_plan() {
    let h = harness_at(Utc::now()).await;
    let s = h.schedule(Spec::default()).await;
    h.scheduler.tick_once().await.unwrap();
    let plan = h.next_run(&s).await;
    let run = run_now(&h.state, &s).await.unwrap();
    assert!(run.started_at.is_some() && run.session_id.is_some());
    assert_eq!(h.next_run(&s).await, plan);
    assert_eq!(h.prompts(), 1);
    // overlap = skip: a second run now is refused while the first is open.
    let err = run_now(&h.state, &s).await.unwrap_err();
    assert_eq!(err.status, axum::http::StatusCode::CONFLICT);
    // The open manual run blocks the cron run too.
    h.clock.advance(chrono::Duration::seconds(61));
    let report = h.scheduler.tick_once().await.unwrap();
    assert_eq!((report.started, report.skipped), (0, 1));

    // overlap = parallel: always starts.
    let p = h
        .schedule(Spec {
            overlap: Overlap::Parallel,
            ..Spec::default()
        })
        .await;
    run_now(&h.state, &p).await.unwrap();
    run_now(&h.state, &p).await.unwrap();
    assert_eq!(h.db.count_open_runs(&p.id).await.unwrap(), 2);
}

#[tokio::test]
async fn run_now_failure_marks_the_run_failed() {
    let h = harness().await;
    let s = h
        .schedule(Spec {
            project: false,
            ..Spec::default()
        })
        .await;
    let err = run_now(&h.state, &s).await.unwrap_err();
    assert_eq!(err.status, axum::http::StatusCode::CONFLICT);
    let runs = h.runs(&s).await;
    assert_eq!(runs[0].outcome.as_deref(), Some("failed"));
}

#[tokio::test]
async fn schedule_run_events_reach_the_workspace_and_the_session() {
    let h = harness().await;
    let s = h.schedule(Spec::default()).await;
    let ws: WorkspaceId = h.workspace.parse().unwrap();
    let mut conn = h.state.hub.register(h.user.clone());
    h.state.hub.subscribe(conn.id, Topic::Workspace(ws), ws);
    h.plan_and_advance(&s).await;
    h.scheduler.tick_once().await.unwrap();
    let mut outcomes = Vec::new();
    while let Ok(msg) = conn.rx.try_recv() {
        if let ServerMsg::ScheduleRun { run } = msg {
            outcomes.push((run.started_at.is_some(), run.finished_at.is_some()));
        }
    }
    // One event for the claim and one for the start.
    assert_eq!(outcomes, vec![(false, false), (true, false)]);
}

#[tokio::test]
async fn run_now_reads_the_overlap_rule_in_the_claim() {
    let h = harness().await;
    let s = h
        .schedule(Spec {
            overlap: Overlap::Parallel,
            ..Spec::default()
        })
        .await;
    run_now(&h.state, &s).await.unwrap();
    // The user changes the rule to skip. The handler still holds the old row.
    h.db.update_schedule(
        &s.id,
        UpdateSchedule {
            overlap: Some(Overlap::Skip),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let err = run_now(&h.state, &s).await.unwrap_err();
    assert_eq!(err.status, axum::http::StatusCode::CONFLICT);
    assert_eq!(h.db.count_open_runs(&s.id).await.unwrap(), 1);
}
