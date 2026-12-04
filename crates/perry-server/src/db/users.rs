//! Repositories for `users` and `api_tokens`.

use super::enums::TokenKind;
use super::error::{DbError, Result};
use super::models::{ApiToken, NewApiToken, OidcLogin, User};
use super::{Db, new_id, now};

impl Db {
    /// Create the user of an OIDC identity, or update its email, name, admin flag and
    /// `last_seen_at`. The key is `(issuer, sub)`.
    pub async fn upsert_user_from_oidc(&self, login: OidcLogin) -> Result<User> {
        let now = now();
        let user = sqlx::query_as::<_, User>(
            "INSERT INTO users (id, oidc_issuer, oidc_sub, email, display_name, is_admin,
                                created_at, last_seen_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?)
             ON CONFLICT (oidc_issuer, oidc_sub) DO UPDATE SET
                email = excluded.email,
                display_name = excluded.display_name,
                is_admin = excluded.is_admin,
                last_seen_at = excluded.last_seen_at
             RETURNING *",
        )
        .bind(new_id())
        .bind(&login.issuer)
        .bind(&login.sub)
        .bind(&login.email)
        .bind(&login.display_name)
        .bind(login.is_admin)
        .bind(&now)
        .bind(&now)
        .fetch_one(&self.pool)
        .await?;
        Ok(user)
    }

    /// Get a user by ID.
    pub async fn get_user(&self, id: &str) -> Result<Option<User>> {
        Ok(sqlx::query_as("SELECT * FROM users WHERE id = ?")
            .bind(id)
            .fetch_optional(&self.pool)
            .await?)
    }

    /// Get a user by OIDC issuer and subject.
    pub async fn get_user_by_oidc(&self, issuer: &str, sub: &str) -> Result<Option<User>> {
        Ok(
            sqlx::query_as("SELECT * FROM users WHERE oidc_issuer = ? AND oidc_sub = ?")
                .bind(issuer)
                .bind(sub)
                .fetch_optional(&self.pool)
                .await?,
        )
    }

    /// List all users, oldest first.
    pub async fn list_users(&self) -> Result<Vec<User>> {
        Ok(sqlx::query_as(
            "SELECT * FROM users WHERE oidc_issuer <> 'perry:system' ORDER BY created_at, id",
        )
        .fetch_all(&self.pool)
        .await?)
    }

    /// Find users by a part of the display name or the email. The match ignores case.
    /// An empty (or blank) query gives no user. At most `limit` users, ordered by name,
    /// email and ID.
    pub async fn search_users(&self, query: &str, limit: u32) -> Result<Vec<User>> {
        let query = query.trim();
        if query.is_empty() {
            return Ok(Vec::new());
        }
        // `%`, `_` and the escape character are plain text in the query.
        let mut pattern = String::from("%");
        for c in query.chars() {
            if matches!(c, '%' | '_' | '\\') {
                pattern.push('\\');
            }
            pattern.push(c);
        }
        pattern.push('%');
        Ok(sqlx::query_as(
            "SELECT * FROM users
             WHERE oidc_issuer <> 'perry:system'
               AND (display_name LIKE ?1 ESCAPE '\\' OR email LIKE ?1 ESCAPE '\\')
             ORDER BY COALESCE(display_name, email), email, id
             LIMIT ?2",
        )
        .bind(pattern)
        .bind(i64::from(limit))
        .fetch_all(&self.pool)
        .await?)
    }

    /// Whether the user is an owner member of a workspace that is not archived.
    pub async fn owns_a_workspace(&self, user_id: &str) -> Result<bool> {
        let found: Option<i64> = sqlx::query_scalar(
            "SELECT 1 FROM workspace_members m JOIN workspaces w ON w.id = m.workspace_id
             WHERE m.user_id = ? AND m.role = 'owner' AND w.archived_at IS NULL LIMIT 1",
        )
        .bind(user_id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(found.is_some())
    }

    /// Set or clear the instance admin flag.
    pub async fn set_user_admin(&self, id: &str, is_admin: bool) -> Result<User> {
        sqlx::query_as("UPDATE users SET is_admin = ? WHERE id = ? RETURNING *")
            .bind(is_admin)
            .bind(id)
            .fetch_optional(&self.pool)
            .await?
            .ok_or(DbError::NotFound)
    }

    /// Set `last_seen_at` to now.
    pub async fn touch_user(&self, id: &str) -> Result<()> {
        let done = sqlx::query("UPDATE users SET last_seen_at = ? WHERE id = ?")
            .bind(now())
            .bind(id)
            .execute(&self.pool)
            .await?;
        if done.rows_affected() == 0 {
            return Err(DbError::NotFound);
        }
        Ok(())
    }

    /// Delete a user and its tokens. It fails with `Conflict` while the user owns a
    /// workspace (`owner_id`), is the last owner member of a workspace, or is the creator
    /// of sessions, schedules, members or files.
    pub async fn delete_user(&self, id: &str) -> Result<()> {
        let mut tx = self.begin_write().await?;
        let sole_owner: Option<String> = sqlx::query_scalar(
            "SELECT m.workspace_id FROM workspace_members m
             WHERE m.user_id = ? AND m.role = 'owner'
               AND NOT EXISTS (SELECT 1 FROM workspace_members o
                               WHERE o.workspace_id = m.workspace_id AND o.role = 'owner'
                                 AND o.user_id <> m.user_id)
             LIMIT 1",
        )
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?;
        if sole_owner.is_some() {
            return Err(DbError::Conflict(
                "the user is the last owner of a workspace".into(),
            ));
        }
        let done = sqlx::query("DELETE FROM users WHERE id = ?")
            .bind(id)
            .execute(&mut *tx)
            .await?;
        if done.rows_affected() == 0 {
            return Err(DbError::NotFound);
        }
        tx.commit().await?;
        Ok(())
    }

    /// Store a token hash.
    pub async fn create_api_token(&self, new: NewApiToken) -> Result<ApiToken> {
        Ok(sqlx::query_as(
            "INSERT INTO api_tokens (id, user_id, kind, token_hash, name, created_at, expires_at)
             VALUES (?, ?, ?, ?, ?, ?, ?) RETURNING *",
        )
        .bind(new_id())
        .bind(&new.user_id)
        .bind(new.kind)
        .bind(&new.token_hash)
        .bind(&new.name)
        .bind(now())
        .bind(&new.expires_at)
        .fetch_one(&self.pool)
        .await?)
    }

    /// Find a token by its hash. It does not check `expires_at`. The caller compares it with now.
    pub async fn get_api_token_by_hash(&self, token_hash: &[u8]) -> Result<Option<ApiToken>> {
        Ok(
            sqlx::query_as("SELECT * FROM api_tokens WHERE token_hash = ?")
                .bind(token_hash)
                .fetch_optional(&self.pool)
                .await?,
        )
    }

    /// List the tokens of a user, newest first. Filter by kind when `kind` is set.
    pub async fn list_api_tokens(
        &self,
        user_id: &str,
        kind: Option<TokenKind>,
    ) -> Result<Vec<ApiToken>> {
        Ok(sqlx::query_as(
            "SELECT * FROM api_tokens WHERE user_id = ? AND (? IS NULL OR kind = ?)
             ORDER BY created_at DESC, id DESC",
        )
        .bind(user_id)
        .bind(kind)
        .bind(kind)
        .fetch_all(&self.pool)
        .await?)
    }

    /// Set `last_used_at` to now.
    pub async fn touch_api_token(&self, id: &str) -> Result<()> {
        let done = sqlx::query("UPDATE api_tokens SET last_used_at = ? WHERE id = ?")
            .bind(now())
            .bind(id)
            .execute(&self.pool)
            .await?;
        if done.rows_affected() == 0 {
            return Err(DbError::NotFound);
        }
        Ok(())
    }

    /// Delete one token (logout or revoke).
    pub async fn delete_api_token(&self, id: &str) -> Result<()> {
        let done = sqlx::query("DELETE FROM api_tokens WHERE id = ?")
            .bind(id)
            .execute(&self.pool)
            .await?;
        if done.rows_affected() == 0 {
            return Err(DbError::NotFound);
        }
        Ok(())
    }

    /// Delete the tokens with `expires_at` before `before`. Returns the number deleted.
    pub async fn delete_expired_api_tokens(&self, before: &str) -> Result<u64> {
        Ok(
            sqlx::query("DELETE FROM api_tokens WHERE expires_at IS NOT NULL AND expires_at < ?")
                .bind(before)
                .execute(&self.pool)
                .await?
                .rows_affected(),
        )
    }
}
