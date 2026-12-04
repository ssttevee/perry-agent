//! Repository for SSH keys (WI-164, design-v11 section 3.1).
//!
//! A key is two rows: the metadata in `ssh_keys`, and the private key as the secret
//! `ssh.<name>` of the same scope and owner. One transaction writes or removes both, so a row
//! never exists without the other. The private key goes out of this module only through
//! [`Db::ssh_private_key`], for the push to the runner.

use sqlx::FromRow;

use super::crypto::{decrypt, encrypt};
use super::enums::SecretScope;
use super::error::{DbError, Result};
use super::{Db, new_id, now};

/// The prefix of the secret name of an SSH key.
pub const SECRET_PREFIX: &str = "ssh.";

/// The metadata of an SSH key. It has no private key.
#[derive(Debug, Clone, PartialEq, FromRow)]
pub struct SshKeyRow {
    pub id: String,
    pub scope: SecretScope,
    /// A workspace ID (scope `workspace`), a user ID (scope `user`) or `None` (scope `global`).
    pub owner_id: Option<String>,
    pub name: String,
    pub key_type: String,
    pub public_key: String,
    pub fingerprint: String,
    pub has_passphrase: bool,
    pub created_at: String,
    pub updated_at: String,
}

/// A new key. `private_key` is the key in OpenSSH format (encrypted when `has_passphrase`).
pub struct NewSshKey<'a> {
    pub scope: SecretScope,
    pub owner_id: Option<&'a str>,
    pub name: &'a str,
    pub key_type: &'a str,
    pub public_key: &'a str,
    pub fingerprint: &'a str,
    pub has_passphrase: bool,
    pub private_key: &'a [u8],
}

const COLUMNS: &str = "id, scope, owner_id, name, key_type, public_key, fingerprint, \
                       has_passphrase, created_at, updated_at";

fn secret_name(name: &str) -> String {
    format!("{SECRET_PREFIX}{name}")
}

impl Db {
    /// Add a key. A key with the same name in the same scope and owner gives
    /// [`DbError::Conflict`]. Perry never replaces a key: the user deletes it first.
    pub async fn insert_ssh_key(&self, new: NewSshKey<'_>) -> Result<SshKeyRow> {
        let mut tx = self.begin_write().await?;
        Self::check_secret_owner(&mut tx, new.scope, new.owner_id).await?;
        let exists: Option<String> = sqlx::query_scalar(
            "SELECT id FROM ssh_keys WHERE scope = ? AND owner_id IS ? AND name = ?",
        )
        .bind(new.scope)
        .bind(new.owner_id)
        .bind(new.name)
        .fetch_optional(&mut *tx)
        .await?;
        if exists.is_some() {
            return Err(DbError::Conflict(
                "a key with this name already exists".into(),
            ));
        }
        let id = new_id();
        let secret_id = new_id();
        let stored_name = secret_name(new.name);
        let encrypted = encrypt(
            &self.key,
            &secret_id,
            new.scope,
            new.owner_id,
            &stored_name,
            new.private_key,
        )?;
        let at = now();
        // A leftover secret of an old failed delete must not block the new key.
        sqlx::query("DELETE FROM secrets WHERE scope = ? AND owner_id IS ? AND name = ?")
            .bind(new.scope)
            .bind(new.owner_id)
            .bind(&stored_name)
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            "INSERT INTO secrets (id, scope, owner_id, name, value_encrypted, updated_at)
             VALUES (?, ?, ?, ?, ?, ?)",
        )
        .bind(&secret_id)
        .bind(new.scope)
        .bind(new.owner_id)
        .bind(&stored_name)
        .bind(&encrypted)
        .bind(&at)
        .execute(&mut *tx)
        .await?;
        let row = sqlx::query_as(&format!(
            "INSERT INTO ssh_keys ({COLUMNS}) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
             RETURNING {COLUMNS}"
        ))
        .bind(&id)
        .bind(new.scope)
        .bind(new.owner_id)
        .bind(new.name)
        .bind(new.key_type)
        .bind(new.public_key)
        .bind(new.fingerprint)
        .bind(new.has_passphrase)
        .bind(&at)
        .bind(&at)
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(row)
    }

    /// The keys of one level, ordered by name.
    pub async fn list_ssh_keys(
        &self,
        scope: SecretScope,
        owner_id: Option<&str>,
    ) -> Result<Vec<SshKeyRow>> {
        Ok(sqlx::query_as(&format!(
            "SELECT {COLUMNS} FROM ssh_keys WHERE scope = ? AND owner_id IS ? ORDER BY name"
        ))
        .bind(scope)
        .bind(owner_id)
        .fetch_all(&self.pool)
        .await?)
    }

    /// One key by its id.
    pub async fn get_ssh_key(&self, id: &str) -> Result<Option<SshKeyRow>> {
        Ok(
            sqlx::query_as(&format!("SELECT {COLUMNS} FROM ssh_keys WHERE id = ?"))
                .bind(id)
                .fetch_optional(&self.pool)
                .await?,
        )
    }

    /// Read and decrypt the private key of a key row. `None` when the secret is missing.
    pub async fn ssh_private_key(&self, row: &SshKeyRow) -> Result<Option<Vec<u8>>> {
        let stored_name = secret_name(&row.name);
        let found: Option<(String, Vec<u8>)> = sqlx::query_as(
            "SELECT id, value_encrypted FROM secrets
             WHERE scope = ? AND owner_id IS ? AND name = ?",
        )
        .bind(row.scope)
        .bind(row.owner_id.as_deref())
        .bind(&stored_name)
        .fetch_optional(&self.pool)
        .await?;
        found
            .map(|(id, stored)| {
                decrypt(
                    &self.key,
                    &id,
                    row.scope,
                    row.owner_id.as_deref(),
                    &stored_name,
                    &stored,
                )
            })
            .transpose()
    }

    /// Delete a key and its private key. Returns the deleted row.
    pub async fn delete_ssh_key(
        &self,
        scope: SecretScope,
        owner_id: Option<&str>,
        name: &str,
    ) -> Result<SshKeyRow> {
        let mut tx = self.begin_write().await?;
        let row: Option<SshKeyRow> = sqlx::query_as(&format!(
            "DELETE FROM ssh_keys WHERE scope = ? AND owner_id IS ? AND name = ?
             RETURNING {COLUMNS}"
        ))
        .bind(scope)
        .bind(owner_id)
        .bind(name)
        .fetch_optional(&mut *tx)
        .await?;
        let row = row.ok_or(DbError::NotFound)?;
        sqlx::query("DELETE FROM secrets WHERE scope = ? AND owner_id IS ? AND name = ?")
            .bind(scope)
            .bind(owner_id)
            .bind(secret_name(name))
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(row)
    }
}

impl Db {
    /// The private sessions of a user that are not archived, as `(workspace id, session id)`.
    /// A change of a user key goes to the runners of these sessions.
    pub async fn private_sessions_of(&self, user_id: &str) -> Result<Vec<(String, String)>> {
        Ok(sqlx::query_as(
            "SELECT workspace_id, id FROM sessions
             WHERE private = 1 AND created_by = ? AND archived_at IS NULL",
        )
        .bind(user_id)
        .fetch_all(&self.pool)
        .await?)
    }

    /// The ids of the private children (delegates and side chats) of a session.
    pub async fn private_children_of(&self, id: &str) -> Result<Vec<String>> {
        Ok(
            sqlx::query_scalar("SELECT id FROM sessions WHERE parent_session_id = ? AND private = 1")
                .bind(id)
                .fetch_all(&self.pool)
                .await?,
        )
    }
}
