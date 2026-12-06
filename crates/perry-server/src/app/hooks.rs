//! [`WorkspaceHooks`] with the workspace host (WI-013).
//!
//! - `created` and `restored` start the runner in the background. The request does not wait
//!   for the image pull or the health check. A failure is logged. The first runner request
//!   calls `ensure_running` again.
//! - `archived` closes the runner connection and stops the runner.
//! - `recreate` replaces the runner container and closes the connection
//!   (`RunnerPool::recreate_runner`).
//! - `deleted` removes the runner and its data, and closes the connection (`RunnerPool::remove_runner`). A failure keeps
//!   the workspace (the API handler checks this).

use std::str::FromStr;
use std::sync::Arc;

use async_trait::async_trait;
use perry_protocol::WorkspaceId;

use super::host::WorkspaceHost;
use super::pool::RunnerPool;
use crate::api::WorkspaceHooks;
use crate::db;

pub struct RuntimeHooks {
    host: Arc<dyn WorkspaceHost>,
    pool: Arc<RunnerPool>,
}

impl RuntimeHooks {
    pub fn new(host: Arc<dyn WorkspaceHost>, pool: Arc<RunnerPool>) -> Self {
        Self { host, pool }
    }

    /// Start the runner in the background. The pool holds the lifecycle lock of the workspace
    /// during the start, so a delete cannot run between the start and its own removal.
    fn start_in_background(&self, workspace: &db::Workspace) {
        let pool = self.pool.clone();
        let Ok(id) = WorkspaceId::from_str(&workspace.id) else {
            return;
        };
        tokio::spawn(async move {
            if let Err(err) = pool.start_runner(id).await {
                tracing::warn!(workspace = %id, %err, "cannot start the runner");
            }
        });
    }

    async fn evict(&self, workspace: &db::Workspace) {
        if let Ok(id) = WorkspaceId::from_str(&workspace.id) {
            self.pool.evict(id).await;
        }
    }
}

#[async_trait]
impl WorkspaceHooks for RuntimeHooks {
    async fn created(&self, workspace: &db::Workspace) -> Result<(), String> {
        self.start_in_background(workspace);
        Ok(())
    }

    async fn restored(&self, workspace: &db::Workspace) -> Result<(), String> {
        self.start_in_background(workspace);
        Ok(())
    }

    // Stop or remove the runner first, then close the connection. A request that races with
    // this either fails in `ensure_running` (the workspace is archived) or finds its
    // connection closed here. The order never leaves a client for a stopped runner.
    async fn archived(&self, workspace: &db::Workspace) -> Result<(), String> {
        let result = self.host.stop(&workspace.id).await;
        self.evict(workspace).await;
        result.map_err(|e| e.to_string())
    }

    async fn deleted(&self, workspace: &db::Workspace) -> Result<(), String> {
        // The pool takes the lifecycle lock of the workspace, removes the runner and closes the
        // connection. A request cannot start the runner again in between.
        let id = WorkspaceId::from_str(&workspace.id).map_err(|e| e.to_string())?;
        self.pool.remove_runner(id).await.map_err(|e| e.to_string())
    }

    async fn recreate(&self, workspace: &db::Workspace) -> Result<(), String> {
        let id = WorkspaceId::from_str(&workspace.id).map_err(|e| e.to_string())?;
        self.pool
            .recreate_runner(id)
            .await
            .map_err(|e| e.to_string())?;
        // Connect at once when a turn waits for its continue. The new runner then continues
        // it, and the user does not need to open the workspace first. A recreate of a stopped
        // workspace must not start it, so without such a turn we do nothing.
        if self.pool.has_pending_continue(id).await {
            let pool = self.pool.clone();
            tokio::spawn(async move {
                if let Err(err) = pool.connect_runner(id).await {
                    tracing::warn!(workspace = %id, %err, "cannot connect to the new runner");
                }
            });
        }
        Ok(())
    }

    async fn check_image(&self, image: &str, pull: bool) -> Result<(), String> {
        self.host
            .check_image(image, pull)
            .await
            .map_err(|e| e.to_string())
    }

    async fn delete_failed(&self, workspace: &db::Workspace) {
        if let Ok(id) = WorkspaceId::from_str(&workspace.id) {
            self.pool.allow_starts(id).await;
        }
    }
}
