//! The seam between the app and the workspace container containers.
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

/// Called with the ID of a workspace whose runner the host stopped on its own (the idle timer).
pub type StopListener = Arc<dyn Fn(String) + Send + Sync>;

/// The waits (in seconds) between the attempts to start a dead container: 2, 5, 15 and 60
/// seconds, and then 5 minutes for each next attempt.
pub const RECOVER_BACKOFF: [u64; 5] = [2, 5, 15, 60, 300];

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

    /// Replace the runner container with a new one from the current image. The data stays.
    /// A running runner is stopped and started again. The default body is not supported.
    async fn recreate(&self, _workspace_id: &str) -> Result<(), HostError> {
        Err(HostError("recreate is not supported".to_owned()))
    }

    /// Make sure that a workspace image is on the host (WI-169). With `pull`, a missing image is
    /// pulled. The default body accepts each image (the host has no Docker).
    async fn check_image(&self, _image: &str, _pull: bool) -> Result<(), HostError> {
        Ok(())
    }

    /// `Some(true)` if the runner container of the workspace uses an older image than the
    /// configured runner image. `None` if the host cannot tell (the default body).
    async fn runner_image_outdated(&self, _workspace_id: &str) -> Option<bool> {
        None
    }

    /// Where `/ws` of the runner container is. `None` if the host cannot tell (the default body).
    fn data_place(&self, _workspace_id: &str) -> Option<perry_protocol::DataPlace> {
        None
    }

    /// Change the instance default workspace image (an update does this, WI-114). The default
    /// body does nothing.
    fn set_default_workspace_image(&self, _image: &str) {}

    /// Start the container again when it is dead (exited or missing) while the database says
    /// that it should run. It uses the rules of the start at server start. It does nothing
    /// (`Ok(false)`) when the container runs, when an admin stopped it, when the workspace
    /// is archived, or when the host cannot do this (the default body). `Ok(true)` means that
    /// it started a container.
    async fn recover(&self, _workspace_id: &str) -> Result<bool, HostError> {
        Ok(false)
    }

    /// The waits between the attempts to start a dead container. The last wait repeats.
    fn recover_backoff(&self) -> Vec<std::time::Duration> {
        RECOVER_BACKOFF
            .iter()
            .map(|s| std::time::Duration::from_secs(*s))
            .collect()
    }

    /// Bring the runners in step with the database. Called once at server start.
    /// Returns the IDs of the workspaces whose runner runs afterwards.
    async fn startup(&self) -> Result<Vec<String>, HostError>;

    /// The IDs of the workspaces whose runner container runs now. The image check uses it for
    /// the runners that have no connection. The default body gives none.
    async fn running_workspaces(&self) -> Vec<String> {
        Vec::new()
    }

    /// Set the listener for runner stops that the host does by itself (the idle timer).
    /// Call it before [`WorkspaceHost::startup`].
    fn set_stop_listener(&self, _listener: StopListener) {}

    /// Note that the workspace is in use. It resets an idle timer.
    fn record_activity(&self, _workspace_id: &str) {}

    /// Hold the workspace active until the returned value is dropped. The idle timer does not
    /// stop a runner that has a guard. The pool takes one for each running session. The default
    /// body gives none (the host has no idle timer).
    fn activity_guard(&self, _workspace_id: &str) -> Option<Box<dyn std::any::Any + Send + Sync>> {
        None
    }

    /// Stop the background tasks of the host. It does not stop any runner.
    async fn shutdown(&self) {}
}

/// The production host: [`WorkspaceRuntime`] with Docker.
pub struct RuntimeHost {
    runtime: Arc<WorkspaceRuntime>,
    idle_loop: Mutex<Option<tokio::task::JoinHandle<()>>>,
    listener: Mutex<Option<StopListener>>,
}

impl RuntimeHost {
    pub fn new(runtime: Arc<WorkspaceRuntime>) -> Self {
        Self {
            runtime,
            idle_loop: Mutex::new(None),
            listener: Mutex::new(None),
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

    async fn recreate(&self, id: &str) -> Result<(), HostError> {
        self.runtime.recreate(id).await.map(|_| ()).map_err(err)
    }

    async fn check_image(&self, image: &str, pull: bool) -> Result<(), HostError> {
        self.runtime.check_image(image, pull).await.map_err(err)
    }

    async fn runner_image_outdated(&self, id: &str) -> Option<bool> {
        self.runtime.runner_image_outdated(id).await
    }

    fn data_place(&self, id: &str) -> Option<perry_protocol::DataPlace> {
        use crate::docker::WsMount;
        self.runtime.ws_mount(id).map(|m| match m {
            WsMount::Volume(_) => perry_protocol::DataPlace::Volume,
            WsMount::Folder(_) => perry_protocol::DataPlace::Folder,
        })
    }

    async fn recover(&self, id: &str) -> Result<bool, HostError> {
        self.runtime.recover(id).await.map_err(err)
    }

    fn set_default_workspace_image(&self, image: &str) {
        self.runtime.set_default_image(image);
    }

    async fn startup(&self) -> Result<Vec<String>, HostError> {
        let report = self.runtime.reconcile().await.map_err(err)?;
        for (id, reason) in &report.failed {
            tracing::warn!(workspace = %id, reason, "a runner did not start at server start");
        }
        // The host runs the idle loop itself, so that it can tell the app about each stop.
        let idle = self.runtime.idle_check_interval().map(|every| {
            let runtime = self.runtime.clone();
            let listener = self
                .listener
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            tokio::spawn(async move {
                loop {
                    tokio::time::sleep(every).await;
                    match runtime.stop_idle().await {
                        Ok(stopped) => {
                            for id in stopped {
                                tracing::info!(workspace = %id, "runner stopped: idle");
                                if let Some(listener) = &listener {
                                    listener(id);
                                }
                            }
                        }
                        Err(e) => tracing::warn!(error = %e, "idle check failed"),
                    }
                }
            })
        });
        *self.idle_loop.lock().unwrap_or_else(|e| e.into_inner()) = idle;
        Ok(report.running)
    }

    async fn running_workspaces(&self) -> Vec<String> {
        self.runtime.running_workspaces().await
    }

    fn set_stop_listener(&self, listener: StopListener) {
        *self.listener.lock().unwrap_or_else(|e| e.into_inner()) = Some(listener);
    }

    fn record_activity(&self, id: &str) {
        self.runtime.record_activity(id);
    }

    fn activity_guard(&self, id: &str) -> Option<Box<dyn std::any::Any + Send + Sync>> {
        Some(Box::new(self.runtime.activity_guard(id)))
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
