//! Repository for `executors`, `executor_enrollments` and `executor_checkouts` (WI-088).
//!
//! The module stores JSON texts (`capabilities`, `user_labels`, `workspaces`) and does not know
//! `perry-protocol`. The API maps the rows (see `api::executors`).

use sqlx::FromRow;

use super::{Db, DbError, Result, format_time, new_id, now};

/// An executor (design-v6 section 4.1).
#[derive(Debug, Clone, PartialEq, FromRow)]
pub struct Executor {
    pub id: String,
    pub name: String,
    /// The ed25519 public key, base64.
    pub public_key: String,
    /// JSON of the last reported capabilities.
    pub capabilities: Option<String>,
    /// JSON object of the user labels.
    pub user_labels: String,
    /// JSON array of workspace ids. `None` means all workspaces.
    pub workspaces: Option<String>,
    pub created_at: String,
    pub last_seen_at: Option<String>,
    pub last_address: Option<String>,
    pub version: Option<String>,
    pub revoked_at: Option<String>,
}

/// A change of an executor. `None` keeps the value.
#[derive(Debug, Clone, Default)]
pub struct UpdateExecutor {
    pub name: Option<String>,
    /// JSON object.
    pub user_labels: Option<String>,
    /// `Some(None)` sets all workspaces. `Some(Some(json))` sets a list.
    pub workspaces: Option<Option<String>>,
}

/// A checkout that an executor holds for a session.
#[derive(Debug, Clone, PartialEq, Eq, FromRow)]
pub struct ExecutorCheckout {
    pub session_id: String,
    pub executor_id: String,
    pub workspace_id: String,
}

impl Db {
    /// Store a new enrollment token (its SHA-256 hash). Returns `expires_at`. The name must
    /// not belong to an executor that is not revoked.
    pub async fn create_enrollment(
        &self,
        token_hash: &str,
        name: &str,
        created_by: &str,
        ttl: std::time::Duration,
    ) -> Result<String> {
        let taken: Option<String> =
            sqlx::query_scalar("SELECT id FROM executors WHERE name = ? AND revoked_at IS NULL")
                .bind(name)
                .fetch_optional(&self.pool)
                .await?;
        if taken.is_some() {
            return Err(DbError::Conflict("the executor name is in use".into()));
        }
        let expires = format_time(chrono::Utc::now() + ttl);
        sqlx::query(
            "INSERT INTO executor_enrollments (token_hash, name, created_by, created_at, expires_at)
             VALUES (?, ?, ?, ?, ?)",
        )
        .bind(token_hash)
        .bind(name)
        .bind(created_by)
        .bind(now())
        .bind(&expires)
        .execute(&self.pool)
        .await?;
        Ok(expires)
    }

    /// Use an enrollment token and make the executor, in one transaction. `name` replaces the
    /// name of the enrollment. A token that is unknown, used or expired gives `NotFound`. A name
    /// in use gives `Conflict` and the token stays unused.
    pub async fn enroll_executor(
        &self,
        token_hash: &str,
        public_key: &str,
        name: Option<&str>,
        capabilities: &str,
    ) -> Result<Executor> {
        let mut tx = self.begin_write().await?;
        let id = new_id();
        let now_text = now();
        // The update is the claim. Two parallel uses of one token: only one changes a row.
        let planned: Option<String> = sqlx::query_scalar(
            "UPDATE executor_enrollments SET used_at = ?, executor_id = ?
             WHERE token_hash = ? AND used_at IS NULL AND expires_at > ? RETURNING name",
        )
        .bind(&now_text)
        .bind(&id)
        .bind(token_hash)
        .bind(&now_text)
        .fetch_optional(&mut *tx)
        .await?;
        let Some(planned) = planned else {
            return Err(DbError::NotFound);
        };
        let name = name.map_or(planned, str::to_owned);
        let row: Executor = sqlx::query_as(
            "INSERT INTO executors (id, name, public_key, capabilities, created_at)
             VALUES (?, ?, ?, ?, ?) RETURNING *",
        )
        .bind(&id)
        .bind(name)
        .bind(public_key)
        .bind(capabilities)
        .bind(&now_text)
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(row)
    }

