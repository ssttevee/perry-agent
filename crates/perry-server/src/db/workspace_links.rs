//! Repository for `workspace_links` and `workspace_messages` (migration 0143, WI-143,
//! design-v9 section 2).
//!
//! A link is one row for a pair of workspaces. The ids of the pair are sorted, so the pair is
//! unique. Callers pass the two ids in any order.

use chrono::{Duration, Utc};
use sqlx::FromRow;

use super::error::Result;
use super::models::{SYSTEM_USER_ID, Session};
use super::{Db, format_time, new_id, now};

/// The window of the rate limit.
pub const MESSAGE_WINDOW_MINUTES: i64 = 10;
/// The most messages of one sender session in the window.
pub const MAX_MESSAGES_PER_SESSION: i64 = 20;
/// The most messages over one link in the window.
pub const MAX_MESSAGES_PER_LINK: i64 = 60;

/// The window of the limit of new sessions (WI-155).
pub const START_WINDOW_MINUTES: i64 = 60;
/// The most new sessions that one sender session can start in the window.
pub const MAX_STARTS_PER_SESSION: i64 = 5;

/// One row of `workspace_links`. `workspace_a < workspace_b`.
#[derive(Debug, Clone, PartialEq, Eq, FromRow)]
pub struct WorkspaceLinkRow {
    pub id: String,
    pub workspace_a: String,
    pub workspace_b: String,
    pub created_by: String,
    pub created_at: String,
}

impl WorkspaceLinkRow {
    /// The workspace on the other side of the link. `None` when `workspace_id` is not in it.
    pub fn other(&self, workspace_id: &str) -> Option<&str> {
        if self.workspace_a == workspace_id {
            Some(&self.workspace_b)
        } else if self.workspace_b == workspace_id {
            Some(&self.workspace_a)
        } else {
            None
        }
    }
}

/// The result of [`Db::reserve_workspace_message`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MessageReservation {
    /// The record exists. Its id.
    Reserved(String),
    /// The sender session sent too many messages in the window.
    SessionLimit,
    /// The link carried too many messages in the window.
    LinkLimit,
    /// The sender session started too many new sessions in the window (WI-155).
    StartLimit,
}

/// A session of a workspace for the list of linked sessions, with its project name.
#[derive(Debug, Clone)]
pub struct LinkedSessionRow {
    pub session: Session,
    pub project_name: Option<String>,
}

fn sorted<'a>(a: &'a str, b: &'a str) -> (&'a str, &'a str) {
    if a < b { (a, b) } else { (b, a) }
}

impl Db {
    /// Link two workspaces. A pair that is linked already gives `DbError::Conflict`, and so
    /// does the same workspace twice (the check of the table).
    pub async fn create_workspace_link(
        &self,
        workspace_a: &str,
        workspace_b: &str,
        created_by: &str,
    ) -> Result<WorkspaceLinkRow> {
        let (a, b) = sorted(workspace_a, workspace_b);
        let row = WorkspaceLinkRow {
            id: new_id(),
            workspace_a: a.to_owned(),
            workspace_b: b.to_owned(),
            created_by: created_by.to_owned(),
            created_at: now(),
        };
        sqlx::query(
            "INSERT INTO workspace_links (id, workspace_a, workspace_b, created_by, created_at)
             VALUES (?, ?, ?, ?, ?)",
        )
        .bind(&row.id)
        .bind(&row.workspace_a)
        .bind(&row.workspace_b)
        .bind(&row.created_by)
        .bind(&row.created_at)
        .execute(&self.pool)
        .await?;
        Ok(row)
    }

    pub async fn get_workspace_link(&self, id: &str) -> Result<Option<WorkspaceLinkRow>> {
        Ok(sqlx::query_as("SELECT * FROM workspace_links WHERE id = ?")
            .bind(id)
            .fetch_optional(&self.pool)
            .await?)
    }

