//! Access checks (design section 7).

use super::Db;
use super::enums::Role;
use super::error::Result;

/// An action that a user can try in a workspace or in the instance.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Action {
    /// See the workspace, its projects and sessions.
    View,
    /// Create sessions, send prompts, answer UI requests.
    UseSessions,
    /// Manage projects.
    ManageProjects,
    /// Manage schedules.
    ManageSchedules,
    /// Manage the workspace config layer.
    ManageWorkspaceConfig,
    /// Manage members.
    ManageMembers,
    /// Manage the workspace secrets.
    ManageSecrets,
    /// Change the environment settings of the workspace (WI-149).
    ManageEnv,
    /// Read and change the dotfiles of the workspace (WI-166). A dotfile can hold a token and
    /// can change what every command does, so only owners (and admins) can use it.
    ManageDotfiles,
    /// Delete or archive the workspace.
    DeleteWorkspace,
    /// Edit the global config layer. Instance admin only. Needs no workspace.
    EditGlobalConfig,
    /// Create a workspace that another user owns. Instance admin only. Needs no workspace.
    CreateWorkspaceForOthers,
}

impl Action {
    /// True when the action needs a workspace.
    pub fn is_workspace_action(self) -> bool {
        !matches!(
            self,
            Action::EditGlobalConfig | Action::CreateWorkspaceForOthers
        )
    }
}

/// The role table of design section 7, without the instance admin rule.
pub fn role_allows(role: Role, action: Action) -> bool {
    match action {
        Action::View => true,
        Action::UseSessions
        | Action::ManageProjects
        | Action::ManageSchedules
        | Action::ManageWorkspaceConfig => matches!(role, Role::Owner | Role::Editor),
        Action::ManageMembers
        | Action::ManageSecrets
        | Action::ManageEnv
        | Action::ManageDotfiles
        | Action::DeleteWorkspace => role == Role::Owner,
        Action::EditGlobalConfig | Action::CreateWorkspaceForOthers => false,
    }
}

impl Db {
    /// The role of a user in a workspace, or `None` for a non-member.
    /// An instance admin who is not a member also gets `None`. Use [`Db::can`] for permissions.
    pub async fn member_role(&self, user_id: &str, workspace_id: &str) -> Result<Option<Role>> {
        Ok(sqlx::query_scalar(
            "SELECT role FROM workspace_members WHERE workspace_id = ? AND user_id = ?",
        )
        .bind(workspace_id)
        .bind(user_id)
        .fetch_optional(&self.pool)
        .await?)
    }

    /// Check if a user can do an action.
    ///
    /// - An unknown user can do nothing.
    /// - An instance admin can do every action.
    /// - Other users need a role that allows the action. Actions without a workspace
    ///   (`EditGlobalConfig`, `CreateWorkspaceForOthers`) are for admins only.
    /// - A workspace action with `workspace_id = None` returns `false`, also for an admin.
    pub async fn can(
        &self,
        user_id: &str,
        action: Action,
        workspace_id: Option<&str>,
    ) -> Result<bool> {
        let is_admin: Option<bool> = sqlx::query_scalar("SELECT is_admin FROM users WHERE id = ?")
            .bind(user_id)
            .fetch_optional(&self.pool)
            .await?;
        let Some(is_admin) = is_admin else {
            return Ok(false);
        };
        if action.is_workspace_action() && workspace_id.is_none() {
            return Ok(false);
        }
        if is_admin {
            return Ok(true);
        }
        if !action.is_workspace_action() {
            return Ok(false);
        }
        let workspace_id = workspace_id.unwrap_or_default();
        Ok(self
            .member_role(user_id, workspace_id)
            .await?
            .is_some_and(|role| role_allows(role, action)))
    }
}
