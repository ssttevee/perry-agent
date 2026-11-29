//! Repository for `session_merges` (migration 0011, WI-066): the context that a side chat
//! adds to the next prompt of its parent (design-v4 section 5.3).
//!
//! A merge is pending while `delivered_at` is NULL. A parent has at most one pending merge (a
//! unique index keeps this). A cancel or a replace deletes the row. A delivered row stays.
//! Each change of a pending merge raises `rev` of the parent, so clients accept the
//! `session_updated` that follows.

use sqlx::FromRow;

use super::error::{DbError, Result};
use super::{Db, new_id, now};

/// One row of `session_merges`.
#[derive(Debug, Clone, PartialEq, Eq, FromRow)]
pub struct SessionMerge {
    pub id: String,
    pub parent_session_id: String,
    pub side_chat_id: String,
    pub text: String,
    pub created_by: String,
    pub created_at: String,
    pub delivered_at: Option<String>,
}

/// Input of [`Db::put_pending_merge`].
#[derive(Debug, Clone)]
pub struct NewMerge {
    pub parent_session_id: String,
    pub side_chat_id: String,
    pub text: String,
    pub created_by: String,
}

impl Db {
    /// The pending merge of a parent, if it has one.
    pub async fn pending_merge(&self, parent_session_id: &str) -> Result<Option<SessionMerge>> {
        Ok(sqlx::query_as(
            "SELECT * FROM session_merges WHERE parent_session_id = ? AND delivered_at IS NULL",
        )
        .bind(parent_session_id)
        .fetch_optional(&self.pool)
        .await?)
    }

    /// One merge by id, pending or delivered.
    pub async fn get_merge(&self, id: &str) -> Result<Option<SessionMerge>> {
        Ok(sqlx::query_as("SELECT * FROM session_merges WHERE id = ?")
            .bind(id)
            .fetch_optional(&self.pool)
            .await?)
    }

    /// Store a pending merge. A pending merge of the same side chat goes away (replace). A
    /// pending merge of another side chat gives [`DbError::Conflict`]. The new merge has a new id.
    pub async fn put_pending_merge(&self, new: NewMerge) -> Result<SessionMerge> {
        let mut tx = self.pool.begin().await?;
        let old: Option<SessionMerge> = sqlx::query_as(
            "SELECT * FROM session_merges WHERE parent_session_id = ? AND delivered_at IS NULL",
        )
        .bind(&new.parent_session_id)
        .fetch_optional(&mut *tx)
        .await?;
        if let Some(old) = old {
            if old.side_chat_id != new.side_chat_id {
                return Err(DbError::Conflict(
                    "the parent has a pending merge from another side chat".into(),
                ));
            }
            sqlx::query("DELETE FROM session_merges WHERE id = ?")
                .bind(&old.id)
                .execute(&mut *tx)
                .await?;
        }
        let row = sqlx::query_as(
            "INSERT INTO session_merges
                 (id, parent_session_id, side_chat_id, text, created_by, created_at)
             VALUES (?, ?, ?, ?, ?, ?) RETURNING *",
        )
        .bind(new_id())
        .bind(&new.parent_session_id)
        .bind(&new.side_chat_id)
        .bind(&new.text)
        .bind(&new.created_by)
        .bind(now())
        .fetch_one(&mut *tx)
        .await?;
        bump_rev(&mut tx, &new.parent_session_id).await?;
        tx.commit().await?;
        Ok(row)
    }

    /// Delete the pending merge of a parent. Returns `true` when there was one.
    pub async fn cancel_pending_merge(&self, parent_session_id: &str) -> Result<bool> {
        let mut tx = self.pool.begin().await?;
        let done = sqlx::query(
            "DELETE FROM session_merges WHERE parent_session_id = ? AND delivered_at IS NULL",
        )
        .bind(parent_session_id)
        .execute(&mut *tx)
        .await?;
        let found = done.rows_affected() > 0;
        if found {
            bump_rev(&mut tx, parent_session_id).await?;
        }
        tx.commit().await?;
        Ok(found)
    }

    /// Delete the pending merges that involve a session, as the parent or as the side chat.
    /// Returns the ids of the parents that had one.
    pub async fn cancel_pending_merges_of(&self, session_id: &str) -> Result<Vec<String>> {
        let mut tx = self.pool.begin().await?;
        let parents: Vec<String> = sqlx::query_scalar(
            "DELETE FROM session_merges
             WHERE delivered_at IS NULL AND (parent_session_id = ?1 OR side_chat_id = ?1)
             RETURNING parent_session_id",
        )
        .bind(session_id)
        .fetch_all(&mut *tx)
        .await?;
        for parent in &parents {
            bump_rev(&mut tx, parent).await?;
        }
        tx.commit().await?;
        Ok(parents)
    }

    /// Mark a pending merge of `parent_session_id` as delivered. Returns the merge when this
    /// call changed it. A merge that is gone (cancelled or replaced), that belongs to another
    /// parent, or that is already delivered gives `None`, so a late or repeated event does
    /// nothing.
    pub async fn mark_merge_delivered(
        &self,
        id: &str,
        parent_session_id: &str,
    ) -> Result<Option<SessionMerge>> {
        let mut tx = self.pool.begin().await?;
        let row: Option<SessionMerge> = sqlx::query_as(
            "UPDATE session_merges SET delivered_at = ?
             WHERE id = ? AND parent_session_id = ? AND delivered_at IS NULL
             RETURNING *",
        )
        .bind(now())
        .bind(id)
        .bind(parent_session_id)
        .fetch_optional(&mut *tx)
        .await?;
        if let Some(row) = &row {
            bump_rev(&mut tx, &row.parent_session_id).await?;
        }
        tx.commit().await?;
        Ok(row)
    }

    /// The title of a session, for the `pending_merge` view.
    pub async fn session_title(&self, id: &str) -> Result<Option<String>> {
        Ok(
            sqlx::query_scalar::<_, Option<String>>("SELECT title FROM sessions WHERE id = ?")
                .bind(id)
                .fetch_optional(&self.pool)
                .await?
                .flatten(),
        )
    }
}

async fn bump_rev(tx: &mut sqlx::SqliteConnection, session_id: &str) -> Result<()> {
    sqlx::query("UPDATE sessions SET rev = rev + 1 WHERE id = ?")
        .bind(session_id)
        .execute(tx)
        .await?;
    Ok(())
}
