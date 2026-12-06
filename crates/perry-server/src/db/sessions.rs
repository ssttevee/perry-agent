//! Repositories for `sessions` and `session_prompts`.

use sqlx::QueryBuilder;

use super::enums::PromptKind;
use super::enums::{SessionStatus, SessionTrigger};
use super::error::{DbError, Result};
use super::models::{
    DelegateFilter, ImportLink, NewDelegateSession, NewImport, NewSession, NewSideChatSession,
    Session, SessionFilter, SessionPrompt, UpdateSession,
};
use super::{Db, new_id, now};

/// Check the link of an imported session inside the transaction of its insert. The parent
/// must exist in the same workspace and project. A delegate or a side chat needs a parent that
/// is not a child and, unless the new row is archived, a parent that is not archived. The
/// trigger of the new row must fit the link.
async fn check_import_link(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    new: &NewSession,
    link: &ImportLink,
    archived: bool,
) -> Result<()> {
    let (parent_id, expected) = match link {
        ImportLink::Delegate {
            parent_session_id, ..
        } => (parent_session_id, SessionTrigger::Delegate),
        ImportLink::SideChat {
            parent_session_id, ..
        } => (parent_session_id, SessionTrigger::SideChat),
        ImportLink::Fork { forked_from } => (forked_from, SessionTrigger::Manual),
    };
    if new.trigger != expected {
        return Err(DbError::Conflict(
            "the trigger does not fit the import link".into(),
        ));
    }
    let parent: Session = sqlx::query_as("SELECT * FROM sessions WHERE id = ?")
        .bind(parent_id)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(DbError::NotFound)?;
    if parent.workspace_id != new.workspace_id || parent.project_id != new.project_id {
        return Err(DbError::Conflict(
            "the parent session is in another workspace or project".into(),
        ));
    }
    if parent.parent_session_id.is_some() {
        return Err(DbError::Conflict(
            "a delegate or side chat cannot be a parent".into(),
        ));
    }
    if !matches!(link, ImportLink::Fork { .. }) && parent.archived_at.is_some() && !archived {
        return Err(DbError::Conflict("the parent session is archived".into()));
    }
    Ok(())
}

impl Db {
    /// Create a session. With a project, the workspace must be the one of the project. A
    /// chat (no project) has no worktree.
    /// The worktree and the schedule run must exist. The worktree must belong to the project.
    pub async fn create_session(&self, new: NewSession) -> Result<Session> {
        self.insert_session(new, None).await
    }

    /// Make an imported session (WI-129) in one step: the row has its pi session file, its
    /// original times and its identity, so no reader sees it half done. A session of the same
    /// workspace with the same `imported_from` gives `DbError::Conflict`.
    pub async fn create_imported_session(
        &self,
        new: NewSession,
        import: NewImport,
    ) -> Result<Session> {
        self.insert_session(new, Some(import)).await
    }

    /// The session that was imported from this identity in a workspace.
    pub async fn get_session_by_imported_from(
        &self,
        workspace_id: &str,
        imported_from: &str,
    ) -> Result<Option<Session>> {
        Ok(
            sqlx::query_as("SELECT * FROM sessions WHERE workspace_id = ? AND imported_from = ?")
                .bind(workspace_id)
                .bind(imported_from)
                .fetch_optional(&self.pool)
                .await?,
        )
    }

    /// Give an imported session the data of a new import of the same thread (WI-153): the
    /// title, the source, and the original times. The id, `imported_from`, the links, the
    /// worktree, the archive state and the pi session file stay as they are.
    pub async fn replace_imported_session(
        &self,
        id: &str,
        title: &str,
        imported_source: &str,
        created_at: &str,
        last_activity_at: &str,
    ) -> Result<Session> {
        sqlx::query_as(
            "UPDATE sessions SET
                rev = rev + 1,
                title = ?1,
                imported_source = ?2,
                created_at = ?3,
                last_activity_at = ?4
             WHERE id = ?5 AND imported_from IS NOT NULL RETURNING *",
        )
        .bind(title)
        .bind(imported_source)
        .bind(created_at)
        .bind(last_activity_at)
        .bind(id)
        .fetch_optional(&self.pool)
        .await?
        .ok_or(DbError::NotFound)
    }

