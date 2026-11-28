//! Startup recovery and the code that finishes runs.

use chrono::{DateTime, Utc};
use perry_protocol::SessionStatus as WireStatus;

use super::{Scheduler, publish_run};
use crate::api::{AppState, RunnerEvent};
use crate::db::{self, SessionStatus, UpdateScheduleRun};

/// Finish an open run with `outcome` and tell the clients. The first call wins.
pub(crate) async fn finish(st: &AppState, workspace_id: &str, run_id: &str, outcome: &str) {
    match st.db.finish_schedule_run(run_id, outcome).await {
        Ok(Some(run)) => publish_run(st, workspace_id, &run),
        Ok(None) => {}
        Err(error) => tracing::error!(%error, run = run_id, "cannot finish a schedule run"),
    }
}

fn from_wire(status: WireStatus) -> SessionStatus {
    match status {
        WireStatus::Idle => SessionStatus::Idle,
        WireStatus::Running => SessionStatus::Running,
        WireStatus::WaitingUi => SessionStatus::WaitingUi,
        WireStatus::Error => SessionStatus::Error,
        WireStatus::Stopped => SessionStatus::Stopped,
    }
}

impl Scheduler {
    fn seen(&self) -> std::sync::MutexGuard<'_, std::collections::HashSet<String>> {
        self.seen_running.lock().unwrap_or_else(|e| e.into_inner())
    }

    async fn workspace_of(&self, run: &db::ScheduleRun) -> Option<String> {
        match self.state.db.get_schedule(&run.schedule_id).await {
            Ok(Some(schedule)) => Some(schedule.workspace_id),
            Ok(None) => None,
            Err(error) => {
                tracing::error!(%error, "cannot load a schedule");
                None
            }
        }
    }

    /// Finish the runs whose session settled. It reads the status of each started, open run.
    ///
    /// Runs without `started_at` are still in the launch step. This function does not touch them.
    pub(crate) async fn reconcile(&self) {
        let runs = match self.state.db.list_open_runs().await {
            Ok(runs) => runs,
            Err(error) => {
                tracing::error!(%error, "cannot list open runs");
                return;
            }
        };
        for run in runs.iter().filter(|r| r.started_at.is_some()) {
            let status = match &run.session_id {
                None => None,
                Some(id) => match self.state.db.get_session(id).await {
                    Ok(Some(session)) if session.archived_at.is_none() => Some(session.status),
                    Ok(_) => None,
                    Err(error) => {
                        tracing::error!(%error, "cannot load a session");
                        continue;
                    }
                },
            };
            self.settle(run, status).await;
        }
    }

    /// Apply a session status to a started, open run. `None` means the session is gone.
    async fn settle(&self, run: &db::ScheduleRun, status: Option<SessionStatus>) {
        let outcome = match status {
            None => "cancelled",
            Some(SessionStatus::Running | SessionStatus::WaitingUi) => {
                self.seen().insert(run.id.clone());
                return;
            }
            Some(SessionStatus::Error | SessionStatus::Stopped) => "failed",
            Some(SessionStatus::Idle) => {
                if self.seen().contains(&run.id) || self.unseen_timeout_passed(run) {
                    "success"
                } else {
                    return;
                }
            }
        };
        if let Some(workspace) = self.workspace_of(run).await {
            finish(&self.state, &workspace, &run.id, outcome).await;
        }
        self.seen().remove(&run.id);
    }

    fn unseen_timeout_passed(&self, run: &db::ScheduleRun) -> bool {
        let Some(started) = run
            .started_at
            .as_deref()
            .and_then(|t| DateTime::parse_from_rfc3339(t).ok())
            .map(|t| t.with_timezone(&Utc))
        else {
            return true;
        };
        let limit = chrono::Duration::seconds(
            i64::try_from(self.config.unseen_run_timeout_secs).unwrap_or(i64::MAX / 1000),
        );
        self.clock.now() - started >= limit
    }

    /// React to a runner state event. It finishes the run of the session without a delay.
    pub(crate) async fn on_runner_event(&self, event: RunnerEvent) {
        let RunnerEvent::SessionState {
            session_id, status, ..
        } = event
        else {
            return;
        };
        let session = match self.state.db.get_session(&session_id.to_string()).await {
            Ok(Some(session)) => session,
            Ok(None) => return,
            Err(error) => {
                tracing::error!(%error, "cannot load a session");
                return;
            }
        };
        let Some(run_id) = session.schedule_run_id else {
            return;
        };
        match self.state.db.get_schedule_run(&run_id).await {
            Ok(Some(run)) if run.finished_at.is_none() && run.started_at.is_some() => {
                self.settle(&run, Some(from_wire(status))).await;
            }
            Ok(_) => {}
            Err(error) => tracing::error!(%error, "cannot load a schedule run"),
        }
    }
}

/// Close the stale runs of an earlier process (design section 12, WI-006 follow-up).
///
/// - A run with no `started_at` did not finish its launch. The server stopped during the launch.
///   If a session with this `schedule_run_id` exists, the function links it to the run, so the
///   user can find it. The run ends as `failed`. The scheduler does not start it again, because
///   pi may already have the prompt.
/// - A run planned after the scheduler was made is a manual run in progress. The function skips it.
/// - A started run stays open. The scheduler assumes its session ran (`seen_running`), so the
///   next status check can finish it.
pub(crate) async fn recover(s: &Scheduler) {
    let runs = match s.state.db.list_open_runs().await {
        Ok(runs) => runs,
        Err(error) => {
            tracing::error!(%error, "cannot list open runs for recovery");
            return;
        }
    };
    for run in runs {
        if run.started_at.is_some() {
            s.seen().insert(run.id.clone());
            continue;
        }
        // A manual run that the API claimed after this scheduler was made is not stale.
        let planned = DateTime::parse_from_rfc3339(&run.planned_at).map(|t| t.with_timezone(&Utc));
        if planned.is_ok_and(|t| t >= s.created_at) {
            continue;
        }
        if run.session_id.is_none() {
            match s.state.db.get_session_of_run(&run.id).await {
                Ok(Some(session)) => {
                    let link = UpdateScheduleRun {
                        session_id: Some(Some(session.id)),
                        ..Default::default()
                    };
                    if let Err(error) = s.state.db.update_schedule_run(&run.id, link).await {
                        tracing::warn!(%error, run = %run.id, "cannot link an orphan session");
                    }
                }
                Ok(None) => {}
                Err(error) => tracing::error!(%error, "cannot look for an orphan session"),
            }
        }
        tracing::warn!(run = %run.id, "closing a run that did not start before the last stop");
        if let Some(workspace) = s.workspace_of(&run).await {
            finish(&s.state, &workspace, &run.id, "failed").await;
        }
    }
}
