//! Repository for `agent_actions` (migration 0158, WI-158, design-v10 section 4.2).
//!
//! The table is the record of the changes that an agent makes. The target is a short safe text
//! (an id, a path or a name). It never has a secret value or the raw arguments of a call.

use sqlx::FromRow;

use super::error::Result;
use super::{Db, new_id, now};

/// One row of `agent_actions`.
#[derive(Debug, Clone, PartialEq, Eq, FromRow)]
pub struct AgentActionRow {
    pub id: String,
    pub workspace_id: String,
    pub session_id: String,
    pub user_id: String,
    pub tool: String,
    pub action: String,
    pub target: String,
    pub level: String,
    pub confirmed_by: Option<String>,
    pub result: String,
    pub created_at: String,
}

/// The data of a new record.
#[derive(Debug, Clone)]
pub struct NewAgentAction<'a> {
    pub workspace_id: &'a str,
    pub session_id: &'a str,
    pub user_id: &'a str,
    pub tool: &'a str,
    pub action: &'a str,
    pub target: &'a str,
    pub level: &'a str,
    pub confirmed_by: Option<&'a str>,
    pub result: &'a str,
}

impl Db {
    /// Add a record. Returns its id.
    pub async fn insert_agent_action(&self, new: NewAgentAction<'_>) -> Result<String> {
        let id = new_id();
        sqlx::query(
            "INSERT INTO agent_actions (id, workspace_id, session_id, user_id, tool, action,
                 target, level, confirmed_by, result, created_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&id)
        .bind(new.workspace_id)
        .bind(new.session_id)
        .bind(new.user_id)
        .bind(new.tool)
        .bind(new.action)
        .bind(new.target)
        .bind(new.level)
        .bind(new.confirmed_by)
        .bind(new.result)
        .bind(now())
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    /// Set the result of a record. Only a record that is still `started` changes.
    pub async fn finish_agent_action(&self, id: &str, result: &str) -> Result<()> {
        sqlx::query("UPDATE agent_actions SET result = ? WHERE id = ? AND result = 'started'")
            .bind(result)
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// The newest records of a workspace, newest first.
    pub async fn list_agent_actions(
        &self,
        workspace_id: &str,
        limit: u32,
    ) -> Result<Vec<AgentActionRow>> {
        Ok(sqlx::query_as(
            "SELECT id, workspace_id, session_id, user_id, tool, action, target, level,
                    confirmed_by, result, created_at
             FROM agent_actions WHERE workspace_id = ?
             ORDER BY created_at DESC, id DESC LIMIT ?",
        )
        .bind(workspace_id)
        .bind(i64::from(limit))
        .fetch_all(&self.pool)
        .await?)
    }
}