    async fn insert_session(&self, new: NewSession, import: Option<NewImport>) -> Result<Session> {
        let mut tx = self.begin_write().await?;
        let workspace_id = new.workspace_id.clone();
        match &new.project_id {
            Some(project_id) => {
                let project_ws: String =
                    sqlx::query_scalar("SELECT workspace_id FROM projects WHERE id = ?")
                        .bind(project_id)
                        .fetch_optional(&mut *tx)
                        .await?
                        .ok_or(DbError::NotFound)?;
                if project_ws != workspace_id {
                    return Err(DbError::Conflict(
                        "the project belongs to another workspace".into(),
                    ));
                }
            }
            None => {
                let ws: Option<i64> = sqlx::query_scalar("SELECT 1 FROM workspaces WHERE id = ?")
                    .bind(&workspace_id)
                    .fetch_optional(&mut *tx)
                    .await?;
                if ws.is_none() {
                    return Err(DbError::NotFound);
                }
                if new.worktree_id.is_some() {
                    return Err(DbError::Conflict("a chat has no worktree".into()));
                }
            }
        }
        if let Some(worktree_id) = &new.worktree_id {
            let ok: Option<i64> =
                sqlx::query_scalar("SELECT 1 FROM worktrees WHERE id = ? AND project_id = ?")
                    .bind(worktree_id)
                    .bind(&new.project_id)
                    .fetch_optional(&mut *tx)
                    .await?;
            if ok.is_none() {
                return Err(DbError::Conflict(
                    "the worktree does not belong to the project".into(),
                ));
            }
        }
        if let Some(run_id) = &new.schedule_run_id {
            check_run_matches(&mut tx, run_id, &workspace_id, new.project_id.as_deref()).await?;
        }
        let now = now();
        let (created_at, last_activity_at) = match &import {
            Some(i) => (i.created_at.clone(), i.last_activity_at.clone()),
            None => (now.clone(), now.clone()),
        };
        let link = import.as_ref().and_then(|i| i.link.as_ref());
        if let Some(link) = link {
            let archived = import.as_ref().is_some_and(|i| i.archived);
            check_import_link(&mut tx, &new, link, archived).await?;
        }
        let (parent_id, delegate_key, fork_entry_id, forked_from) = match link {
            None => (None, None, None, None),
            Some(ImportLink::Delegate {
                parent_session_id,
                delegate_key,
            }) => (Some(parent_session_id), Some(delegate_key), None, None),
            Some(ImportLink::SideChat {
                parent_session_id,
                fork_entry_id,
            }) => (Some(parent_session_id), None, Some(fork_entry_id), None),
            Some(ImportLink::Fork { forked_from }) => (None, None, None, Some(forked_from)),
        };
        let session: Session = sqlx::query_as(
            "INSERT INTO sessions (id, workspace_id, project_id, title, cwd, worktree_id, model,
                                   trigger, schedule_run_id, created_by, created_at,
                                   last_activity_at, client_request_id, parent_session_id,
                                   delegate_key, fork_entry_id, forked_from, private)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?) RETURNING *",
        )
        .bind(new_id())
        .bind(&workspace_id)
        .bind(&new.project_id)
        .bind(&new.title)
        .bind(&new.cwd)
        .bind(&new.worktree_id)
        .bind(&new.model)
        .bind(new.trigger)
        .bind(&new.schedule_run_id)
        .bind(&new.created_by)
        .bind(&created_at)
        .bind(&last_activity_at)
        .bind(&new.client_request_id)
        .bind(parent_id)
        .bind(delegate_key)
        .bind(fork_entry_id)
        .bind(forked_from)
        .bind(new.private)
        .fetch_one(&mut *tx)
        .await?;
        let session = match import {
            Some(import) => {
                // No pi process runs for an imported session. `ensure_started` starts one
                // on the first read or prompt, as for each other stopped session.
                let status = SessionStatus::Stopped;
                sqlx::query_as(
                    "UPDATE sessions SET pi_session_id = ?, pi_session_file = ?, status = ?,
                            archived_at = ?, imported_from = ?, imported_source = ?
                     WHERE id = ? RETURNING *",
                )
                .bind(&import.pi_session_id)
                .bind(&import.pi_session_file)
                .bind(status)
                .bind(import.archived.then(|| now.clone()))
                .bind(&import.imported_from)
                .bind(&import.imported_source)
                .bind(&session.id)
                .fetch_one(&mut *tx)
                .await?
            }
            None => session,
        };
        tx.commit().await?;
        Ok(session)
    }

    /// Keep (or clear) the error of the first step of a create call. A repeated create call
    /// returns it.
    pub async fn set_create_error(&self, id: &str, error: Option<&str>) -> Result<()> {
        sqlx::query("UPDATE sessions SET rev = rev + 1, create_error = ? WHERE id = ?")
            .bind(error)
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// The error of the first step of the create call of a session, if it failed.
    pub async fn get_create_error(&self, id: &str) -> Result<Option<String>> {
        Ok(
            sqlx::query_scalar("SELECT create_error FROM sessions WHERE id = ?")
                .bind(id)
                .fetch_optional(&self.pool)
                .await?
                .flatten(),
        )
    }

    /// Get the session that a user made with a `client_request_id`.
    pub async fn get_session_by_client_request(
        &self,
        user_id: &str,
        client_request_id: &str,
    ) -> Result<Option<Session>> {
        Ok(
            sqlx::query_as("SELECT * FROM sessions WHERE created_by = ? AND client_request_id = ?")
                .bind(user_id)
                .bind(client_request_id)
                .fetch_optional(&self.pool)
                .await?,
        )
    }

    /// Create a delegate session of a parent, or find the one that has the same
    /// `delegate_key`. Returns the row and `true` when the row is new.
    ///
    /// The parent must exist, must not be archived and must not be a delegate. A key that
    /// exists already returns its row, also when the parent is archived now.
    pub async fn create_delegate_session(
        &self,
        new: NewDelegateSession,
    ) -> Result<(Session, bool)> {
        let mut tx = self.begin_write().await?;
        let existing: Option<Session> =
            sqlx::query_as("SELECT * FROM sessions WHERE delegate_key = ?")
                .bind(&new.delegate_key)
                .fetch_optional(&mut *tx)
                .await?;
        if let Some(row) = existing {
            if row.parent_session_id.as_deref() != Some(new.parent_session_id.as_str()) {
                return Err(DbError::Conflict(
                    "the delegate key belongs to another parent".into(),
                ));
            }
            return Ok((row, false));
        }
        let parent: Session = sqlx::query_as("SELECT * FROM sessions WHERE id = ?")
            .bind(&new.parent_session_id)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or(DbError::NotFound)?;
        if parent.archived_at.is_some() {
            return Err(DbError::Conflict("the parent session is archived".into()));
        }
        if parent.parent_session_id.is_some() || parent.trigger == SessionTrigger::Delegate {
            return Err(DbError::Conflict(
                "a delegate cannot start delegates".into(),
            ));
        }
        let now = now();
        let session = sqlx::query_as(
            "INSERT INTO sessions (id, workspace_id, project_id, title, cwd, worktree_id, model,
                                   trigger, created_by, created_at, last_activity_at,
                                   parent_session_id, delegate_key, private)
             VALUES (?, ?, ?, ?, ?, NULL, ?, ?, ?, ?, ?, ?, ?, ?) RETURNING *",
        )
        .bind(new_id())
        .bind(&parent.workspace_id)
        .bind(&parent.project_id)
        .bind(&new.title)
        .bind(&parent.cwd)
        // No model in the request: the delegate uses the model of its parent.
        .bind(new.model.as_ref().or(parent.model.as_ref()))
        .bind(SessionTrigger::Delegate)
        .bind(&parent.created_by)
        .bind(&now)
        .bind(&now)
        .bind(&parent.id)
        .bind(&new.delegate_key)
        .bind(parent.private)
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok((session, true))
    }

    /// Create a side chat of a parent, or find the one that a `client_request_id` made.
    /// Returns the row and `true` when the row is new.
    ///
    /// The parent must exist, must not be archived and must not be a child. A key that exists
    /// returns its row (the caller checks that it belongs to this parent). The new row has the
    /// workspace, project, `cwd` and model of the parent, and no worktree.
    pub async fn create_side_chat_session(
        &self,
        new: NewSideChatSession,
    ) -> Result<(Session, bool)> {
        let mut tx = self.begin_write().await?;
        if let Some(key) = &new.client_request_id {
            let existing: Option<Session> = sqlx::query_as(
                "SELECT * FROM sessions WHERE created_by = ? AND client_request_id = ?",
            )
            .bind(&new.created_by)
            .bind(key)
            .fetch_optional(&mut *tx)
            .await?;
            if let Some(row) = existing {
                return Ok((row, false));
            }
        }
        let parent: Session = sqlx::query_as("SELECT * FROM sessions WHERE id = ?")
            .bind(&new.parent_session_id)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or(DbError::NotFound)?;
        if parent.archived_at.is_some() {
            return Err(DbError::Conflict("the parent session is archived".into()));
        }
        if parent.parent_session_id.is_some() {
            return Err(DbError::Conflict(
                "a delegate or side chat cannot have a side chat".into(),
            ));
        }
        let now = now();
        let session = sqlx::query_as(
            "INSERT INTO sessions (id, workspace_id, project_id, title, cwd, worktree_id, model,
                                   trigger, created_by, created_at, last_activity_at,
                                   parent_session_id, client_request_id, private)
             VALUES (?, ?, ?, 'Side chat ' || ((SELECT COUNT(*) FROM sessions
                         WHERE parent_session_id = ? AND trigger = 'side_chat') + 1),
                     ?, NULL, ?, ?, ?, ?, ?, ?, ?, ?) RETURNING *",
        )
        .bind(new_id())
        .bind(&parent.workspace_id)
        .bind(&parent.project_id)
        .bind(&parent.id)
        .bind(&parent.cwd)
        .bind(&parent.model)
        .bind(SessionTrigger::SideChat)
        .bind(&new.created_by)
        .bind(&now)
        .bind(&now)
        .bind(&parent.id)
        .bind(&new.client_request_id)
        .bind(parent.private)
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok((session, true))
    }

    /// Get a session by ID. Archived sessions are included.
    pub async fn get_session(&self, id: &str) -> Result<Option<Session>> {
        Ok(sqlx::query_as("SELECT * FROM sessions WHERE id = ?")
            .bind(id)
            .fetch_optional(&self.pool)
            .await?)
    }

    /// Get a session by its pi session ID.
    pub async fn get_session_by_pi_id(
        &self,
        workspace_id: &str,
        pi_session_id: &str,
    ) -> Result<Option<Session>> {
        Ok(
            sqlx::query_as("SELECT * FROM sessions WHERE workspace_id = ? AND pi_session_id = ?")
                .bind(workspace_id)
                .bind(pi_session_id)
                .fetch_optional(&self.pool)
                .await?,
        )
    }

    /// List sessions. See [`SessionFilter`] for the filters and the order.
    pub async fn list_sessions(&self, filter: SessionFilter) -> Result<Vec<Session>> {
        let mut q = QueryBuilder::new("SELECT * FROM sessions WHERE 1 = 1");
        if let Some(v) = &filter.workspace_id {
            q.push(" AND workspace_id = ").push_bind(v.clone());
        }
        if let Some(v) = &filter.project_id {
            q.push(" AND project_id = ").push_bind(v.clone());
        }
        if let Some(v) = filter.status {
            q.push(" AND status = ").push_bind(v);
        }
        if let Some(v) = filter.trigger {
            q.push(" AND trigger = ").push_bind(v);
        }
        match &filter.delegates {
            DelegateFilter::Include => {}
            DelegateFilter::Exclude => {
                q.push(" AND parent_session_id IS NULL");
            }
            DelegateFilter::Of(parent) => {
                q.push(" AND parent_session_id = ")
                    .push_bind(parent.clone());
            }
        }
        if let Some(viewer) = &filter.viewer {
            q.push(" AND (private = 0 OR created_by = ")
                .push_bind(viewer.clone());
            q.push(")");
        }
        if filter.archived == Some(true) {
            q.push(" AND archived_at IS NOT NULL");
        } else {
            q.push(" AND archived_at IS NULL");
        }
        q.push(" ORDER BY last_activity_at DESC, id DESC");
        // SQLite needs a LIMIT before an OFFSET. -1 means no limit.
        q.push(" LIMIT ").push_bind(filter.limit.unwrap_or(-1));
        q.push(" OFFSET ").push_bind(filter.offset.unwrap_or(0));
        Ok(q.build_query_as().fetch_all(&self.pool).await?)
    }

    /// The number of private sessions of other users in a workspace, for the list of an admin.
    /// The filter has the same meaning as for [`Db::list_sessions`] (`viewer` names the user
    /// whose own sessions do not count; `limit` and `offset` are ignored).
    pub async fn count_hidden_private(&self, filter: &SessionFilter, viewer: &str) -> Result<u64> {
        let mut q =
            QueryBuilder::new("SELECT COUNT(*) FROM sessions WHERE private = 1 AND created_by <> ");
        q.push_bind(viewer.to_owned());
        if let Some(v) = &filter.workspace_id {
            q.push(" AND workspace_id = ").push_bind(v.clone());
        }
        if let Some(v) = &filter.project_id {
            q.push(" AND project_id = ").push_bind(v.clone());
        }
        if let Some(v) = filter.status {
            q.push(" AND status = ").push_bind(v);
        }
        if let Some(v) = filter.trigger {
            q.push(" AND trigger = ").push_bind(v);
        }
        match &filter.delegates {
            DelegateFilter::Include => {}
            DelegateFilter::Exclude => {
                q.push(" AND parent_session_id IS NULL");
            }
            DelegateFilter::Of(parent) => {
                q.push(" AND parent_session_id = ")
                    .push_bind(parent.clone());
            }
        }
        if filter.archived == Some(true) {
            q.push(" AND archived_at IS NOT NULL");
        } else {
            q.push(" AND archived_at IS NULL");
        }
        let n: i64 = q.build_query_scalar().fetch_one(&self.pool).await?;
        Ok(u64::try_from(n).unwrap_or(0))
    }

    /// Update a session. A `None` field keeps its value.
    ///
    /// A change of the status to `error` (from another status) adds 1 to `activity_rev` and
    /// sets `last_run_ended_at`. No other change touches them.
    pub async fn update_session(&self, id: &str, u: UpdateSession) -> Result<Session> {
        sqlx::query_as(
            "UPDATE sessions SET
                rev = rev + 1,
                pi_session_id = CASE WHEN ?1 THEN ?2 ELSE pi_session_id END,
                pi_session_file = CASE WHEN ?3 THEN ?4 ELSE pi_session_file END,
                title = CASE WHEN ?5 THEN ?6 ELSE title END,
                model = CASE WHEN ?7 THEN ?8 ELSE model END,
                activity_rev = activity_rev
                    + CASE WHEN ?9 = 'error' AND status <> 'error' THEN 1 ELSE 0 END,
                last_run_ended_at = CASE WHEN ?9 = 'error' AND status <> 'error'
                    THEN ?11 ELSE last_run_ended_at END,
                interrupted_at = CASE WHEN ?9 IN ('idle', 'running', 'waiting_ui') AND NOT ?17
                    THEN NULL ELSE interrupted_at END,
                interrupt_reason = CASE WHEN ?9 IN ('idle', 'running', 'waiting_ui') AND NOT ?17
                    THEN NULL ELSE interrupt_reason END,
                interrupted_turn_id = CASE WHEN ?9 IN ('idle', 'running', 'waiting_ui') AND NOT ?17
                    THEN NULL ELSE interrupted_turn_id END,
                interrupted_waiting_ui = CASE WHEN ?9 IN ('idle', 'running', 'waiting_ui') AND NOT ?17
                    THEN 0 ELSE interrupted_waiting_ui END,
                continue_state = CASE WHEN ?9 IN ('idle', 'running', 'waiting_ui') AND NOT ?17
                    THEN NULL ELSE continue_state END,
                status = COALESCE(?9, status),
                last_activity_at = COALESCE(?10, last_activity_at),
                fork_entry_id = CASE WHEN ?13 THEN ?14 ELSE fork_entry_id END,
                forked_from = CASE WHEN ?15 THEN ?16 ELSE forked_from END
             WHERE id = ?12 RETURNING *",
        )
        .bind(u.pi_session_id.is_some())
        .bind(u.pi_session_id.flatten())
        .bind(u.pi_session_file.is_some())
        .bind(u.pi_session_file.flatten())
        .bind(u.title.is_some())
        .bind(u.title.flatten())
        .bind(u.model.is_some())
        .bind(u.model.flatten())
        .bind(u.status)
        .bind(&u.last_activity_at)
        .bind(now())
        .bind(id)
        .bind(u.fork_entry_id.is_some())
        .bind(u.fork_entry_id.flatten())
        .bind(u.forked_from.is_some())
        .bind(u.forked_from.flatten())
        .bind(u.keep_interruption)
        .fetch_optional(&self.pool)
        .await?
        .ok_or(DbError::NotFound)
    }

    /// Make a private session shared (design v10 section 2.2). The children (delegates and
    /// side chats) follow. One transaction changes the rows. Returns the changed rows, the
    /// session first. A session that is shared already gives an empty list.
    pub async fn make_session_shared(&self, id: &str) -> Result<Vec<Session>> {
        let mut tx = self.begin_write().await?;
        let rows: Vec<Session> = sqlx::query_as(
            "UPDATE sessions SET private = 0, rev = rev + 1
             WHERE private = 1 AND (id = ?1 OR parent_session_id = ?1) RETURNING *",
        )
        .bind(id)
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;
        let (first, rest): (Vec<_>, Vec<_>) = rows.into_iter().partition(|r| r.id == id);
        Ok(first.into_iter().chain(rest).collect())
    }

    /// A restart stopped a turn: set `stopped` and write the loss in one transaction.
    ///
    /// Only a session that is `running` or `waiting_ui` and not archived counts. For any
    /// other session the call does nothing and returns `None`. The turn id is the id of the
    /// newest prompt. The state is `pending` when the workspace setting `auto_continue` is on
    /// and the last continue is older than [`CONTINUE_GAP_SECS`]. Else it is `manual`.
    pub async fn record_interruption(&self, id: &str, reason: &str) -> Result<Option<Session>> {
        let mut tx = self.begin_write().await?;
        let row: Option<Session> =
            sqlx::query_as("SELECT * FROM sessions WHERE id = ? AND archived_at IS NULL")
                .bind(id)
                .fetch_optional(&mut *tx)
                .await?;
        let Some(row) = row else { return Ok(None) };
        if !matches!(
            row.status,
            SessionStatus::Running | SessionStatus::WaitingUi
        ) {
            return Ok(None);
        }
        let auto: bool = sqlx::query_scalar("SELECT auto_continue FROM workspaces WHERE id = ?")
            .bind(&row.workspace_id)
            .fetch_optional(&mut *tx)
            .await?
            .unwrap_or(true);
        let turn: Option<String> = sqlx::query_scalar(
            "SELECT id FROM session_prompts WHERE session_id = ? ORDER BY sent_at DESC, id DESC LIMIT 1",
        )
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?;
        let state = if auto && !continued_recently(row.continued_at.as_deref()) {
            "pending"
        } else {
            "manual"
        };
        let updated = sqlx::query_as(
            "UPDATE sessions SET rev = rev + 1, status = 'stopped', interrupted_at = ?,
                interrupt_reason = ?, interrupted_turn_id = ?, interrupted_waiting_ui = ?,
                continue_state = ?
             WHERE id = ? RETURNING *",
        )
        .bind(now())
        .bind(reason)
        .bind(turn)
        .bind(row.status == SessionStatus::WaitingUi)
        .bind(state)
        .bind(id)
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(Some(updated))
    }

    /// Claim the continue of a stopped session: set `continue_state` to `sent` and
    /// `continued_at` to now. It is atomic, so two callers cannot both win.
    ///
    /// `manual` false: only a `pending` state counts (the automatic continue).
    /// `manual` true: a `pending`, `manual` or `sent` state counts (the user pressed the
    /// button). Returns `None` when the session does not qualify.
    pub async fn claim_continue(&self, id: &str, manual: bool) -> Result<Option<Session>> {
        Ok(sqlx::query_as(
            "UPDATE sessions SET rev = rev + 1, continue_state = 'sent', continued_at = ?
             WHERE id = ? AND archived_at IS NULL AND status IN ('stopped', 'idle')
               AND interrupted_at IS NOT NULL
               AND (continue_state = 'pending'
                    OR (? AND continue_state IN ('manual', 'sent')))
             RETURNING *",
        )
        .bind(now())
        .bind(id)
        .bind(manual)
        .fetch_optional(&self.pool)
        .await?)
    }

    /// The send of a claimed continue failed and the session is still stopped: the user must
    /// press "Continue". Returns the row when it changed.
    pub async fn release_continue(&self, id: &str) -> Result<Option<Session>> {
        Ok(sqlx::query_as(
            "UPDATE sessions SET rev = rev + 1, continue_state = 'manual'
             WHERE id = ? AND status IN ('stopped', 'idle') AND continue_state = 'sent' RETURNING *",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await?)
    }

    /// Pi accepted the continue prompt: the record of the loss is not needed any more.
    pub async fn clear_interruption(&self, id: &str) -> Result<()> {
        sqlx::query(
            "UPDATE sessions SET rev = rev + 1, interrupted_at = NULL, interrupt_reason = NULL,
                interrupted_turn_id = NULL, interrupted_waiting_ui = 0, continue_state = NULL
             WHERE id = ? AND interrupted_at IS NOT NULL",
        )
        .bind(id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// A user stopped or archived the session: there is nothing to continue. Returns the row
    /// when it changed.
    pub async fn cancel_continue(&self, id: &str) -> Result<Option<Session>> {
        Ok(sqlx::query_as(
            "UPDATE sessions SET rev = rev + 1, interrupted_at = NULL, interrupt_reason = NULL,
                interrupted_turn_id = NULL, interrupted_waiting_ui = 0, continue_state = NULL
             WHERE id = ? AND continue_state IS NOT NULL RETURNING *",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await?)
    }

    /// The sessions of all workspaces whose continue waits.
    pub async fn list_all_pending_continues(&self) -> Result<Vec<Session>> {
        Ok(sqlx::query_as(
            "SELECT * FROM sessions WHERE archived_at IS NULL
               AND status = 'stopped' AND continue_state = 'pending'
             ORDER BY workspace_id, last_activity_at, id",
        )
        .fetch_all(&self.pool)
        .await?)
    }

    /// The sessions of a workspace whose continue waits (`pending`). Archived sessions never
    /// qualify.
    pub async fn list_pending_continues(&self, workspace_id: &str) -> Result<Vec<Session>> {
        Ok(sqlx::query_as(
            "SELECT * FROM sessions WHERE workspace_id = ? AND archived_at IS NULL
               AND status = 'stopped' AND continue_state = 'pending'
             ORDER BY last_activity_at, id",
        )
        .bind(workspace_id)
        .fetch_all(&self.pool)
        .await?)
    }

    /// Record the end of an agent run (`agent_end`): add 1 to `activity_rev` and set
    /// `last_run_ended_at`. It does not change `last_activity_at`.
    pub async fn record_run_end(&self, id: &str) -> Result<Session> {
        sqlx::query_as(
            "UPDATE sessions SET rev = rev + 1, activity_rev = activity_rev + 1, last_run_ended_at = ?
             WHERE id = ? RETURNING *",
        )
        .bind(now())
        .bind(id)
        .fetch_optional(&self.pool)
        .await?
        .ok_or(DbError::NotFound)
    }

    /// Record the start of an extension UI request: add 1 to `activity_rev`.
    pub async fn record_ui_request(&self, id: &str) -> Result<Session> {
        sqlx::query_as(
            "UPDATE sessions SET rev = rev + 1, activity_rev = activity_rev + 1 WHERE id = ? RETURNING *",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await?
        .ok_or(DbError::NotFound)
    }

    /// Set the schedule run of a session. The run must belong to a schedule of the same
    /// workspace (and the same project, when the schedule has one). Pass `None` to clear.
    pub async fn set_session_schedule_run(
        &self,
        session_id: &str,
        run_id: Option<&str>,
    ) -> Result<Session> {
        let mut tx = self.begin_write().await?;
        let (workspace_id, project_id): (String, Option<String>) =
            sqlx::query_as("SELECT workspace_id, project_id FROM sessions WHERE id = ?")
                .bind(session_id)
                .fetch_optional(&mut *tx)
                .await?
                .ok_or(DbError::NotFound)?;
        if let Some(run_id) = run_id {
            check_run_matches(&mut tx, run_id, &workspace_id, project_id.as_deref()).await?;
        }
        let session = sqlx::query_as(
            "UPDATE sessions SET rev = rev + 1, schedule_run_id = ? WHERE id = ? RETURNING *",
        )
        .bind(run_id)
        .bind(session_id)
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(session)
    }

    /// Add usage to the counters of a session and set `last_activity_at` to now.
    pub async fn add_session_usage(
        &self,
        id: &str,
        cost_usd: f64,
        tokens_in: i64,
        tokens_out: i64,
    ) -> Result<Session> {
        sqlx::query_as(
            "UPDATE sessions SET rev = rev + 1, cost_usd = cost_usd + ?, tokens_in = tokens_in + ?,
                tokens_out = tokens_out + ?, last_activity_at = ?
             WHERE id = ? RETURNING *",
        )
        .bind(cost_usd)
        .bind(tokens_in)
        .bind(tokens_out)
        .bind(now())
        .bind(id)
        .fetch_optional(&self.pool)
        .await?
        .ok_or(DbError::NotFound)
    }

    /// Set the usage totals of a session to the absolute values that pi reports.
    ///
    /// Returns the new row only when a value changed (a replay changes nothing and does not
    /// raise `rev`). A change sets `last_activity_at`. It does not change `activity_rev`. A
    /// snapshot with only zeros never replaces non-zero totals: the totals of a session file
    /// only grow, so such a snapshot comes from an empty or a failed read.
    pub async fn set_session_usage(
        &self,
        id: &str,
        cost_usd: f64,
        tokens_in: i64,
        tokens_out: i64,
    ) -> Result<Option<Session>> {
        Ok(sqlx::query_as(
            "UPDATE sessions SET rev = rev + 1, cost_usd = ?1, tokens_in = ?2, tokens_out = ?3,
                last_activity_at = ?4
             WHERE id = ?5
               AND (cost_usd != ?1 OR tokens_in != ?2 OR tokens_out != ?3)
               AND NOT (?1 = 0 AND ?2 = 0 AND ?3 = 0)
             RETURNING *",
        )
        .bind(cost_usd)
        .bind(tokens_in)
        .bind(tokens_out)
        .bind(now())
        .bind(id)
        .fetch_optional(&self.pool)
        .await?)
    }

    /// Archive a session (idempotent).
    pub async fn archive_session(&self, id: &str) -> Result<Session> {
        sqlx::query_as(
            "UPDATE sessions SET rev = rev + 1, archived_at = COALESCE(archived_at, ?) WHERE id = ? RETURNING *",
        )
        .bind(now())
        .bind(id)
        .fetch_optional(&self.pool)
        .await?
        .ok_or(DbError::NotFound)
    }

    /// Open an archived session again. Only the archive code uses this, to undo a mark.
    pub async fn unarchive_session(&self, id: &str) -> Result<Session> {
        sqlx::query_as(
            "UPDATE sessions SET rev = rev + 1, archived_at = NULL WHERE id = ? RETURNING *",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await?
        .ok_or(DbError::NotFound)
    }

    /// The number of sessions, other than `except`, that still use this worktree: those that
    /// are not archived, and those that are archived but not `stopped` yet (the last step of
    /// the archive).
    pub async fn count_open_sessions_on_worktree(
        &self,
        worktree_id: &str,
        except: &str,
    ) -> Result<i64> {
        Ok(sqlx::query_scalar(
            "SELECT COUNT(*) FROM sessions
             WHERE worktree_id = ? AND id != ? AND (archived_at IS NULL OR status != ?)",
        )
        .bind(worktree_id)
        .bind(except)
        .bind(SessionStatus::Stopped)
        .fetch_one(&self.pool)
        .await?)
    }

    /// Delete a session and its prompts.
    pub async fn delete_session(&self, id: &str) -> Result<()> {
        let done = sqlx::query("DELETE FROM sessions WHERE id = ?")
            .bind(id)
            .execute(&self.pool)
            .await?;
        if done.rows_affected() == 0 {
            return Err(DbError::NotFound);
        }
        Ok(())
    }

    /// Record a prompt that a user sent. It sets `last_activity_at` and `last_prompt_at`, and it adds 1 to `activity_rev`.
    pub async fn add_session_prompt(
        &self,
        session_id: &str,
        user_id: &str,
        kind: PromptKind,
        text: &str,
    ) -> Result<SessionPrompt> {
        let mut tx = self.begin_write().await?;
        let now = now();
        let prompt = sqlx::query_as(
            "INSERT INTO session_prompts (id, session_id, user_id, kind, text, sent_at)
             VALUES (?, ?, ?, ?, ?, ?) RETURNING *",
        )
        .bind(new_id())
        .bind(session_id)
        .bind(user_id)
        .bind(kind)
        .bind(text)
        .bind(&now)
        .fetch_one(&mut *tx)
        .await?;
        sqlx::query(
            "UPDATE sessions SET rev = rev + 1, last_activity_at = ?1, last_prompt_at = ?1,
                activity_rev = activity_rev + 1 WHERE id = ?2",
        )
        .bind(&now)
        .bind(session_id)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(prompt)
    }

    /// Get one prompt by ID.
    pub async fn get_session_prompt(&self, id: &str) -> Result<Option<SessionPrompt>> {
        Ok(sqlx::query_as("SELECT * FROM session_prompts WHERE id = ?")
            .bind(id)
            .fetch_optional(&self.pool)
            .await?)
    }

    /// List the prompts of a session, oldest first.
    pub async fn list_session_prompts(&self, session_id: &str) -> Result<Vec<SessionPrompt>> {
        Ok(sqlx::query_as(
            "SELECT * FROM session_prompts WHERE session_id = ? ORDER BY sent_at, id",
        )
        .bind(session_id)
        .fetch_all(&self.pool)
        .await?)
    }
}

/// Check that a schedule run fits a session: same workspace, and same project when the
/// schedule is bound to a project.
pub(super) async fn check_run_matches(
    tx: &mut sqlx::SqliteConnection,
    run_id: &str,
    workspace_id: &str,
    project_id: Option<&str>,
) -> Result<()> {
    let row: Option<(String, Option<String>)> = sqlx::query_as(
        "SELECT s.workspace_id, s.project_id FROM schedule_runs r
         JOIN schedules s ON s.id = r.schedule_id WHERE r.id = ?",
    )
    .bind(run_id)
    .fetch_optional(tx)
    .await?;
    let Some((run_ws, run_project)) = row else {
        return Err(DbError::Conflict("the schedule run does not exist".into()));
    };
    if run_ws != workspace_id {
        return Err(DbError::Conflict(
            "the schedule run belongs to another workspace".into(),
        ));
    }
    if let (Some(run_project), Some(project_id)) = (run_project, project_id)
        && run_project != project_id
    {
        return Err(DbError::Conflict(
            "the schedule run belongs to another project".into(),
        ));
    }
    Ok(())
}

/// The time after a continue prompt in which a new stop does not start a new continue.
pub const CONTINUE_GAP_SECS: i64 = 60;

/// True when a continue prompt went out less than [`CONTINUE_GAP_SECS`] ago.
fn continued_recently(continued_at: Option<&str>) -> bool {
    continued_at
        .and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok())
        .is_some_and(|t| {
            let age = chrono::Utc::now().signed_duration_since(t.with_timezone(&chrono::Utc));
            age < chrono::Duration::seconds(CONTINUE_GAP_SECS)
        })
}