    /// The link of a pair, in any order.
    pub async fn find_workspace_link(
        &self,
        workspace_a: &str,
        workspace_b: &str,
    ) -> Result<Option<WorkspaceLinkRow>> {
        let (a, b) = sorted(workspace_a, workspace_b);
        Ok(sqlx::query_as(
            "SELECT * FROM workspace_links WHERE workspace_a = ? AND workspace_b = ?",
        )
        .bind(a)
        .bind(b)
        .fetch_optional(&self.pool)
        .await?)
    }

    /// The links of a workspace, oldest first.
    pub async fn list_workspace_links(&self, workspace_id: &str) -> Result<Vec<WorkspaceLinkRow>> {
        Ok(sqlx::query_as(
            "SELECT * FROM workspace_links WHERE workspace_a = ?1 OR workspace_b = ?1
             ORDER BY created_at, id",
        )
        .bind(workspace_id)
        .fetch_all(&self.pool)
        .await?)
    }

    /// Remove a link. The record of the messages stays. Returns `false` when the link is gone.
    pub async fn delete_workspace_link(&self, id: &str) -> Result<bool> {
        let done = sqlx::query("DELETE FROM workspace_links WHERE id = ?")
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(done.rows_affected() > 0)
    }

    /// The sessions of a workspace that are not archived, newest activity first, with the name
    /// of the project. `limit` is the most sessions. The list has the shared sessions. It also
    /// has the private sessions of `private_owner`, if given: a private session of a user is
    /// listed only for a private session of the same user (design v10 section 2.2).
    pub async fn list_linked_sessions(
        &self,
        workspace_id: &str,
        limit: i64,
        private_owner: Option<&str>,
    ) -> Result<Vec<LinkedSessionRow>> {
        let sessions: Vec<Session> = sqlx::query_as(
            "SELECT * FROM sessions WHERE workspace_id = ? AND archived_at IS NULL
               AND (private = 0 OR created_by = ?)
             ORDER BY last_activity_at DESC, id DESC LIMIT ?",
        )
        .bind(workspace_id)
        .bind(private_owner)
        .bind(limit)
        .fetch_all(&self.pool)
        .await?;
        let mut out = Vec::with_capacity(sessions.len());
        for session in sessions {
            let project_name = match &session.project_id {
                Some(id) => {
                    sqlx::query_scalar("SELECT name FROM projects WHERE id = ?")
                        .bind(id)
                        .fetch_optional(&self.pool)
                        .await?
                }
                None => None,
            };
            out.push(LinkedSessionRow {
                session,
                project_name,
            });
        }
        Ok(out)
    }

    /// The user who sent the newest prompt of a session. A prompt of the system user does not
    /// count. `None` when the session has no prompt of a person.
    pub async fn last_prompt_user(&self, session_id: &str) -> Result<Option<String>> {
        Ok(sqlx::query_scalar(
            "SELECT user_id FROM session_prompts WHERE session_id = ? AND user_id != ?
             ORDER BY sent_at DESC, id DESC LIMIT 1",
        )
        .bind(session_id)
        .bind(SYSTEM_USER_ID)
        .fetch_optional(&self.pool)
        .await?)
    }

    /// Check the rate limit and record the message in one transaction. SQLite runs one writer
    /// at a time, so two sends cannot pass the same limit.
    pub async fn reserve_workspace_message(
        &self,
        link_id: &str,
        from_session_id: &str,
        to_session_id: &str,
        sent_by: &str,
    ) -> Result<MessageReservation> {
        self.reserve_workspace_entry(
            Some(link_id),
            from_session_id,
            to_session_id,
            sent_by,
            false,
        )
        .await
    }

