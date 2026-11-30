//! Repository for `session_links` (migration 0014, WI-072): the links that prompts of a session
//! make to other threads of the same workspace (design-v5 section 7.1).
//!
//! The pair `(session_id, target_session_id)` is unique. A repeated link replaces the delivery
//! data of the old row. Each change of the links of a session raises `rev` of the session, so
//! clients accept the `session_updated` that follows.

use sqlx::FromRow;

use super::error::Result;
use super::{Db, now};

/// One row of `session_links`.
#[derive(Debug, Clone, PartialEq, Eq, FromRow)]
pub struct SessionLinkRow {
    pub session_id: String,
    pub target_session_id: String,
    pub created_by: String,
    pub created_at: String,
    pub prompt_id: Option<String>,
    pub delivery_id: String,
    pub delivered_at: Option<String>,
}

impl Db {
    /// Store the links of one delivery. A link that exists already gets the new delivery id and
    /// is not delivered until the new message shows. Raises `rev` of the session.
    pub async fn put_links(
        &self,
        session_id: &str,
        targets: &[String],
        created_by: &str,
        delivery_id: &str,
    ) -> Result<()> {
        let mut tx = self.pool.begin().await?;
        let now = now();
        for target in targets {
            sqlx::query(
                "INSERT INTO session_links
                     (session_id, target_session_id, created_by, created_at, delivery_id)
                 VALUES (?, ?, ?, ?, ?)
                 ON CONFLICT (session_id, target_session_id) DO UPDATE SET
                     delivery_id = excluded.delivery_id,
                     delivered_at = NULL,
                     created_by = excluded.created_by",
            )
            .bind(session_id)
            .bind(target)
            .bind(created_by)
            .bind(&now)
            .bind(delivery_id)
            .execute(&mut *tx)
            .await?;
        }
        sqlx::query("UPDATE sessions SET rev = rev + 1 WHERE id = ?")
            .bind(session_id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Remember the prompt that carried a delivery.
    pub async fn set_links_prompt(&self, delivery_id: &str, prompt_id: &str) -> Result<()> {
        sqlx::query("UPDATE session_links SET prompt_id = ? WHERE delivery_id = ?")
            .bind(prompt_id)
            .bind(delivery_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Mark the links of a delivery as delivered. Returns false when no undelivered row of this
    /// session has the delivery id. Raises `rev` of the session when a row changed.
    pub async fn mark_links_delivered(&self, session_id: &str, delivery_id: &str) -> Result<bool> {
        let mut tx = self.pool.begin().await?;
        let done = sqlx::query(
            "UPDATE session_links SET delivered_at = ?
             WHERE session_id = ? AND delivery_id = ? AND delivered_at IS NULL",
        )
        .bind(now())
        .bind(session_id)
        .bind(delivery_id)
        .execute(&mut *tx)
        .await?
        .rows_affected();
        if done > 0 {
            sqlx::query("UPDATE sessions SET rev = rev + 1 WHERE id = ?")
                .bind(session_id)
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        Ok(done > 0)
    }

    /// Drop the links of a delivery that pi refused. Rows that an older delivery made and that
    /// this delivery replaced go too (the pair has one row). Returns the number of rows.
    pub async fn drop_links_of_delivery(&self, session_id: &str, delivery_id: &str) -> Result<u64> {
        let mut tx = self.pool.begin().await?;
        let done =
            sqlx::query("DELETE FROM session_links WHERE session_id = ? AND delivery_id = ?")
                .bind(session_id)
                .bind(delivery_id)
                .execute(&mut *tx)
                .await?
                .rows_affected();
        if done > 0 {
            sqlx::query("UPDATE sessions SET rev = rev + 1 WHERE id = ?")
                .bind(session_id)
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        Ok(done)
    }

    /// The links of a session, oldest first.
    pub async fn list_links(&self, session_id: &str) -> Result<Vec<SessionLinkRow>> {
        Ok(sqlx::query_as(
            "SELECT * FROM session_links WHERE session_id = ? ORDER BY created_at, target_session_id",
        )
        .bind(session_id)
        .fetch_all(&self.pool)
        .await?)
    }

    /// The links of a session that no custom message has confirmed.
    pub async fn undelivered_links(&self, session_id: &str) -> Result<Vec<SessionLinkRow>> {
        Ok(sqlx::query_as(
            "SELECT * FROM session_links WHERE session_id = ? AND delivered_at IS NULL",
        )
        .bind(session_id)
        .fetch_all(&self.pool)
        .await?)
    }

    /// All children of a session (delegates and side chats), archived or not.
    pub async fn all_children(&self, parent_id: &str) -> Result<Vec<super::Session>> {
        Ok(sqlx::query_as(
            "SELECT * FROM sessions WHERE parent_session_id = ? ORDER BY created_at, id",
        )
        .bind(parent_id)
        .fetch_all(&self.pool)
        .await?)
    }
}
