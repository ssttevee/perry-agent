//! The schedule loop (WI-016, design section 12).
//!
//! # Parts
//!
//! - `store`: [`SqliteStore`] implements `perry_scheduler::ScheduleStore` on SQLite.
//! - `launcher`: [`SessionLauncher`] implements `perry_scheduler::RunLauncher`. It starts the
//!   session of a run through the same code as `POST /projects/{p}/sessions`.
//! - `runs`: startup recovery and the code that finishes runs.
//! - This file: [`SchedulerConfig`], [`Scheduler`], [`spawn`] and [`run_now`].
//!
//! # Wiring (for `main.rs`)
//!
//! ```ignore
//! let state = AppState::with_hooks(db, runner, hooks, &config.api);
//! let handle = perry_server::scheduler::spawn(state.clone(), &config.scheduler);
//! // On shutdown: handle.abort();
//! ```
//!
//! # Run life cycle
//!
//! 1. `claim`: a `schedule_runs` row exists. It has no session and no `started_at`.
//! 2. `linked`: the session exists and has `schedule_run_id`. The row has `session_id`.
//! 3. `started`: pi accepted the prompt. The row has `started_at`.
//! 4. `finished`: the row has `finished_at` and an `outcome`.
//!
//! A run is open while `finished_at` is empty. An open run blocks `overlap = skip` and `queue`.
//!
//! # Outcome values
//!
//! The outcome is empty while the run is open. The final values are:
//!
//! - `success`: the session ran and then settled to `idle`.
//! - `failed`: the launch failed, the session went to `error` or `stopped`, or the server
//!   stopped before the run started.
//! - `skipped`: `overlap = skip` dropped the planned time. The row is created finished.
//! - `cancelled`: the session of a started run was deleted or archived.
//!
//! The first final write wins.

mod launcher;
mod runs;
mod store;

use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::Utc;
use perry_protocol::client_ws::ServerMsg;
use perry_protocol::{Topic, WorkspaceId};
use perry_scheduler::{Clock, SystemClock, TickReport};
use serde::Deserialize;
use tokio::task::JoinHandle;

pub use launcher::{LaunchError, SessionLauncher};
pub use store::{SqliteStore, StoreError};

use crate::api::{ApiErr, ApiResult, AppState, mapping};
use crate::db;

/// Settings of the scheduler (the `[scheduler]` section of the config file).
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SchedulerConfig {
    /// Run the scheduler loop. Set `false` to turn schedules off in this server.
    pub enabled: bool,
    /// Seconds between two checks for due schedules. Design section 12 says 15.
    pub tick_interval_secs: u64,
    /// With `catch_up = skip`, a planned time is on time when it is at most this many
    /// seconds in the past. Older planned times are missed runs and the scheduler drops them.
    /// The server ticks every `tick_interval_secs`, so a value below that interval can drop a
    /// run that was only a little late. The default is 60.
    pub catch_up_grace_secs: u64,
    /// A started run whose session is idle, but never showed `running`, ends as `success`
    /// after this many seconds. It covers a lost `running` event.
    pub unseen_run_timeout_secs: u64,
}

impl Default for SchedulerConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            tick_interval_secs: 15,
            catch_up_grace_secs: 60,
            unseen_run_timeout_secs: 300,
        }
    }
}

/// The scheduler. It owns the store, the launcher, the clock and the run tracker.
pub struct Scheduler {
    pub(crate) state: AppState,
    pub(crate) clock: Arc<dyn Clock>,
    pub(crate) config: SchedulerConfig,
    store: SqliteStore,
    launcher: SessionLauncher,
    /// Runs that the scheduler saw with a running session (or may have seen before a restart).
    pub(crate) seen_running: Mutex<HashSet<String>>,
}

impl Scheduler {
    /// Make a scheduler with the system clock.
    pub fn new(state: AppState, config: &SchedulerConfig) -> Self {
        Self::with_clock(state, config, Arc::new(SystemClock))
    }

    /// Make a scheduler with a given clock (for tests).
    pub fn with_clock(state: AppState, config: &SchedulerConfig, clock: Arc<dyn Clock>) -> Self {
        Self {
            store: SqliteStore::new(state.clone()),
            launcher: SessionLauncher::new(state.clone(), clock.clone()),
            state,
            clock,
            config: config.clone(),
            seen_running: Mutex::new(HashSet::new()),
        }
    }

    /// Run one step: finish the runs whose session settled, then start the due runs.
    pub async fn tick_once(&self) -> Result<TickReport, StoreError> {
        self.reconcile().await;
        let grace = chrono::Duration::seconds(
            i64::try_from(self.config.catch_up_grace_secs).unwrap_or(i64::MAX / 1000),
        );
        let report =
            perry_scheduler::tick(&*self.clock, &self.store, &self.launcher, grace).await?;
        for failure in &report.launch_failures {
            tracing::warn!(
                schedule = %failure.schedule_id,
                run = %failure.run_id,
                error = %failure.message,
                "a scheduled run did not start"
            );
        }
        for (schedule, error) in &report.store_errors {
            tracing::error!(%schedule, %error, "scheduler store error");
        }
        Ok(report)
    }

    /// Close the stale runs of an earlier server process. Call it once before the first tick.
    pub async fn recover(&self) {
        runs::recover(self).await;
    }

    /// The loop: recover, then tick on a timer. A runner state event also finishes runs.
    pub async fn run(&self) {
        self.run_until(std::future::pending::<()>()).await;
    }