    /// Does an enrollment with this token hash exist and wait for its use?
    pub async fn enrollment_is_open(&self, token_hash: &str) -> Result<bool> {
        let n: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM executor_enrollments
             WHERE token_hash = ? AND used_at IS NULL AND expires_at > ?",
        )
        .bind(token_hash)
        .bind(now())
        .fetch_one(&self.pool)
        .await?;
        Ok(n > 0)
    }

    pub async fn get_executor(&self, id: &str) -> Result<Option<Executor>> {
        Ok(sqlx::query_as("SELECT * FROM executors WHERE id = ?")
            .bind(id)
            .fetch_optional(&self.pool)
            .await?)
    }

    /// All executors, revoked ones too, sorted by name and then by id.
    pub async fn list_executors(&self) -> Result<Vec<Executor>> {
        Ok(
            sqlx::query_as("SELECT * FROM executors ORDER BY name, created_at, id")
                .fetch_all(&self.pool)
                .await?,
        )
    }

    /// Change the name, the user labels or the workspaces of an executor that is not revoked.
    pub async fn update_executor(&self, id: &str, update: UpdateExecutor) -> Result<Executor> {
        let mut tx = self.begin_write().await?;
        let current: Executor =
            sqlx::query_as("SELECT * FROM executors WHERE id = ? AND revoked_at IS NULL")
                .bind(id)
                .fetch_optional(&mut *tx)
                .await?
                .ok_or(DbError::NotFound)?;
        let name = update.name.unwrap_or(current.name);
        let labels = update.user_labels.unwrap_or(current.user_labels);
        let workspaces = update.workspaces.unwrap_or(current.workspaces);
        let row: Executor = sqlx::query_as(
            "UPDATE executors SET name = ?, user_labels = ?, workspaces = ? WHERE id = ? RETURNING *",
        )
        .bind(name)
        .bind(labels)
        .bind(workspaces)
        .bind(id)
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(row)
    }

    /// Revoke an executor. A revoked executor stays revoked (the first time counts).
    pub async fn revoke_executor(&self, id: &str) -> Result<Executor> {
        let row: Option<Executor> = sqlx::query_as(
            "UPDATE executors SET revoked_at = COALESCE(revoked_at, ?) WHERE id = ? RETURNING *",
        )
        .bind(now())
        .bind(id)
        .fetch_optional(&self.pool)
        .await?;
        row.ok_or(DbError::NotFound)
    }

    /// Delete a revoked executor for ever. Its checkout rows go too: a revoked executor can
    /// never confirm a removal. Enrollment rows stay (no foreign key). A live executor gives
    /// `Conflict`. An unknown id gives `NotFound`.
    pub async fn delete_revoked_executor(&self, id: &str) -> Result<()> {
        let mut tx = self.begin_write().await?;
        let revoked: Option<Option<String>> =
            sqlx::query_scalar("SELECT revoked_at FROM executors WHERE id = ?")
                .bind(id)
                .fetch_optional(&mut *tx)
                .await?;
        match revoked {
            None => return Err(DbError::NotFound),
            Some(None) => return Err(DbError::Conflict("the runner is not revoked".to_owned())),
            Some(Some(_)) => {}
        }
        sqlx::query("DELETE FROM executor_checkouts WHERE executor_id = ?")
            .bind(id)
            .execute(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM executors WHERE id = ?")
            .bind(id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Store the data of a connection that passed the handshake.
    pub async fn record_executor_connect(
        &self,
        id: &str,
        capabilities: &str,
        address: Option<&str>,
        version: &str,
    ) -> Result<()> {
        sqlx::query(
            "UPDATE executors SET capabilities = ?, last_address = ?, version = ?, last_seen_at = ?
             WHERE id = ?",
        )
        .bind(capabilities)
        .bind(address)
        .bind(version)
        .bind(now())
        .bind(id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Set `last_seen_at`. Returns the new value.
    pub async fn touch_executor(&self, id: &str) -> Result<String> {
        let at = now();
        sqlx::query("UPDATE executors SET last_seen_at = ? WHERE id = ?")
            .bind(&at)
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(at)
    }

    /// Can the user see an executor with this access list (`None` is all workspaces)? Instance
    /// admins see every executor. A member sees an executor when a workspace of the list (or any
    /// workspace for `None`) has the user as a member.
    pub async fn can_see_executor(
        &self,
        user_id: &str,
        workspaces: Option<&[String]>,
    ) -> Result<bool> {
        let is_admin: Option<bool> = sqlx::query_scalar("SELECT is_admin FROM users WHERE id = ?")
            .bind(user_id)
            .fetch_optional(&self.pool)
            .await?;
        let Some(is_admin) = is_admin else {
            return Ok(false);
        };
        if is_admin {
            return Ok(true);
        }
        match workspaces {
            None => {
                let n: i64 = sqlx::query_scalar(
                    "SELECT COUNT(*) FROM workspace_members m
                     JOIN workspaces w ON w.id = m.workspace_id
                     WHERE m.user_id = ? AND w.archived_at IS NULL",
                )
                .bind(user_id)
                .fetch_one(&self.pool)
                .await?;
                Ok(n > 0)
            }
            Some(list) => {
                for workspace in list {
                    if self.member_role(user_id, workspace).await?.is_some() {
                        return Ok(true);
                    }
                }
                Ok(false)
            }
        }
    }

    // ---- checkouts ----

    /// Note that an executor holds a checkout of a session. A pair that waits for its removal
    /// is current again (the session came back).
    pub async fn record_executor_checkout(
        &self,
        session_id: &str,
        executor_id: &str,
        workspace_id: &str,
    ) -> Result<()> {
        sqlx::query(
            "INSERT INTO executor_checkouts (session_id, executor_id, workspace_id, created_at)
             VALUES (?, ?, ?, ?)
             ON CONFLICT (session_id, executor_id) DO UPDATE SET removal_due = 0",
        )
        .bind(session_id)
        .bind(executor_id)
        .bind(workspace_id)
        .bind(now())
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// The session is archived or deleted: its checkouts must go. Returns the pairs.
    pub async fn mark_checkouts_due(&self, session_id: &str) -> Result<Vec<ExecutorCheckout>> {
        Ok(sqlx::query_as(
            "UPDATE executor_checkouts SET removal_due = 1 WHERE session_id = ?
             RETURNING session_id, executor_id, workspace_id",
        )
        .bind(session_id)
        .fetch_all(&self.pool)
        .await?)
    }

    /// The checkouts of an executor that wait for their removal.
    pub async fn due_checkouts(&self, executor_id: &str) -> Result<Vec<ExecutorCheckout>> {
        Ok(sqlx::query_as(
            "SELECT session_id, executor_id, workspace_id FROM executor_checkouts
             WHERE executor_id = ? AND removal_due = 1 ORDER BY created_at",
        )
        .bind(executor_id)
        .fetch_all(&self.pool)
        .await?)
    }

    /// The executor removed the checkout. A pair that is current again is not removed.
    pub async fn delete_due_checkout(&self, session_id: &str, executor_id: &str) -> Result<()> {
        sqlx::query(
            "DELETE FROM executor_checkouts WHERE session_id = ? AND executor_id = ? AND removal_due = 1",
        )
        .bind(session_id)
        .bind(executor_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::SecretsKey;
    use std::time::Duration;

    async fn db() -> Db {
        let db = Db::open_memory(SecretsKey::from_slice(&[1u8; 32]).unwrap())
            .await
            .unwrap();
        db.migrate().await.unwrap();
        db
    }

    const HOUR: Duration = Duration::from_secs(3600);

    #[tokio::test]
    async fn a_token_enrolls_once() {
        let db = db().await;
        db.create_enrollment("h1", "mac", "u", HOUR).await.unwrap();
        assert!(db.enrollment_is_open("h1").await.unwrap());
        let ex = db.enroll_executor("h1", "key", None, "{}").await.unwrap();
        assert_eq!(ex.name, "mac");
        assert!(!db.enrollment_is_open("h1").await.unwrap());
        let again = db.enroll_executor("h1", "key2", None, "{}").await;
        assert!(matches!(again, Err(DbError::NotFound)));
        assert_eq!(db.list_executors().await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn an_expired_or_unknown_token_fails() {
        let db = db().await;
        db.create_enrollment("old", "a", "u", Duration::ZERO)
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(5)).await;
        let r = db.enroll_executor("old", "k", None, "{}").await;
        assert!(matches!(r, Err(DbError::NotFound)));
        let r = db.enroll_executor("nope", "k", None, "{}").await;
        assert!(matches!(r, Err(DbError::NotFound)));
    }

    #[tokio::test]
    async fn the_name_is_unique_until_a_revoke_and_a_failed_enroll_keeps_the_token() {
        let db = db().await;
        db.create_enrollment("h1", "mac", "u", HOUR).await.unwrap();
        let first = db.enroll_executor("h1", "k", None, "{}").await.unwrap();
        // The name is taken.
        let r = db.create_enrollment("h2", "mac", "u", HOUR).await;
        assert!(matches!(r, Err(DbError::Conflict(_))));
        db.create_enrollment("h3", "linux", "u", HOUR)
            .await
            .unwrap();
        let r = db.enroll_executor("h3", "k", Some("mac"), "{}").await;
        assert!(matches!(r, Err(DbError::Conflict(_))));
        // The token is not used by the failed call.
        assert!(db.enrollment_is_open("h3").await.unwrap());
        db.revoke_executor(&first.id).await.unwrap();
        let ex = db
            .enroll_executor("h3", "k", Some("mac"), "{}")
            .await
            .unwrap();
        assert_eq!(ex.name, "mac");
        assert_eq!(db.list_executors().await.unwrap().len(), 2);
    }

    #[tokio::test]
    async fn delete_needs_a_revoked_executor_and_removes_its_checkouts() {
        let db = db().await;
        assert!(matches!(
            db.delete_revoked_executor("nope").await,
            Err(DbError::NotFound)
        ));
        sqlx::query(
            "INSERT INTO executors (id, name, public_key, created_at) VALUES ('x', 'n', 'k', 't')",
        )
        .execute(&db.pool)
        .await
        .unwrap();
        sqlx::query("INSERT INTO executor_checkouts (session_id, executor_id, workspace_id, created_at) VALUES ('s', 'x', 'w', 't')")
            .execute(&db.pool)
            .await
            .unwrap();
        assert!(matches!(
            db.delete_revoked_executor("x").await,
            Err(DbError::Conflict(_))
        ));
        db.revoke_executor("x").await.unwrap();
        db.delete_revoked_executor("x").await.unwrap();
        let left: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM executor_checkouts")
            .fetch_one(&db.pool)
            .await
            .unwrap();
        assert_eq!(left, 0);
    }

    #[tokio::test]
    async fn update_and_revoke() {
        let db = db().await;
        db.create_enrollment("h1", "mac", "u", HOUR).await.unwrap();
        let ex = db.enroll_executor("h1", "k", None, "{}").await.unwrap();
        let up = db
            .update_executor(
                &ex.id,
                UpdateExecutor {
                    name: Some("m2".into()),
                    user_labels: Some(r#"{"a":"b"}"#.into()),
                    workspaces: Some(Some(r#"["w"]"#.into())),
                },
            )
            .await
            .unwrap();
        assert_eq!(up.name, "m2");
        assert_eq!(up.workspaces.as_deref(), Some(r#"["w"]"#));
        let up = db
            .update_executor(
                &ex.id,
                UpdateExecutor {
                    workspaces: Some(None),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(up.workspaces, None);
        assert_eq!(up.user_labels, r#"{"a":"b"}"#);
        let revoked = db.revoke_executor(&ex.id).await.unwrap();
        assert!(revoked.revoked_at.is_some());
        let again = db.revoke_executor(&ex.id).await.unwrap();
        assert_eq!(again.revoked_at, revoked.revoked_at);
        let r = db.update_executor(&ex.id, UpdateExecutor::default()).await;
        assert!(matches!(r, Err(DbError::NotFound)));
    }

    #[tokio::test]
    async fn checkouts_wait_for_the_removal() {
        let db = db().await;
        db.record_executor_checkout("s", "e", "w").await.unwrap();
        assert!(db.due_checkouts("e").await.unwrap().is_empty());
        let due = db.mark_checkouts_due("s").await.unwrap();
        assert_eq!(due.len(), 1);
        assert_eq!(db.due_checkouts("e").await.unwrap().len(), 1);
        // The session comes back: the pair is current.
        db.record_executor_checkout("s", "e", "w").await.unwrap();
        assert!(db.due_checkouts("e").await.unwrap().is_empty());
        db.delete_due_checkout("s", "e").await.unwrap();
        assert_eq!(db.mark_checkouts_due("s").await.unwrap().len(), 1);
        db.delete_due_checkout("s", "e").await.unwrap();
        assert!(db.mark_checkouts_due("s").await.unwrap().is_empty());
    }
}
