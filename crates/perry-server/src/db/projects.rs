//! Repositories for `projects` and `worktrees`.

use super::error::{DbError, Result};
use super::models::{NewProject, NewWorktree, Project, UpdateProject, Worktree};
use super::{Db, new_id, now};

impl Db {
    /// Create a project. The slug is unique in the workspace, archived projects included.
    pub async fn create_project(&self, new: NewProject) -> Result<Project> {
        Ok(sqlx::query_as(
            "INSERT INTO projects (id, workspace_id, slug, name, git_url, default_branch, path,
                                   created_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?) RETURNING *",
        )
        .bind(new_id())
        .bind(&new.workspace_id)
        .bind(&new.slug)
        .bind(&new.name)
        .bind(&new.git_url)
        .bind(&new.default_branch)
        .bind(&new.path)
        .bind(now())
        .fetch_one(&self.pool)
        .await?)
    }

    /// Get a project by ID. Archived projects are included.
    pub async fn get_project(&self, id: &str) -> Result<Option<Project>> {
        Ok(sqlx::query_as("SELECT * FROM projects WHERE id = ?")
            .bind(id)
            .fetch_optional(&self.pool)
            .await?)
    }

    /// Get a project by workspace and slug.
    pub async fn get_project_by_slug(
        &self,
        workspace_id: &str,
        slug: &str,
    ) -> Result<Option<Project>> {
        Ok(
            sqlx::query_as("SELECT * FROM projects WHERE workspace_id = ? AND slug = ?")
                .bind(workspace_id)
                .bind(slug)
                .fetch_optional(&self.pool)
                .await?,
        )
    }

    /// List the projects of a workspace by name. Archived ones only with `include_archived`.
    pub async fn list_projects(
        &self,
        workspace_id: &str,
        include_archived: bool,
    ) -> Result<Vec<Project>> {
        Ok(sqlx::query_as(
            "SELECT * FROM projects WHERE workspace_id = ? AND (? OR archived_at IS NULL)
             ORDER BY name, id",
        )
        .bind(workspace_id)
        .bind(include_archived)
        .fetch_all(&self.pool)
        .await?)
    }

    /// Update a project. A `None` field keeps its value.
    pub async fn update_project(&self, id: &str, u: UpdateProject) -> Result<Project> {
        sqlx::query_as(
            "UPDATE projects SET
                name = COALESCE(?, name),
                git_url = CASE WHEN ? THEN ? ELSE git_url END,
                default_branch = CASE WHEN ? THEN ? ELSE default_branch END,
                path = COALESCE(?, path)
             WHERE id = ? RETURNING *",
        )
        .bind(&u.name)
        .bind(u.git_url.is_some())
        .bind(u.git_url.flatten())
        .bind(u.default_branch.is_some())
        .bind(u.default_branch.flatten())
        .bind(&u.path)
        .bind(id)
        .fetch_optional(&self.pool)
        .await?
        .ok_or(DbError::NotFound)
    }

    /// Archive a project (idempotent).
    pub async fn archive_project(&self, id: &str) -> Result<Project> {
        sqlx::query_as(
            "UPDATE projects SET archived_at = COALESCE(archived_at, ?) WHERE id = ? RETURNING *",
        )
        .bind(now())
        .bind(id)
        .fetch_optional(&self.pool)
        .await?
        .ok_or(DbError::NotFound)
    }

    /// Restore an archived project (idempotent).
    pub async fn unarchive_project(&self, id: &str) -> Result<Project> {
        sqlx::query_as("UPDATE projects SET archived_at = NULL WHERE id = ? RETURNING *")
            .bind(id)
            .fetch_optional(&self.pool)
            .await?
            .ok_or(DbError::NotFound)
    }

    /// Delete a project with its worktrees, sessions and schedules.
    pub async fn delete_project(&self, id: &str) -> Result<()> {
        let done = sqlx::query("DELETE FROM projects WHERE id = ?")
            .bind(id)
            .execute(&self.pool)
            .await?;
        if done.rows_affected() == 0 {
            return Err(DbError::NotFound);
        }
        Ok(())
    }

    /// Record a new worktree.
    pub async fn create_worktree(&self, new: NewWorktree) -> Result<Worktree> {
        Ok(sqlx::query_as(
            "INSERT INTO worktrees (id, project_id, path, branch, base_branch, created_at, base_commit)
             VALUES (?, ?, ?, ?, ?, ?, ?) RETURNING *",
        )
        .bind(new_id())
        .bind(&new.project_id)
        .bind(&new.path)
        .bind(&new.branch)
        .bind(&new.base_branch)
        .bind(now())
        .bind(&new.base_commit)
        .fetch_one(&self.pool)
        .await?)
    }

    /// Get a worktree by ID.
    pub async fn get_worktree(&self, id: &str) -> Result<Option<Worktree>> {
        Ok(sqlx::query_as("SELECT * FROM worktrees WHERE id = ?")
            .bind(id)
            .fetch_optional(&self.pool)
            .await?)
    }

    /// List the worktrees of a project, oldest first. Removed ones only with `include_removed`.
    pub async fn list_worktrees(
        &self,
        project_id: &str,
        include_removed: bool,
    ) -> Result<Vec<Worktree>> {
        Ok(sqlx::query_as(
            "SELECT * FROM worktrees WHERE project_id = ? AND (? OR removed_at IS NULL)
             ORDER BY created_at, id",
        )
        .bind(project_id)
        .bind(include_removed)
        .fetch_all(&self.pool)
        .await?)
    }

    /// Mark a worktree as removed (idempotent).
    pub async fn mark_worktree_removed(&self, id: &str) -> Result<Worktree> {
        sqlx::query_as(
            "UPDATE worktrees SET removed_at = COALESCE(removed_at, ?) WHERE id = ? RETURNING *",
        )
        .bind(now())
        .bind(id)
        .fetch_optional(&self.pool)
        .await?
        .ok_or(DbError::NotFound)
    }
}
