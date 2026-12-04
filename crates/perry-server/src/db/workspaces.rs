//! Repositories for `workspaces` and `workspace_members`.

use sqlx::QueryBuilder;

use super::enums::Role;
use super::error::{DbError, Result};
use super::models::{Member, NewWorkspace, UpdateWorkspace, Workspace, WorkspaceFilter};
use super::{Db, new_id, now};

impl Db {
    /// Create a workspace and add the owner as a member with role `owner`. One transaction.
    pub async fn create_workspace(&self, new: NewWorkspace) -> Result<Workspace> {
        let mut tx = self.begin_write().await?;
        let now = now();
        let ws: Workspace = sqlx::query_as(
            "INSERT INTO workspaces (id, slug, name, owner_id, runner_image, created_at)
             VALUES (?, ?, ?, ?, ?, ?) RETURNING *",
        )
        .bind(new_id())
        .bind(&new.slug)
        .bind(&new.name)
        .bind(&new.owner_id)
        .bind(&new.runner_image)
        .bind(&now)
        .fetch_one(&mut *tx)
        .await?;
        sqlx::query(
            "INSERT INTO workspace_members (workspace_id, user_id, role, added_by, added_at)
             VALUES (?, ?, 'owner', ?, ?)",
        )
        .bind(&ws.id)
        .bind(&new.owner_id)
        .bind(&new.owner_id)
        .bind(&now)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(ws)
    }

    /// Get a workspace by ID. Archived workspaces are included.
    pub async fn get_workspace(&self, id: &str) -> Result<Option<Workspace>> {
        Ok(sqlx::query_as("SELECT * FROM workspaces WHERE id = ?")
            .bind(id)
            .fetch_optional(&self.pool)
            .await?)
    }

    /// Get a workspace by slug. Archived workspaces are included.
    pub async fn get_workspace_by_slug(&self, slug: &str) -> Result<Option<Workspace>> {
        Ok(sqlx::query_as("SELECT * FROM workspaces WHERE slug = ?")
            .bind(slug)
            .fetch_optional(&self.pool)
            .await?)
    }

    /// List workspaces by name. Archived ones only with `include_archived`.
    pub async fn list_workspaces(&self, filter: WorkspaceFilter) -> Result<Vec<Workspace>> {
        let mut q = QueryBuilder::new("SELECT w.* FROM workspaces w WHERE 1 = 1");
        if let Some(user) = &filter.member_user_id {
            q.push(" AND w.id IN (SELECT workspace_id FROM workspace_members WHERE user_id = ")
                .push_bind(user.clone())
                .push(")");
        }
        if !filter.include_archived {
            q.push(" AND w.archived_at IS NULL");
        }
        q.push(" ORDER BY w.name, w.id");
        Ok(q.build_query_as().fetch_all(&self.pool).await?)
    }

    /// Update a workspace. A `None` field keeps its value.
    pub async fn update_workspace(&self, id: &str, u: UpdateWorkspace) -> Result<Workspace> {
        sqlx::query_as(
            "UPDATE workspaces SET
                name = COALESCE(?, name),
                runner_state = COALESCE(?, runner_state),
                runner_container_id = CASE WHEN ? THEN ? ELSE runner_container_id END,
                runner_image = CASE WHEN ? THEN ? ELSE runner_image END,
                auto_continue = COALESCE(?, auto_continue),
                image_override = CASE WHEN ? THEN ? ELSE image_override END,
                cpus_override = CASE WHEN ? THEN ? ELSE cpus_override END,
                memory_override = CASE WHEN ? THEN ? ELSE memory_override END
             WHERE id = ? RETURNING *",
        )
        .bind(&u.name)
        .bind(&u.runner_state)
        .bind(u.runner_container_id.is_some())
        .bind(u.runner_container_id.flatten())
        .bind(u.runner_image.is_some())
        .bind(u.runner_image.flatten())
        .bind(u.auto_continue)
        .bind(u.image_override.is_some())
        .bind(u.image_override.flatten())
        .bind(u.cpus_override.is_some())
        .bind(u.cpus_override.flatten())
        .bind(u.memory_override.is_some())
        .bind(u.memory_override.flatten())
        .bind(id)
        .fetch_optional(&self.pool)
        .await?
        .ok_or(DbError::NotFound)
    }

    /// Archive a workspace. The call is idempotent. The first archive time stays.
    pub async fn archive_workspace(&self, id: &str) -> Result<Workspace> {
        sqlx::query_as(
            "UPDATE workspaces SET archived_at = COALESCE(archived_at, ?) WHERE id = ? RETURNING *",
        )
        .bind(now())
        .bind(id)
        .fetch_optional(&self.pool)
        .await?
        .ok_or(DbError::NotFound)
    }

