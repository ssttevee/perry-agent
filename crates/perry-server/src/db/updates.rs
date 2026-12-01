//! Repository for `updates` (WI-114, design v8 section 7).

use std::path::Path;

use sqlx::FromRow;

use super::error::{DbError, Result};
use super::{Db, new_id, now};

/// The state of an update.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateState {
    /// The server pulls the images. Nothing has changed yet.
    Pulling,
    /// The updater runs (or must run again).
    Started,
    Done,
    RolledBack,
    Failed,
}

impl UpdateState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pulling => "pulling",
            Self::Started => "started",
            Self::Done => "done",
            Self::RolledBack => "rolled_back",
            Self::Failed => "failed",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "pulling" => Self::Pulling,
            "started" => Self::Started,
            "done" => Self::Done,
            "rolled_back" => Self::RolledBack,
            "failed" => Self::Failed,
            _ => return None,
        })
    }

    /// True for `done`, `rolled_back` and `failed`.
    pub fn is_final(self) -> bool {
        !matches!(self, Self::Pulling | Self::Started)
    }
}

/// A row of `updates`.
#[derive(Debug, Clone, PartialEq, Eq, FromRow)]
pub struct Update {
    pub id: String,
    pub tag: Option<String>,
    pub from_server_image: String,
    pub to_server_image: String,
    pub from_workspace_image: String,
    pub to_workspace_image: String,
    pub from_executor_image: String,
    pub to_executor_image: String,
    pub session_id: Option<String>,
    pub state: String,
    pub reason: Option<String>,
    pub backup_path: Option<String>,
    pub created_at: String,
    pub finished_at: Option<String>,
    pub told_at: Option<String>,
}

impl Update {
    pub fn state(&self) -> UpdateState {
        UpdateState::parse(&self.state).unwrap_or(UpdateState::Failed)
    }
}

/// The input of [`Db::create_update`].
#[derive(Debug, Clone)]
pub struct NewUpdate {
    pub tag: Option<String>,
    pub from_server_image: String,
    pub to_server_image: String,
    pub from_workspace_image: String,
    pub to_workspace_image: String,
    pub from_executor_image: String,
    pub to_executor_image: String,
    pub session_id: Option<String>,
}

