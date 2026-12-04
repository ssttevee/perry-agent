//! Repositories for `schedules` and `schedule_runs`.

use sqlx::QueryBuilder;

use super::error::{DbError, Result};
use super::models::{
    NewSchedule, PlanCommitted, Schedule, ScheduleFilter, SchedulePlanCommit, ScheduleRun,
    UpdateSchedule, UpdateScheduleRun,
};
use super::{Db, new_id, now};

impl Db {
    /// Create a schedule. A project must belong to the same workspace.
    pub async fn create_schedule(&self, new: NewSchedule) -> Result<Schedule> {
        if let Some(project_id) = &new.project_id {
            self.ensure_project_in_workspace(project_id, &new.workspace_id)
                .await?;
        }
        Ok(sqlx::query_as(
            "INSERT INTO schedules (id, workspace_id, project_id, name, cron, timezone, prompt,
                                    model, worktree_mode, branch, overlap, catch_up, enabled,
                                    next_run_at, created_by, created_at, private)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?) RETURNING *",
        )
        .bind(new_id())
        .bind(&new.workspace_id)
        .bind(&new.project_id)
        .bind(&new.name)
        .bind(&new.cron)
        .bind(&new.timezone)
        .bind(&new.prompt)
        .bind(&new.model)
        .bind(new.worktree_mode)
        .bind(&new.branch)
        .bind(new.overlap)
        .bind(new.catch_up)
        .bind(new.enabled)
        .bind(&new.next_run_at)
        .bind(&new.created_by)
        .bind(now())
        .bind(new.private)
        .fetch_one(&self.pool)
        .await?)
    }

    async fn ensure_project_in_workspace(
        &self,
        project_id: &str,
        workspace_id: &str,
    ) -> Result<()> {
        let ok: Option<i64> =
            sqlx::query_scalar("SELECT 1 FROM projects WHERE id = ? AND workspace_id = ?")
                .bind(project_id)
                .bind(workspace_id)
                .fetch_optional(&self.pool)
                .await?;
        if ok.is_none() {
            return Err(DbError::Conflict(
                "the project does not belong to the workspace".into(),
            ));
        }
        Ok(())
    }

    /// Get a schedule by ID.
    pub async fn get_schedule(&self, id: &str) -> Result<Option<Schedule>> {
        Ok(sqlx::query_as("SELECT * FROM schedules WHERE id = ?")
            .bind(id)
            .fetch_optional(&self.pool)
            .await?)
    }

    /// List schedules. See [`ScheduleFilter`]. Order: `next_run_at` (empty last), then `id`.
    pub async fn list_schedules(&self, filter: ScheduleFilter) -> Result<Vec<Schedule>> {
        let mut q = QueryBuilder::new("SELECT * FROM schedules WHERE 1 = 1");
        if let Some(v) = &filter.workspace_id {
            q.push(" AND workspace_id = ").push_bind(v.clone());
        }
        if let Some(v) = &filter.project_id {
            q.push(" AND project_id = ").push_bind(v.clone());
        }
        if let Some(v) = filter.enabled {
            q.push(" AND enabled = ").push_bind(v);
        }
        if let Some(v) = &filter.due_before {
            q.push(" AND next_run_at IS NOT NULL AND next_run_at <= ")
                .push_bind(v.clone());
        }
        if let Some(viewer) = &filter.viewer {
            q.push(" AND (private = 0 OR created_by = ")
                .push_bind(viewer.clone());
            q.push(")");
        }
        q.push(" ORDER BY next_run_at IS NULL, next_run_at, id");
        Ok(q.build_query_as().fetch_all(&self.pool).await?)
    }

    /// Update a schedule. A `None` field keeps its value.
    pub async fn update_schedule(&self, id: &str, u: UpdateSchedule) -> Result<Schedule> {
        let mut tx = self.begin_write().await?;
        if let Some(Some(project_id)) = &u.project_id {
            let ok: Option<i64> = sqlx::query_scalar(
                "SELECT 1 FROM projects p JOIN schedules s ON s.workspace_id = p.workspace_id
                 WHERE p.id = ? AND s.id = ?",
            )
            .bind(project_id)
            .bind(id)
            .fetch_optional(&mut *tx)
            .await?;
            if ok.is_none() {
                return Err(DbError::Conflict(
                    "the project does not belong to the workspace".into(),
                ));
            }
        }
        let schedule = sqlx::query_as(
            "UPDATE schedules SET
                project_id = CASE WHEN ? THEN ? ELSE project_id END,
                name = COALESCE(?, name),
                cron = COALESCE(?, cron),
                timezone = COALESCE(?, timezone),
                prompt = COALESCE(?, prompt),
                model = CASE WHEN ? THEN ? ELSE model END,
                worktree_mode = COALESCE(?, worktree_mode),
                branch = CASE WHEN ? THEN ? ELSE branch END,
                overlap = COALESCE(?, overlap),
                catch_up = COALESCE(?, catch_up),
                enabled = COALESCE(?, enabled),
                next_run_at = CASE WHEN ? THEN ? ELSE next_run_at END,
                queued_at = CASE WHEN ? OR NOT COALESCE(?, enabled) THEN NULL ELSE queued_at END,
                revision = revision + 1,
                edit_revision = edit_revision + 1
             WHERE id = ? AND (? IS NULL OR edit_revision = ?) RETURNING *",
        )
        .bind(u.project_id.is_some())
        .bind(u.project_id.flatten())
        .bind(&u.name)
        .bind(&u.cron)
        .bind(&u.timezone)
        .bind(&u.prompt)
        .bind(u.model.is_some())
        .bind(u.model.flatten())
        .bind(u.worktree_mode)
        .bind(u.branch.is_some())
        .bind(u.branch.flatten())
        .bind(u.overlap)
        .bind(u.catch_up)
        .bind(u.enabled)
        .bind(u.next_run_at.is_some())
        .bind(u.next_run_at.flatten())
        .bind(u.cron.is_some() || u.timezone.is_some() || u.overlap.is_some())
        .bind(u.enabled)
        .bind(id)
        .bind(u.expected_revision)
        .bind(u.expected_revision)
        .fetch_optional(&mut *tx)
        .await?;
        let Some(schedule) = schedule else {
            // The row is missing, or its `edit_revision` is another value.
            let exists: Option<i64> = sqlx::query_scalar("SELECT 1 FROM schedules WHERE id = ?")
                .bind(id)
                .fetch_optional(&mut *tx)
                .await?;
            return Err(if exists.is_some() {
                DbError::RevisionMismatch
            } else {
                DbError::NotFound
            });
        };
        tx.commit().await?;
        Ok(schedule)
    }

    /// Delete a schedule and its runs. The sessions of the runs stay.
    pub async fn delete_schedule(&self, id: &str) -> Result<()> {
        let done = sqlx::query("DELETE FROM schedules WHERE id = ?")
            .bind(id)
            .execute(&self.pool)
            .await?;
        if done.rows_affected() == 0 {
            return Err(DbError::NotFound);
        }
        Ok(())
    }

    /// Claim one due run in one atomic step (for the scheduler loop, WI-016).
    ///
    /// The schedule must still have `next_run_at == expected_next_run_at` and be enabled.
    /// Then the function sets `next_run_at` to `new_next_run_at` and creates a run with
    /// `planned_at = expected_next_run_at`. It returns `None` when another caller was first.
    ///
    /// To link a session and its run: create the run here, create the session with
    /// `schedule_run_id`, then call [`Db::update_schedule_run`] with the `session_id`.
    pub async fn claim_schedule_run(
        &self,
        schedule_id: &str,
        expected_next_run_at: &str,
        new_next_run_at: Option<&str>,
    ) -> Result<Option<ScheduleRun>> {
        let mut tx = self.begin_write().await?;
        let done = sqlx::query(
            "UPDATE schedules SET next_run_at = ?
             WHERE id = ? AND enabled = 1 AND next_run_at = ?",
        )
        .bind(new_next_run_at)
        .bind(schedule_id)
        .bind(expected_next_run_at)
        .execute(&mut *tx)
        .await?;
        if done.rows_affected() == 0 {
            return Ok(None);
        }
        let run = sqlx::query_as(
            "INSERT INTO schedule_runs (id, schedule_id, planned_at) VALUES (?, ?, ?) RETURNING *",
        )
        .bind(new_id())
        .bind(schedule_id)
        .bind(expected_next_run_at)
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(Some(run))
    }

    /// Create a run without the claim step (for "run now" and tests).
    pub async fn create_schedule_run(
        &self,
        schedule_id: &str,
        planned_at: &str,
    ) -> Result<ScheduleRun> {
        Ok(sqlx::query_as(
            "INSERT INTO schedule_runs (id, schedule_id, planned_at) VALUES (?, ?, ?) RETURNING *",
        )
        .bind(new_id())
        .bind(schedule_id)
        .bind(planned_at)
        .fetch_one(&self.pool)
        .await?)
    }

    /// Get a run by ID.
    pub async fn get_schedule_run(&self, id: &str) -> Result<Option<ScheduleRun>> {
        Ok(sqlx::query_as("SELECT * FROM schedule_runs WHERE id = ?")
            .bind(id)
            .fetch_optional(&self.pool)
            .await?)
    }

    /// List the runs of a schedule, newest first. `open_only` keeps runs with no `finished_at`.
    pub async fn list_schedule_runs(
        &self,
        schedule_id: &str,
        open_only: bool,
        limit: Option<i64>,
    ) -> Result<Vec<ScheduleRun>> {
        Ok(sqlx::query_as(
            "SELECT * FROM schedule_runs
             WHERE schedule_id = ? AND (NOT ? OR finished_at IS NULL)
             ORDER BY planned_at DESC, id DESC LIMIT ?",
        )
        .bind(schedule_id)
        .bind(open_only)
        .bind(limit.unwrap_or(-1))
        .fetch_all(&self.pool)
        .await?)
    }

    /// Update a run. A `None` field keeps its value. A new `session_id` must belong to the
    /// same workspace as the schedule, and the session must not link to another run.
    pub async fn update_schedule_run(&self, id: &str, u: UpdateScheduleRun) -> Result<ScheduleRun> {
        let mut tx = self.begin_write().await?;
        if let Some(Some(session_id)) = &u.session_id {
            let linked_run: Option<Option<String>> =
                sqlx::query_scalar("SELECT schedule_run_id FROM sessions WHERE id = ?")
                    .bind(session_id)
                    .fetch_optional(&mut *tx)
                    .await?;
            let linked_run = linked_run.ok_or(DbError::NotFound)?;
            if linked_run.as_deref().is_some_and(|r| r != id) {
                return Err(DbError::Conflict(
                    "the session links to another schedule run".into(),
                ));
            }
            let session_ws: Option<(String, Option<String>)> =
                sqlx::query_as("SELECT workspace_id, project_id FROM sessions WHERE id = ?")
                    .bind(session_id)
                    .fetch_optional(&mut *tx)
                    .await?;
            let (ws, project) = session_ws.ok_or(DbError::NotFound)?;
            super::sessions::check_run_matches(&mut tx, id, &ws, project.as_deref()).await?;
        }
        let run = sqlx::query_as(
            "UPDATE schedule_runs SET
                session_id = CASE WHEN ? THEN ? ELSE session_id END,
                started_at = CASE WHEN ? THEN ? ELSE started_at END,
                finished_at = CASE WHEN ? THEN ? ELSE finished_at END,
                outcome = CASE WHEN ? THEN ? ELSE outcome END
             WHERE id = ? RETURNING *",
        )
        .bind(u.session_id.is_some())
        .bind(u.session_id.flatten())
        .bind(u.started_at.is_some())
        .bind(u.started_at.flatten())
        .bind(u.finished_at.is_some())
        .bind(u.finished_at.flatten())
        .bind(u.outcome.is_some())
        .bind(u.outcome.flatten())
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(DbError::NotFound)?;
        tx.commit().await?;
        Ok(run)
    }

    /// Delete a run. The session of the run stays.
    pub async fn delete_schedule_run(&self, id: &str) -> Result<()> {
        let done = sqlx::query("DELETE FROM schedule_runs WHERE id = ?")
            .bind(id)
            .execute(&self.pool)
            .await?;
        if done.rows_affected() == 0 {
            return Err(DbError::NotFound);
        }
        Ok(())
    }

    /// List the schedules that need a scheduler decision at `now`, with the number of open
    /// runs of each. `now` uses the storage time format.
    ///
    /// An enabled schedule is due when `next_run_at` is empty or at most `now`, or when it has a
    /// queued run. A disabled schedule is listed while it keeps a plan or a queued run.
    pub async fn list_due_schedules(&self, now: &str) -> Result<Vec<(Schedule, i64)>> {
        let rows: Vec<Schedule> = sqlx::query_as(
            "SELECT * FROM schedules
             WHERE (enabled = 1 AND (next_run_at IS NULL OR next_run_at <= ? OR queued_at IS NOT NULL))
                OR (enabled = 0 AND (next_run_at IS NOT NULL OR queued_at IS NOT NULL))
             ORDER BY next_run_at IS NULL, next_run_at, id",
        )
        .bind(now)
        .fetch_all(&self.pool)
        .await?;
        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            let open = self.count_open_runs(&row.id).await?;
            out.push((row, open));
        }
        Ok(out)
    }

    /// Count the runs of a schedule that have no `finished_at`.
    pub async fn count_open_runs(&self, schedule_id: &str) -> Result<i64> {
        Ok(sqlx::query_scalar(
            "SELECT COUNT(*) FROM schedule_runs WHERE schedule_id = ? AND finished_at IS NULL",
        )
        .bind(schedule_id)
        .fetch_one(&self.pool)
        .await?)
    }

    /// List the open runs of all schedules, oldest first.
    pub async fn list_open_runs(&self) -> Result<Vec<ScheduleRun>> {
        Ok(sqlx::query_as(
            "SELECT * FROM schedule_runs WHERE finished_at IS NULL ORDER BY planned_at, id",
        )
        .fetch_all(&self.pool)
        .await?)
    }

    /// Find the session of a run by `sessions.schedule_run_id`.
    pub async fn get_session_of_run(&self, run_id: &str) -> Result<Option<super::Session>> {
        Ok(
            sqlx::query_as("SELECT * FROM sessions WHERE schedule_run_id = ? LIMIT 1")
                .bind(run_id)
                .fetch_optional(&self.pool)
                .await?,
        )
    }

    /// Apply a scheduler decision in one transaction (for the scheduler loop, WI-016).
    ///
    /// The function compares `revision`, `next_run_at`, `queued_at` and the open run count with
    /// the expected values. On a mismatch it changes nothing and returns `None`. Otherwise it
    /// stores the new plan, bumps `revision`, creates one open run for each entry of `starts`
    /// and one finished run (outcome `skipped`) for each entry of `skipped`. It returns the
    /// new runs (`started` in the order of `starts`).
    pub async fn commit_schedule_plan(
        &self,
        schedule_id: &str,
        c: SchedulePlanCommit,
    ) -> Result<Option<PlanCommitted>> {
        let mut tx = self.begin_write().await?;
        let done = sqlx::query(
            "UPDATE schedules SET next_run_at = ?, queued_at = ?, revision = revision + 1
             WHERE id = ? AND revision = ? AND next_run_at IS ? AND queued_at IS ?
               AND (SELECT COUNT(*) FROM schedule_runs
                    WHERE schedule_id = schedules.id AND finished_at IS NULL) = ?",
        )
        .bind(&c.new_next_run_at)
        .bind(&c.new_queued_at)
        .bind(schedule_id)
        .bind(c.expected_revision)
        .bind(&c.expected_next_run_at)
        .bind(&c.expected_queued_at)
        .bind(c.expected_open_runs)
        .execute(&mut *tx)
        .await?;
        if done.rows_affected() == 0 {
            return Ok(None);
        }
        let finished = now();
        let mut skipped = Vec::with_capacity(c.skipped.len());
        for planned_at in &c.skipped {
            let run = sqlx::query_as(
                "INSERT INTO schedule_runs (id, schedule_id, planned_at, finished_at, outcome)
                 VALUES (?, ?, ?, ?, 'skipped') RETURNING *",
            )
            .bind(new_id())
            .bind(schedule_id)
            .bind(planned_at)
            .bind(&finished)
            .fetch_one(&mut *tx)
            .await?;
            skipped.push(run);
        }
        let mut runs = Vec::with_capacity(c.starts.len());
        for planned_at in &c.starts {
            let run = sqlx::query_as(
                "INSERT INTO schedule_runs (id, schedule_id, planned_at, claimed_by)
                 VALUES (?, ?, ?, ?) RETURNING *",
            )
            .bind(new_id())
            .bind(schedule_id)
            .bind(planned_at)
            .bind(&c.claimed_by)
            .fetch_one(&mut *tx)
            .await?;
            runs.push(run);
        }
        tx.commit().await?;
        Ok(Some(PlanCommitted {
            started: runs,
            skipped,
        }))
    }

    /// Create a manual run ("run now") in one transaction.
    ///
    /// The function reads `overlap` in the same transaction. With `overlap` other than
    /// `parallel`, it returns `None` when the schedule has an open run.
    /// It bumps `revision`, so a tick that read the schedule earlier gets a conflict.
    pub async fn claim_manual_run(
        &self,
        schedule_id: &str,
        planned_at: &str,
        claimed_by: &str,
    ) -> Result<Option<ScheduleRun>> {
        let mut tx = self.begin_write().await?;
        let done = sqlx::query(
            "UPDATE schedules SET revision = revision + 1
             WHERE id = ? AND (overlap = 'parallel' OR NOT EXISTS
                (SELECT 1 FROM schedule_runs
                 WHERE schedule_id = schedules.id AND finished_at IS NULL))",
        )
        .bind(schedule_id)
        .execute(&mut *tx)
        .await?;
        if done.rows_affected() == 0 {
            let exists: Option<i64> = sqlx::query_scalar("SELECT 1 FROM schedules WHERE id = ?")
                .bind(schedule_id)
                .fetch_optional(&mut *tx)
                .await?;
            return match exists {
                Some(_) => Ok(None),
                None => Err(DbError::NotFound),
            };
        }
        let run = sqlx::query_as(
            "INSERT INTO schedule_runs (id, schedule_id, planned_at, claimed_by)
             VALUES (?, ?, ?, ?) RETURNING *",
        )
        .bind(new_id())
        .bind(schedule_id)
        .bind(planned_at)
        .bind(claimed_by)
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(Some(run))
    }

    /// Finish an open run. The first call wins. It returns `None` when the run is missing or
    /// already finished.
    pub async fn finish_schedule_run(
        &self,
        id: &str,
        outcome: &str,
    ) -> Result<Option<ScheduleRun>> {
        Ok(sqlx::query_as(
            "UPDATE schedule_runs SET finished_at = ?, outcome = ?
             WHERE id = ? AND finished_at IS NULL RETURNING *",
        )
        .bind(now())
        .bind(outcome)
        .bind(id)
        .fetch_optional(&self.pool)
        .await?)
    }
}