    /// Restore an archived workspace (idempotent).
    pub async fn unarchive_workspace(&self, id: &str) -> Result<Workspace> {
        sqlx::query_as("UPDATE workspaces SET archived_at = NULL WHERE id = ? RETURNING *")
            .bind(id)
            .fetch_optional(&self.pool)
            .await?
            .ok_or(DbError::NotFound)
    }

    /// Delete a workspace and everything inside it (projects, sessions, schedules,
    /// members, config files and secrets). Use [`Db::archive_workspace`] in normal use.
    pub async fn delete_workspace(&self, id: &str) -> Result<()> {
        let done = sqlx::query("DELETE FROM workspaces WHERE id = ?")
            .bind(id)
            .execute(&self.pool)
            .await?;
        if done.rows_affected() == 0 {
            return Err(DbError::NotFound);
        }
        Ok(())
    }

    /// Add a member. It fails with `Conflict` when the user is already a member.
    pub async fn add_member(
        &self,
        workspace_id: &str,
        user_id: &str,
        role: Role,
        added_by: &str,
    ) -> Result<Member> {
        Ok(sqlx::query_as(
            "INSERT INTO workspace_members (workspace_id, user_id, role, added_by, added_at)
             VALUES (?, ?, ?, ?, ?) RETURNING *",
        )
        .bind(workspace_id)
        .bind(user_id)
        .bind(role)
        .bind(added_by)
        .bind(now())
        .fetch_one(&self.pool)
        .await?)
    }

    /// Get one member.
    pub async fn get_member(&self, workspace_id: &str, user_id: &str) -> Result<Option<Member>> {
        Ok(
            sqlx::query_as(
                "SELECT * FROM workspace_members WHERE workspace_id = ? AND user_id = ?",
            )
            .bind(workspace_id)
            .bind(user_id)
            .fetch_optional(&self.pool)
            .await?,
        )
    }

    /// List the members of a workspace, oldest first.
    pub async fn list_members(&self, workspace_id: &str) -> Result<Vec<Member>> {
        Ok(sqlx::query_as(
            "SELECT * FROM workspace_members WHERE workspace_id = ? ORDER BY added_at, user_id",
        )
        .bind(workspace_id)
        .fetch_all(&self.pool)
        .await?)
    }

    /// List the memberships of a user.
    pub async fn list_memberships(&self, user_id: &str) -> Result<Vec<Member>> {
        Ok(sqlx::query_as(
            "SELECT * FROM workspace_members WHERE user_id = ? ORDER BY added_at, workspace_id",
        )
        .bind(user_id)
        .fetch_all(&self.pool)
        .await?)
    }

    /// Change the role of a member. It fails with `Conflict` for the last owner.
    pub async fn update_member_role(
        &self,
        workspace_id: &str,
        user_id: &str,
        role: Role,
    ) -> Result<Member> {
        let mut tx = self.begin_write().await?;
        let current: Role = sqlx::query_scalar(
            "SELECT role FROM workspace_members WHERE workspace_id = ? AND user_id = ?",
        )
        .bind(workspace_id)
        .bind(user_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(DbError::NotFound)?;
        if current == Role::Owner && role != Role::Owner {
            ensure_other_owner(&mut tx, workspace_id, user_id).await?;
        }
        let member = sqlx::query_as(
            "UPDATE workspace_members SET role = ? WHERE workspace_id = ? AND user_id = ?
             RETURNING *",
        )
        .bind(role)
        .bind(workspace_id)
        .bind(user_id)
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(member)
    }

    /// Remove a member. It fails with `Conflict` for the last owner.
    pub async fn remove_member(&self, workspace_id: &str, user_id: &str) -> Result<()> {
        let mut tx = self.begin_write().await?;
        let current: Role = sqlx::query_scalar(
            "SELECT role FROM workspace_members WHERE workspace_id = ? AND user_id = ?",
        )
        .bind(workspace_id)
        .bind(user_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(DbError::NotFound)?;
        if current == Role::Owner {
            ensure_other_owner(&mut tx, workspace_id, user_id).await?;
        }
        sqlx::query("DELETE FROM workspace_members WHERE workspace_id = ? AND user_id = ?")
            .bind(workspace_id)
            .bind(user_id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(())
    }
}

async fn ensure_other_owner(
    tx: &mut sqlx::SqliteConnection,
    workspace_id: &str,
    user_id: &str,
) -> Result<()> {
    let others: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM workspace_members
         WHERE workspace_id = ? AND role = 'owner' AND user_id <> ?",
    )
    .bind(workspace_id)
    .bind(user_id)
    .fetch_one(tx)
    .await?;
    if others == 0 {
        return Err(DbError::Conflict(
            "a workspace needs at least one owner".into(),
        ));
    }
    Ok(())
}
