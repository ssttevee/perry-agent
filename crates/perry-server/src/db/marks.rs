//! Repository for `session_marks`: the settle and seen state of a session for one user.

use super::error::{DbError, Result};
use super::models::SessionMarks;
use super::{Db, now};

impl Db {
    /// List the marks of a user for the sessions of a workspace.
    pub async fn list_session_marks(
        &self,
        user_id: &str,
        workspace_id: &str,
    ) -> Result<Vec<SessionMarks>> {
        Ok(sqlx::query_as(
            "SELECT m.* FROM session_marks m JOIN sessions s ON s.id = m.session_id
             WHERE m.user_id = ? AND s.workspace_id = ?
             ORDER BY m.session_id",
        )
        .bind(user_id)
        .bind(workspace_id)
        .fetch_all(&self.pool)
        .await?)
    }

    /// Get the marks of a user for one session.
    pub async fn get_session_marks(
        &self,
        user_id: &str,
        session_id: &str,
    ) -> Result<Option<SessionMarks>> {
        Ok(
            sqlx::query_as("SELECT * FROM session_marks WHERE user_id = ? AND session_id = ?")
                .bind(user_id)
                .bind(session_id)
                .fetch_optional(&self.pool)
                .await?,
        )
    }

    /// Change the marks of a user for a session, in one transaction.
    ///
    /// - `settled: true` sets `settled_rev` to the current `activity_rev` and `settled_at` to now.
    /// - `settled: false` clears both and sets `unsettled_at` to now.
    /// - `seen: true` sets `seen_rev` to the current `activity_rev`. `seen: false` clears it.
    /// - `None` keeps the value. The function creates the row when it is missing.
    pub async fn put_session_marks(
        &self,
        user_id: &str,
        session_id: &str,
        settled: Option<bool>,
        seen: Option<bool>,
    ) -> Result<SessionMarks> {
        let mut tx = self.begin_write().await?;
        let exists: Option<i64> = sqlx::query_scalar("SELECT 1 FROM sessions WHERE id = ?")
            .bind(session_id)
            .fetch_optional(&mut *tx)
            .await?;
        if exists.is_none() {
            return Err(DbError::NotFound);
        }
        sqlx::query(
            "INSERT INTO session_marks (user_id, session_id) VALUES (?, ?)
             ON CONFLICT (user_id, session_id) DO NOTHING",
        )
        .bind(user_id)
        .bind(session_id)
        .execute(&mut *tx)
        .await?;
        // The flags are 1 (set), 0 (clear) or NULL (keep). The revision comes from the same
        // statement, so a concurrent activity cannot make the mark newer than the session.
        let flag = |v: Option<bool>| v.map(i64::from);
        let marks = sqlx::query_as(
            "UPDATE session_marks SET
                version = version + 1,
                settled_rev = CASE ?1 WHEN 1 THEN
                    (SELECT activity_rev FROM sessions WHERE id = ?5)
                    WHEN 0 THEN NULL ELSE settled_rev END,
                settled_at = CASE ?1 WHEN 1 THEN ?3 WHEN 0 THEN NULL ELSE settled_at END,
                unsettled_at = CASE ?1 WHEN 0 THEN ?3 ELSE unsettled_at END,
                seen_rev = CASE ?2 WHEN 1 THEN
                    (SELECT activity_rev FROM sessions WHERE id = ?5)
                    WHEN 0 THEN NULL ELSE seen_rev END
             WHERE user_id = ?4 AND session_id = ?5 RETURNING *",
        )
        .bind(flag(settled))
        .bind(flag(seen))
        .bind(now())
        .bind(user_id)
        .bind(session_id)
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(marks)
    }
}
