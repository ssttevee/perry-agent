//! The seam between the app and the workspace runner containers.
//!
//! [`WorkspaceHost`] has the few operations that the app needs from the container
//! lifecycle. [`RuntimeHost`] implements it with [`WorkspaceRuntime`] (WI-013). Tests
//! implement it with a fake that starts an in-process runner daemon.

use std::sync::{Arc, Mutex};

use async_trait::async_trait;

use crate::docker::{RunnerEndpoint, WorkspaceRuntime};

/// An error of a host operation. It has text only. The app logs it or shows it as "unavailable".
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct HostError(pub String);

/// The container lifecycle, as the app uses it.
#[async_trait]
pub trait WorkspaceHost: Send + Sync + 'static {
    /// Start the runner if needed, wait until it is healthy and return its endpoint.
    /// It must be safe to call from many tasks at the same time.
    async fn ensure_running(&self, workspace_id: &str) -> Result<RunnerEndpoint, HostError>;

    /// Stop the runner and keep its data.
    async fn stop(&self, workspace_id: &str) -> Result<(), HostError>;

    /// Remove the runner and its data.
    async fn remove(&self, workspace_id: &str) -> Result<(), HostError>;

    /// Bring the runners in step with the database. Called once at server start.
    /// Returns the IDs of the workspaces whose runner runs afterwards.
    async fn startup(&self) -> Result<Vec<String>, HostError>;

    /// Note that the workspace is in use. It resets an idle timer.
    fn record_activity(&self, _workspace_id: &str) {}

    /// Stop the background tasks of the host. It does not stop any runner.
    async fn shutdown(&self) {}
}

/// The production host: [`WorkspaceRuntime`] with Docker.
pub struct RuntimeHost {
    runtime: Arc<WorkspaceRuntime>,
    idle_loop: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

impl RuntimeHost {
    pub fn new(runtime: Arc<WorkspaceRuntime>) -> Self {
        Self {
            runtime,
            idle_loop: Mutex::new(None),
        }
    }
}

fn err(e: impl std::fmt::Display) -> HostError {
    HostError(e.to_string())
}

#[async_trait]
impl WorkspaceHost for RuntimeHost {
    async fn ensure_running(&self, id: &str) -> Result<RunnerEndpoint, HostError> {
        self.runtime.ensure_running(id).await.map_err(err)
    }

    async fn stop(&self, id: &str) -> Result<(), HostError> {
        self.runtime.stop(id).await.map_err(err)
    }

    async fn remove(&self, id: &str) -> Result<(), HostError> {
        self.runtime.remove(id).await.map_err(err)
    }

    async fn startup(&self) -> Result<Vec<String>, HostError> {
        let (report, idle) = self.runtime.startup().await.map_err(err)?;
        for (id, reason) in &report.failed {
            tracing::warn!(workspace = %id, reason, "a runner did not start at server start");
        }
        *self.idle_loop.lock().unwrap_or_else(|e| e.into_inner()) = idle;
        Ok(report.running)
    }

    fn record_activity(&self, id: &str) {
        self.runtime.record_activity(id);
    }

    async fn shutdown(&self) {
        if let Some(handle) = self
            .idle_loop
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            handle.abort();
        }
    }
}
