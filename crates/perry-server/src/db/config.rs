//! Repositories for `config_files` and `secrets`.

use super::crypto::{decrypt, encrypt};
use super::enums::{ConfigScope, SecretScope};
use super::error::{DbError, Result};
use super::models::{ConfigFile, Precondition, SecretMeta};
use super::{Db, new_id, now};

impl Db {
    /// Create or replace a config file with no condition. See [`Db::put_config_file_if`].
    pub async fn put_config_file(
        &self,
        scope: ConfigScope,
        workspace_id: Option<&str>,
        path: &str,
        content: &str,
        updated_by: &str,
    ) -> Result<ConfigFile> {
        self.put_config_file_if(
            scope,
            workspace_id,
            path,
            content,
            updated_by,
            Precondition::None,
        )
        .await
    }

    /// Create or replace a config file. For scope `global`, `workspace_id` must be `None`.
    /// For scope `workspace`, it must be set.
    ///
    /// `when` makes the write conditional. A failed condition gives `RevisionMismatch`.
    /// Each successful write of an existing file adds 1 to `revision`.
    pub async fn put_config_file_if(
        &self,
        scope: ConfigScope,
        workspace_id: Option<&str>,
        path: &str,
        content: &str,
        updated_by: &str,
        when: Precondition,
    ) -> Result<ConfigFile> {
        // One transaction: the counter update takes the write lock first, so the revisions of
        // two writers are in the order of the writes.
        let mut tx = self.begin_write().await?;
        let next: i64 = sqlx::query_scalar(
            "UPDATE revision_counter SET value = value + 1 WHERE id = 1 RETURNING value",
        )
        .fetch_one(&mut *tx)
        .await?;
        let row = if let Precondition::Revision(revision) = when {
            // One UPDATE decides the condition, so two writers cannot both win.
            sqlx::query_as(
                "UPDATE config_files SET content = ?, updated_by = ?, updated_at = ?,
                                         revision = ?
                 WHERE scope = ? AND workspace_id IS ? AND path = ? AND revision = ?
                 RETURNING *",
            )
            .bind(content)
            .bind(updated_by)
            .bind(now())
            .bind(next)
            .bind(scope)
            .bind(workspace_id)
            .bind(path)
            .bind(revision)
            .fetch_optional(&mut *tx)
            .await?
        } else {
            // The partial unique indexes decide the conflict. The two scopes use different
            // indexes.
            let target = match scope {
                ConfigScope::Global => "(path) WHERE scope = 'global'",
                ConfigScope::Workspace => "(workspace_id, path) WHERE scope = 'workspace'",
            };
            let action = match when {
                Precondition::Absent => "DO NOTHING",
                _ => {
                    "DO UPDATE SET content = excluded.content, updated_by = excluded.updated_by,
                    updated_at = excluded.updated_at, revision = excluded.revision"
                }
            };
            let sql = format!(
                "INSERT INTO config_files (id, scope, workspace_id, path, content, updated_by,
                                           updated_at, revision)
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?)
                 ON CONFLICT {target} {action}
                 RETURNING *"
            );
            sqlx::query_as(&sql)
                .bind(new_id())
                .bind(scope)
                .bind(workspace_id)
                .bind(path)
                .bind(content)
                .bind(updated_by)
                .bind(now())
                .bind(next)
                .fetch_optional(&mut *tx)
                .await?
        };
        match row {
            Some(row) => {
                tx.commit().await?;
                Ok(row)
            }
            // The transaction ends here: the counter value is not used.
            None => Err(DbError::RevisionMismatch),
        }
    }

    /// Get one config file.
    pub async fn get_config_file(
        &self,
        scope: ConfigScope,
        workspace_id: Option<&str>,
        path: &str,
    ) -> Result<Option<ConfigFile>> {
        Ok(sqlx::query_as(
            "SELECT * FROM config_files WHERE scope = ? AND workspace_id IS ? AND path = ?",
        )
        .bind(scope)
        .bind(workspace_id)
        .bind(path)
        .fetch_optional(&self.pool)
        .await?)
    }

    /// List the config files of a layer, ordered by path.
    pub async fn list_config_files(
        &self,
        scope: ConfigScope,
        workspace_id: Option<&str>,
    ) -> Result<Vec<ConfigFile>> {
        Ok(sqlx::query_as(
            "SELECT * FROM config_files WHERE scope = ? AND workspace_id IS ? ORDER BY path",
        )
        .bind(scope)
        .bind(workspace_id)
        .fetch_all(&self.pool)
        .await?)
    }

    /// Delete one config file.
    pub async fn delete_config_file(
        &self,
        scope: ConfigScope,
        workspace_id: Option<&str>,
        path: &str,
    ) -> Result<()> {
        let done = sqlx::query(
            "DELETE FROM config_files WHERE scope = ? AND workspace_id IS ? AND path = ?",
        )
        .bind(scope)
        .bind(workspace_id)
        .bind(path)
        .execute(&self.pool)
        .await?;
        if done.rows_affected() == 0 {
            return Err(DbError::NotFound);
        }
        Ok(())
    }

    /// Check that the owner matches the scope and exists.
    pub(super) async fn check_secret_owner(
        tx: &mut sqlx::SqliteConnection,
        scope: SecretScope,
        owner_id: Option<&str>,
    ) -> Result<()> {
        let table = match (scope, owner_id) {
            (SecretScope::Global, None) => return Ok(()),
            (SecretScope::Global, Some(_)) => {
                return Err(DbError::InvalidData("a global secret has no owner".into()));
            }
            (_, None) => {
                return Err(DbError::InvalidData(
                    "this secret scope needs an owner".into(),
                ));
            }
            (SecretScope::Workspace, Some(_)) => "workspaces",
            (SecretScope::User, Some(_)) => "users",
        };
        let exists: Option<i64> =
            sqlx::query_scalar(&format!("SELECT 1 FROM {table} WHERE id = ?"))
                .bind(owner_id)
                .fetch_optional(tx)
                .await?;
        exists
            .map(|_| ())
            .ok_or_else(|| DbError::Conflict("the secret owner does not exist".into()))
    }

    /// Create or replace a secret. The value is encrypted before it is stored.
    /// `owner_id` is `None` for scope `global`, a workspace ID or a user ID otherwise.
    pub async fn put_secret(
        &self,
        scope: SecretScope,
        owner_id: Option<&str>,
        name: &str,
        value: &[u8],
    ) -> Result<SecretMeta> {
        let mut tx = self.begin_write().await?;
        Self::check_secret_owner(&mut tx, scope, owner_id).await?;
        let existing: Option<String> = sqlx::query_scalar(
            "SELECT id FROM secrets WHERE scope = ? AND owner_id IS ? AND name = ?",
        )
        .bind(scope)
        .bind(owner_id)
        .bind(name)
        .fetch_optional(&mut *tx)
        .await?;
        let id = existing.unwrap_or_else(new_id);
        let encrypted = encrypt(&self.key, &id, scope, owner_id, name, value)?;
        let meta = sqlx::query_as(
            "INSERT INTO secrets (id, scope, owner_id, name, value_encrypted, updated_at)
             VALUES (?, ?, ?, ?, ?, ?)
             ON CONFLICT (id) DO UPDATE SET
                value_encrypted = excluded.value_encrypted, updated_at = excluded.updated_at
             RETURNING id, scope, owner_id, name, updated_at",
        )
        .bind(&id)
        .bind(scope)
        .bind(owner_id)
        .bind(name)
        .bind(&encrypted)
        .bind(now())
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(meta)
    }

    /// Read and decrypt a secret value. `None` when the secret does not exist.
    /// A wrong key or a changed row gives `DbError::Crypto`.
    pub async fn get_secret_value(
        &self,
        scope: SecretScope,
        owner_id: Option<&str>,
        name: &str,
    ) -> Result<Option<Vec<u8>>> {
        let row: Option<(String, Vec<u8>)> = sqlx::query_as(
            "SELECT id, value_encrypted FROM secrets
             WHERE scope = ? AND owner_id IS ? AND name = ?",
        )
        .bind(scope)
        .bind(owner_id)
        .bind(name)
        .fetch_optional(&self.pool)
        .await?;
        row.map(|(id, stored)| decrypt(&self.key, &id, scope, owner_id, name, &stored))
            .transpose()
    }

    /// List the secrets of an owner (metadata only), ordered by name.
    pub async fn list_secrets(
        &self,
        scope: SecretScope,
        owner_id: Option<&str>,
    ) -> Result<Vec<SecretMeta>> {
        Ok(sqlx::query_as(
            "SELECT id, scope, owner_id, name, updated_at FROM secrets
             WHERE scope = ? AND owner_id IS ? ORDER BY name",
        )
        .bind(scope)
        .bind(owner_id)
        .fetch_all(&self.pool)
        .await?)
    }

    /// Delete one secret.
    pub async fn delete_secret(
        &self,
        scope: SecretScope,
        owner_id: Option<&str>,
        name: &str,
    ) -> Result<()> {
        let done =
            sqlx::query("DELETE FROM secrets WHERE scope = ? AND owner_id IS ? AND name = ?")
                .bind(scope)
                .bind(owner_id)
                .bind(name)
                .execute(&self.pool)
                .await?;
        if done.rows_affected() == 0 {
            return Err(DbError::NotFound);
        }
        Ok(())
    }
}