    /// Like [`Scheduler::run`], but it ends when `stop` is ready. The loop looks at `stop`
    /// between two steps. A tick or an event that is in progress ends first.
    pub async fn run_until(&self, stop: impl std::future::Future<Output = ()>) {
        tokio::pin!(stop);
        self.recover().await;
        let mut events = self.state.runner.events();
        let period = Duration::from_secs(self.config.tick_interval_secs.max(1));
        let mut interval = tokio::time::interval(period);
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                () = &mut stop => break,
                _ = interval.tick() => {
                    if let Err(error) = self.tick_once().await {
                        tracing::error!(%error, "scheduler tick failed");
                    }
                }
                event = events.recv() => match event {
                    Ok(event) => self.on_runner_event(event).await,
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                        self.reconcile().await;
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                        // No more events. Keep the timer. The sweep still finishes runs.
                        events = self.state.runner.events();
                        tokio::time::sleep(Duration::from_secs(1)).await;
                    }
                },
            }
        }
    }
}

/// A running scheduler that can stop in order.
pub struct SchedulerHandle {
    stop: Arc<tokio::sync::Notify>,
    task: JoinHandle<()>,
}

impl SchedulerHandle {
    /// Ask the loop to stop. Wait up to `grace` for the step in progress. Then abort the task.
    /// A run that an abort cuts off stays open. The recovery of the next start closes it.
    pub async fn stop(self, grace: Duration) {
        self.stop.notify_one();
        let mut task = self.task;
        if tokio::time::timeout(grace, &mut task).await.is_err() {
            tracing::warn!("the scheduler did not stop in time; abort");
            task.abort();
            let _ = task.await;
        }
    }
}

/// Start the scheduler loop after `ready` is done (for example the startup restore of the
/// runner pool). Stop it with [`SchedulerHandle::stop`].
///
/// If `config.enabled` is `false`, the task ends at once.
pub fn start(
    state: AppState,
    config: &SchedulerConfig,
    ready: impl std::future::Future<Output = ()> + Send + 'static,
) -> SchedulerHandle {
    let scheduler = Scheduler::new(state, config);
    let enabled = config.enabled;
    let stop = Arc::new(tokio::sync::Notify::new());
    let stopped = stop.clone();
    let task = tokio::spawn(async move {
        if !enabled {
            tracing::info!("the scheduler is turned off");
            return;
        }
        tokio::select! {
            () = ready => {}
            () = stopped.notified() => return,
        }
        scheduler.run_until(stopped.notified()).await;
    });
    SchedulerHandle { stop, task }
}

/// Start the scheduler loop on the current tokio runtime. Abort the handle to stop it.
///
/// If `config.enabled` is `false`, the task ends at once.
pub fn spawn(state: AppState, config: &SchedulerConfig) -> JoinHandle<()> {
    let scheduler = Scheduler::new(state, config);
    let enabled = config.enabled;
    tokio::spawn(async move {
        if !enabled {
            tracing::info!("the scheduler is turned off");
            return;
        }
        scheduler.run().await;
    })
}

/// Start a run now for `schedule` (`POST /schedules/{id}/run`).
///
/// A manual run follows `overlap` as the database reads it in the claim transaction: with
/// `skip` or `queue`, it fails with 409 while a run is open. With `parallel` it always starts. It does not change `next_run_at` or the queue.
/// A disabled schedule can run manually. The function returns when the session has the prompt.
pub async fn run_now(st: &AppState, schedule: &db::Schedule) -> ApiResult<db::ScheduleRun> {
    let planned_at = db::format_time(Utc::now());
    let run = st
        .db
        .claim_manual_run(&schedule.id, &planned_at, process_token())
        .await
        .map_err(|e| match e {
            db::DbError::NotFound => ApiErr::not_found("schedule"),
            other => other.into(),
        })?
        .ok_or_else(|| ApiErr::conflict("the schedule has a run that is not finished"))?;
    publish_run(st, &schedule.workspace_id, &run).await;
    match launcher::launch_run(st, schedule, &run, &perry_scheduler::SystemClock).await {
        Ok(()) => st
            .db
            .get_schedule_run(&run.id)
            .await?
            .ok_or_else(|| ApiErr::not_found("schedule run")),
        Err(error) => {
            runs::finish(st, &schedule.workspace_id, &run.id, "failed").await;
            Err(error.api)
        }
    }
}

/// A token that is new for each server process. Claims carry it, so recovery can tell the
/// claims of this process from the claims of an earlier one.
pub fn process_token() -> &'static str {
    static TOKEN: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    TOKEN.get_or_init(db::new_id)
}

/// Send `schedule_run` to the subscribers of the workspace and of the session of the run.
/// A run of a private schedule goes only to the owner of the schedule (design v10 section 2.2).
pub(crate) async fn publish_run(st: &AppState, workspace_id: &str, row: &db::ScheduleRun) {
    let Ok(view) = mapping::schedule_run(row) else {
        tracing::error!(run = %row.id, "cannot map a schedule run");
        return;
    };
    let Ok(workspace) = mapping::id::<WorkspaceId>(workspace_id) else {
        return;
    };
    let mut topics = vec![Topic::Workspace(workspace)];
    if let Some(session) = view.session_id {
        topics.push(Topic::Session(session));
    }
    let msg = ServerMsg::ScheduleRun { run: view };
    match st.db.get_schedule(&row.schedule_id).await {
        Ok(Some(schedule)) if schedule.private => {
            st.hub
                .publish_to_user(&schedule.created_by, workspace, &topics, &msg)
        }
        Ok(_) => st.hub.publish(workspace, &topics, &msg),
        // Do not tell anybody when the owner is not known.
        Err(error) => tracing::error!(%error, "cannot read the schedule of a run"),
    }
}