    /// Like [`Db::reserve_workspace_message`], for a start of a new session (WI-155). It also
    /// checks the limit of starts. `link_id` is `None` for a start in the own workspace: no link
    /// limit applies then. The target session does not exist yet, so the caller sets it later
    /// with [`Db::set_workspace_message_target`].
    pub async fn reserve_workspace_start(
        &self,
        link_id: Option<&str>,
        from_session_id: &str,
        sent_by: &str,
    ) -> Result<MessageReservation> {
        self.reserve_workspace_entry(link_id, from_session_id, "", sent_by, true)
            .await
    }

    async fn reserve_workspace_entry(
        &self,
        link_id: Option<&str>,
        from_session_id: &str,
        to_session_id: &str,
        sent_by: &str,
        is_start: bool,
    ) -> Result<MessageReservation> {
        let since = format_time(Utc::now() - Duration::minutes(MESSAGE_WINDOW_MINUTES));
        // An immediate transaction takes the write lock at once, so two sends cannot both read
        // the counts and then fail to upgrade (`SQLITE_BUSY`).
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let by_session: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM workspace_messages WHERE from_session_id = ? AND created_at > ?",
        )
        .bind(from_session_id)
        .bind(&since)
        .fetch_one(&mut *tx)
        .await?;
        if by_session >= MAX_MESSAGES_PER_SESSION {
            return Ok(MessageReservation::SessionLimit);
        }
        if let Some(link_id) = link_id {
            let by_link: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM workspace_messages WHERE link_id = ? AND created_at > ?",
            )
            .bind(link_id)
            .bind(&since)
            .fetch_one(&mut *tx)
            .await?;
            if by_link >= MAX_MESSAGES_PER_LINK {
                return Ok(MessageReservation::LinkLimit);
            }
        }
        if is_start {
            let starts_since = format_time(Utc::now() - Duration::minutes(START_WINDOW_MINUTES));
            let starts: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM workspace_messages
                 WHERE from_session_id = ? AND is_session_start = 1 AND created_at > ?",
            )
            .bind(from_session_id)
            .bind(&starts_since)
            .fetch_one(&mut *tx)
            .await?;
            if starts >= MAX_STARTS_PER_SESSION {
                return Ok(MessageReservation::StartLimit);
            }
        }
        let id = new_id();
        // The link must still exist: a removed link cannot admit a message.
        sqlx::query(
            "INSERT INTO workspace_messages
                 (id, link_id, from_session_id, to_session_id, sent_by, created_at, is_session_start)
             VALUES (?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&id)
        .bind(link_id)
        .bind(from_session_id)
        .bind(to_session_id)
        .bind(sent_by)
        .bind(now())
        .bind(i64::from(is_start))
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(MessageReservation::Reserved(id))
    }

    /// Set the new session of the record of a start (WI-155).
    pub async fn set_workspace_message_target(&self, id: &str, to_session_id: &str) -> Result<()> {
        sqlx::query("UPDATE workspace_messages SET to_session_id = ? WHERE id = ?")
            .bind(to_session_id)
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Remove the record of a message that pi refused, so that it does not count.
    pub async fn release_workspace_message(&self, id: &str) -> Result<()> {
        sqlx::query("DELETE FROM workspace_messages WHERE id = ?")
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// The target sessions of the recorded messages of a sender session, oldest first (for tests
    /// and audit views).
    pub async fn workspace_message_targets(&self, from_session_id: &str) -> Result<Vec<String>> {
        Ok(sqlx::query_scalar(
            "SELECT to_session_id FROM workspace_messages WHERE from_session_id = ?
             ORDER BY created_at, id",
        )
        .bind(from_session_id)
        .fetch_all(&self.pool)
        .await?)
    }

    /// The number of recorded messages of a sender session (for tests and audit views).
    pub async fn count_workspace_messages(&self, from_session_id: &str) -> Result<i64> {
        Ok(
            sqlx::query_scalar("SELECT COUNT(*) FROM workspace_messages WHERE from_session_id = ?")
                .bind(from_session_id)
                .fetch_one(&self.pool)
                .await?,
        )
    }
}