impl Db {
    /// Insert an update in the state `pulling`. Another update that is `pulling` or `started`
    /// gives [`DbError::Conflict`].
    pub async fn create_update(&self, new: NewUpdate) -> Result<Update> {
        let result = sqlx::query_as(
            "INSERT INTO updates (id, tag, from_server_image, to_server_image,
                 from_workspace_image, to_workspace_image, from_executor_image, to_executor_image,
                 session_id, state, created_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, 'pulling', ?) RETURNING *",
        )
        .bind(new_id())
        .bind(&new.tag)
        .bind(&new.from_server_image)
        .bind(&new.to_server_image)
        .bind(&new.from_workspace_image)
        .bind(&new.to_workspace_image)
        .bind(&new.from_executor_image)
        .bind(&new.to_executor_image)
        .bind(&new.session_id)
        .bind(now())
        .fetch_one(&self.pool)
        .await;
        match result {
            Ok(row) => Ok(row),
            Err(sqlx::Error::Database(e)) if e.is_unique_violation() => {
                Err(DbError::Conflict("another update is running".to_owned()))
            }
            Err(e) => Err(e.into()),
        }
    }

    pub async fn get_update(&self, id: &str) -> Result<Option<Update>> {
        Ok(sqlx::query_as("SELECT * FROM updates WHERE id = ?")
            .bind(id)
            .fetch_optional(&self.pool)
            .await?)
    }

    /// The update that is `pulling` or `started`, if any.
    pub async fn running_update(&self) -> Result<Option<Update>> {
        Ok(
            sqlx::query_as("SELECT * FROM updates WHERE state IN ('pulling', 'started') LIMIT 1")
                .fetch_optional(&self.pool)
                .await?,
        )
    }

    /// The newest updates first.
    pub async fn list_updates(&self, limit: u32) -> Result<Vec<Update>> {
        Ok(
            sqlx::query_as("SELECT * FROM updates ORDER BY created_at DESC, id DESC LIMIT ?")
                .bind(i64::from(limit))
                .fetch_all(&self.pool)
                .await?,
        )
    }

    /// The newest update in the state `done`. Its workspace image is the instance default.
    pub async fn latest_done_update(&self) -> Result<Option<Update>> {
        Ok(sqlx::query_as(
            "SELECT * FROM updates WHERE state = 'done' ORDER BY created_at DESC, id DESC LIMIT 1",
        )
        .fetch_optional(&self.pool)
        .await?)
    }

    /// Final updates that are not marked as told yet. The mark also means: the rollout of the
    /// workspaces is done. An update without a session is marked when its rollout ends.
    pub async fn untold_updates(&self) -> Result<Vec<Update>> {
        Ok(sqlx::query_as(
            "SELECT * FROM updates WHERE state IN ('done', 'rolled_back', 'failed')
               AND told_at IS NULL ORDER BY created_at",
        )
        .fetch_all(&self.pool)
        .await?)
    }

    /// Move `pulling` to `started` and record the backup path. `false` if the row is not
    /// `pulling`.
    pub async fn mark_update_started(&self, id: &str, backup_path: &str) -> Result<bool> {
        let done = sqlx::query(
            "UPDATE updates SET state = 'started', backup_path = ? WHERE id = ? AND state = 'pulling'",
        )
        .bind(backup_path)
        .bind(id)
        .execute(&self.pool)
        .await?;
        Ok(done.rows_affected() == 1)
    }

    /// Set a final state. Only a row that is `pulling` or `started` changes. `false` if no row
    /// changed.
    pub async fn finish_update(
        &self,
        id: &str,
        state: UpdateState,
        reason: Option<&str>,
    ) -> Result<bool> {
        debug_assert!(state.is_final());
        let done = sqlx::query(
            "UPDATE updates SET state = ?, reason = ?, finished_at = ?
             WHERE id = ? AND state IN ('pulling', 'started')",
        )
        .bind(state.as_str())
        .bind(reason)
        .bind(now())
        .bind(id)
        .execute(&self.pool)
        .await?;
        Ok(done.rows_affected() == 1)
    }

    /// Note that the result prompt is sent (or cannot be sent). `false` if it was noted before.
    pub async fn mark_update_told(&self, id: &str) -> Result<bool> {
        let done = sqlx::query("UPDATE updates SET told_at = ? WHERE id = ? AND told_at IS NULL")
            .bind(now())
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(done.rows_affected() == 1)
    }

    /// Make a consistent copy of the database with `VACUUM INTO`. The target must not exist.
    pub async fn backup_into(&self, target: &Path) -> Result<()> {
        if target.exists() {
            return Err(DbError::Conflict(format!(
                "{} exists already",
                target.display()
            )));
        }
        let text = target
            .to_str()
            .ok_or_else(|| DbError::InvalidData("the backup path is not UTF-8".to_owned()))?;
        let mut conn = self.pool.acquire().await?;
        sqlx::query("VACUUM INTO ?")
            .bind(text)
            .execute(&mut *conn)
            .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::SecretsKey;

    async fn db() -> Db {
        let db = Db::open_memory(SecretsKey::from_slice(&[1u8; 32]).unwrap())
            .await
            .unwrap();
        db.migrate().await.unwrap();
        db
    }

    fn new() -> NewUpdate {
        NewUpdate {
            tag: Some("t1".into()),
            from_server_image: "s:old".into(),
            to_server_image: "s:t1".into(),
            from_workspace_image: "w:old".into(),
            to_workspace_image: "w:t1".into(),
            from_executor_image: "e:old".into(),
            to_executor_image: "e:t1".into(),
            session_id: None,
        }
    }

    #[tokio::test]
    async fn only_one_update_runs_at_a_time() {
        let db = db().await;
        let first = db.create_update(new()).await.unwrap();
        assert_eq!(first.state(), UpdateState::Pulling);
        assert!(matches!(
            db.create_update(new()).await,
            Err(DbError::Conflict(_))
        ));
        assert!(db.mark_update_started(&first.id, "/data/x").await.unwrap());
        assert!(db.create_update(new()).await.is_err());
        assert!(
            db.finish_update(&first.id, UpdateState::RolledBack, Some("bad"))
                .await
                .unwrap()
        );
        // A final row does not change again.
        assert!(
            !db.finish_update(&first.id, UpdateState::Done, None)
                .await
                .unwrap()
        );
        let second = db.create_update(new()).await.unwrap();
        assert_eq!(db.running_update().await.unwrap().unwrap().id, second.id);
    }

    #[tokio::test]
    async fn the_latest_done_update_and_the_untold_rows() {
        let db = db().await;
        let a = db.create_update(new()).await.unwrap();
        db.finish_update(&a.id, UpdateState::Done, None)
            .await
            .unwrap();
        let b = db.create_update(new()).await.unwrap();
        db.finish_update(&b.id, UpdateState::Failed, Some("x"))
            .await
            .unwrap();
        assert_eq!(db.latest_done_update().await.unwrap().unwrap().id, a.id);
        assert_eq!(db.list_updates(10).await.unwrap()[0].id, b.id);
        assert_eq!(db.untold_updates().await.unwrap().len(), 2);
        assert!(db.mark_update_told(&a.id).await.unwrap());
        assert!(!db.mark_update_told(&a.id).await.unwrap());
        assert_eq!(db.untold_updates().await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn backup_makes_a_copy_and_refuses_to_overwrite() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("perry.db");
        let db = Db::open(&path, SecretsKey::from_slice(&[1u8; 32]).unwrap())
            .await
            .unwrap();
        db.migrate().await.unwrap();
        let row = db.create_update(new()).await.unwrap();
        let copy = dir.path().join("perry.db.pre-x");
        db.backup_into(&copy).await.unwrap();
        assert!(db.backup_into(&copy).await.is_err());
        let other = Db::open(&copy, SecretsKey::from_slice(&[1u8; 32]).unwrap())
            .await
            .unwrap();
        assert_eq!(other.get_update(&row.id).await.unwrap().unwrap().id, row.id);
    }
}
