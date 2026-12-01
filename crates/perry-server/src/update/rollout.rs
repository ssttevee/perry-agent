//! What the update needs from the rest of the server: the image check of one workspace, the
//! recreate and the result prompt. [`StateRollout`] is the real one. Tests use a fake.

use std::sync::{Arc, Weak};

use async_trait::async_trait;
use perry_protocol::WorkspaceId;

use super::TellError;
use crate::api::{ApiErr, AppState, StateInner};
use crate::app::{DriftOutcome, RunnerPool};
use crate::db;

#[async_trait]
pub trait Rollout: Send + Sync + 'static {
    /// Check the container image of a workspace. An idle container with an old image is
    /// created again.
    async fn check_workspace(&self, workspace_id: &str) -> DriftOutcome;
    /// Create the container of a workspace again (the admin operation).
    async fn recreate_workspace(&self, workspace: &db::Workspace) -> Result<(), String>;
    /// Send the result prompt to a session.
    async fn tell(&self, session_id: &str, text: &str) -> Result<(), TellError>;
}

/// The real rollout. It holds the state weakly.
pub struct StateRollout {
    state: Weak<StateInner>,
    pool: Arc<RunnerPool>,
}

impl StateRollout {
    pub fn new(state: &AppState, pool: Arc<RunnerPool>) -> Self {
        Self {
            state: state.downgrade(),
            pool,
        }
    }

    fn state(&self) -> Option<AppState> {
        AppState::upgrade(&self.state)
    }
}

#[async_trait]
impl Rollout for StateRollout {
    async fn check_workspace(&self, workspace_id: &str) -> DriftOutcome {
        let Ok(id) = workspace_id.parse::<WorkspaceId>() else {
            return DriftOutcome::Unknown;
        };
        self.pool.check_image_drift_outcome(id).await
    }

    async fn recreate_workspace(&self, workspace: &db::Workspace) -> Result<(), String> {
        let state = self.state().ok_or("the server stops")?;
        state.hooks.recreate(workspace).await
    }

    async fn tell(&self, session_id: &str, text: &str) -> Result<(), TellError> {
        let st = self
            .state()
            .ok_or_else(|| TellError::Failed("the server stops".to_owned()))?;
        let failed = |e: ApiErr| TellError::Failed(e.message);
        let Some(row) = st
            .db
            .get_session(session_id)
            .await
            .map_err(|e| TellError::Failed(e.to_string()))?
        else {
            return Err(TellError::Gone);
        };
        if row.archived_at.is_some() {
            return Err(TellError::Gone);
        }
        crate::api::sessions::send_system_prompt(&st, &row, text)
            .await
            .map_err(failed)
    }
}
