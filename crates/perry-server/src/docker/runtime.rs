//! The workspace runtime service.

use std::collections::HashMap;
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use chacha20poly1305::aead::OsRng;
use chacha20poly1305::aead::rand_core::RngCore;
use tokio::sync::{Mutex, OwnedMutexGuard};
use tokio::time::Instant;

use super::api::{
    ContainerInfo, ContainerSpec, DockerApi, DockerError, HelperSpec, Labels, VolumeInfo,
    VolumeSpec, WsMount,
};
use super::data_dir::{
    CHECK_MOVED_SCRIPT, EXIT_COPY_FAILED, EXIT_MOVED_ELSEWHERE, PREPARE_SCRIPT, PROBE_SCRIPT,
    normalize_data_dir, valid_workspace_id,
};
use super::health::RunnerHealth;
use super::{DockerConfig, MIN_STOP_TIMEOUT_SECS};
use crate::db::{Db, DbError, SecretScope, UpdateWorkspace, Workspace, WorkspaceFilter};

/// The name of the workspace secret that holds the runner token. The name is reserved:
/// the secrets API (WI-018) must not let users read or write it.
pub const RUNNER_TOKEN_SECRET: &str = "perry.runner_token";

pub(super) const LABEL_MANAGED: &str = "perry.managed";
pub(super) const LABEL_WORKSPACE: &str = "perry.workspace";
pub(super) const LABEL_KIND: &str = "perry.kind";

/// The name of the container and the network alias of a workspace runner.
pub fn container_name(workspace_id: &str) -> String {
    format!("perry-ws-{workspace_id}")
}

/// The name of the volume mounted at `/ws`.
pub fn data_volume_name(workspace_id: &str) -> String {
    format!("perry-ws-{workspace_id}-data")
}

/// The name of the volume mounted at `/var/lib/docker`.
pub fn docker_volume_name(workspace_id: &str) -> String {
    format!("perry-ws-{workspace_id}-docker")
}

/// Values of `workspaces.runner_state`.
///
/// - `none`: no container was ever started.
/// - `starting`, `running`: the workspace should run. Reconcile starts it again.
/// - `error`: the last operation failed. Reconcile tries to start it again.
/// - `stopping`, `stopped`: stopped on request or by the idle timer. Reconcile does not start it.
/// - `removing`: removal started and did not finish.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunnerState {
    None,
    Starting,
    Running,
    Stopping,
    Stopped,
    Removing,
    Error,
}

impl RunnerState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Starting => "starting",
            Self::Running => "running",
            Self::Stopping => "stopping",
            Self::Stopped => "stopped",
            Self::Removing => "removing",
            Self::Error => "error",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "none" => Self::None,
            "starting" => Self::Starting,
            "running" => Self::Running,
            "stopping" => Self::Stopping,
            "stopped" => Self::Stopped,
            "removing" => Self::Removing,
            "error" => Self::Error,
            _ => return None,
        })
    }
}

/// An error of the runtime.
#[derive(Debug, thiserror::Error)]
pub enum RuntimeError {
    #[error(transparent)]
    Db(#[from] DbError),
    #[error(transparent)]
    Docker(#[from] DockerError),
    #[error("workspace not found")]
    WorkspaceNotFound,
    #[error("workspace is archived")]
    Archived,
    /// The workspace image is not local and the pull failed.
    #[error("cannot pull the workspace image {image}: {reason}")]
    ImagePull { image: String, reason: String },
    #[error("the runner is not healthy: {0}")]
    Unhealthy(String),
    /// A container exists, but the stored token does not. Recreate the container.
    #[error("the runner token is missing for an existing container")]
    TokenMissing,
    /// The token in the container differs from the stored token. Recreate the container.
    #[error("the runner token does not match the container")]
    TokenMismatch,
    /// A resource with the expected name has no matching Perry labels.
    #[error("conflict: {0}")]
    Conflict(String),
    #[error("invalid docker config: {0}")]
    InvalidConfig(String),
    /// The data folder of a workspace is not ready. The old data is safe where it was.
    #[error("the data folder of the workspace is not ready: {0}")]
    DataFolder(String),
}

/// Where and how to connect to a runner.
#[derive(Clone, PartialEq, Eq)]
pub struct RunnerEndpoint {
    /// For example `ws://perry-ws-<id>:7070`.
    pub url: String,
    pub token: String,
}

impl std::fmt::Debug for RunnerEndpoint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RunnerEndpoint")
            .field("url", &self.url)
            .field("token", &"<redacted>")
            .finish()
    }
}

/// The result of [`WorkspaceRuntime::reconcile`].
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ReconcileReport {
    /// Workspaces that run after the call.
    pub running: Vec<String>,
    /// Workspaces that the call stopped.
    pub stopped: Vec<String>,
    /// Workspaces that failed, with the error text.
    pub failed: Vec<(String, String)>,
    /// Workspaces whose interrupted removal the call finished.
    pub removed: Vec<String>,
    /// Labeled containers with no workspace row. They are not removed.
    pub orphan_containers: Vec<String>,
    /// Labeled volumes with no workspace row. They are not removed.
    pub orphan_volumes: Vec<String>,
}

#[derive(Default)]
struct Activity {
    last: Option<Instant>,
    active: u32,
}

type ActivityMap = Arc<StdMutex<HashMap<String, Activity>>>;

/// While a guard lives, the idle timer does not stop the workspace.
/// Create one for each open client connection or running session.
pub struct ActivityGuard {
    map: ActivityMap,
    id: String,
}

impl Drop for ActivityGuard {
    fn drop(&mut self) {
        let mut map = self.map.lock().unwrap_or_else(|e| e.into_inner());
        let a = map.entry(self.id.clone()).or_default();
        a.active = a.active.saturating_sub(1);
        a.last = Some(Instant::now());
    }
}

/// Create, start, stop and remove workspace workspace containers.
///
/// One server process must own the Docker resources of its workspaces. The runtime
/// serializes all operations of one workspace with a lock in this process.
pub struct WorkspaceRuntime {
    db: Db,
    docker: Arc<dyn DockerApi>,
    health: Arc<dyn RunnerHealth>,
    config: DockerConfig,
    /// The instance default workspace image. It starts as `config.workspace_image`. An update
    /// changes it (WI-114).
    default_image: std::sync::RwLock<String>,
    locks: StdMutex<HashMap<String, Arc<Mutex<()>>>>,
    activity: ActivityMap,
    /// `workspace_data_dir` without a trailing `/`. `None` when the setting is off.
    data_dir: Option<String>,
    /// The `/ws` source of the container of each workspace, as the runtime saw it last.
    ws_mounts: StdMutex<HashMap<String, WsMount>>,
    /// The images whose last pull failed. Only the first failure gets logged as an error.
    failed_pulls: StdMutex<std::collections::HashSet<String>>,
}

impl WorkspaceRuntime {
    pub fn new(
        db: Db,
        docker: Arc<dyn DockerApi>,
        health: Arc<dyn RunnerHealth>,
        config: DockerConfig,
    ) -> Result<Self, RuntimeError> {
        if config.stop_timeout_secs < MIN_STOP_TIMEOUT_SECS {
            return Err(RuntimeError::InvalidConfig(format!(
                "stop_timeout_secs must be at least {MIN_STOP_TIMEOUT_SECS}"
            )));
        }
        if config.session_guard_max_quiet_secs == 0 {
            return Err(RuntimeError::InvalidConfig(
                "session_guard_max_quiet_secs must be at least 1".to_owned(),
            ));
        }
        super::limits::resolve(config.cpus, config.memory.as_deref(), None, None)
            .map_err(|e| RuntimeError::InvalidConfig(format!("[docker] {e}")))?;
        let data_dir = normalize_data_dir(&config.workspace_data_dir)
            .map_err(|e| RuntimeError::InvalidConfig(format!("[docker] {e}")))?;
        Ok(Self {
            data_dir,
            ws_mounts: StdMutex::default(),
            failed_pulls: StdMutex::default(),
            db,
            docker,
            health,
            default_image: std::sync::RwLock::new(config.workspace_image.clone()),
            config,
            locks: StdMutex::default(),
            activity: ActivityMap::default(),
        })
    }

    /// Start the runner of a workspace if needed, wait until it is healthy and return
    /// its endpoint. Call it when a workspace is created and before each runner request.
    /// It is safe to call at the same time from many tasks.
    pub async fn ensure_running(&self, id: &str) -> Result<RunnerEndpoint, RuntimeError> {
        let _guard = self.lock(id).await;
        let ws = self.load(id).await?;
        if ws.archived_at.is_some() {
            return Err(RuntimeError::Archived);
        }
        self.start_locked(&ws).await
    }

    /// Start the container again when it is dead while the database says that it should run
    /// (state `starting`, `running` or `error`, the same rule as `reconcile`). Returns `false`
    /// when nothing was needed: an admin stop, an idle stop, an archived workspace, a removal
    /// or a recreate in progress (the lock and the state show them), or a container that runs.
    pub async fn recover(&self, id: &str) -> Result<bool, RuntimeError> {
        let _guard = self.lock(id).await;
        let Some(ws) = self.db.get_workspace(id).await? else {
            return Ok(false);
        };
        let state = RunnerState::parse(&ws.runner_state).unwrap_or(RunnerState::Error);
        let should_run = ws.archived_at.is_none()
            && matches!(
                state,
                RunnerState::Starting | RunnerState::Running | RunnerState::Error
            );
        if !should_run {
            return Ok(false);
        }
        if let Some(c) = self.docker.inspect_container(&container_name(id)).await?
            && c.running
        {
            return Ok(false);
        }
        self.start_locked(&ws).await?;
        Ok(true)
    }

    /// Stop the workspace container and keep its volumes. A missing or stopped container is fine.
    pub async fn stop(&self, id: &str) -> Result<(), RuntimeError> {
        let _guard = self.lock(id).await;
        let ws = self.load(id).await?;
        self.stop_locked(&ws).await
    }

    /// Remove the container and the two volumes, and delete the runner token.
    /// The workspace row stays. The caller deletes or archives it. The call also
    /// works after the row is deleted. It is safe to call again after a failure.
    pub async fn remove(&self, id: &str) -> Result<(), RuntimeError> {
        let _guard = self.lock(id).await;
        self.remove_locked(id).await
    }

    /// Replace the workspace container with a new one from the current image. The two volumes and
    /// the runner token stay. A running runner is stopped first (this ends its sessions) and
    /// started again. A stopped runner stays stopped: its container is removed, and the next
    /// start creates the new one. Returns the endpoint if the runner runs afterwards.
    ///
    /// The new image must be on the host (or be pulled) before the old container is stopped.
    /// If it cannot be had, the call fails and changes nothing: the old container and the state
    /// stay (WI-169).
    ///
    /// A workspace without a container whose state says that it should run (`starting`,
    /// `running` or `error`) is started. A success clears the state `error`. In the other
    /// states the call does nothing, and the next start creates the container.
    ///
    /// If the start fails after the removal, the state is `error`. The data is safe in the
    /// volumes, and the next start or the reconcile at the server start tries again.
    pub async fn recreate(&self, id: &str) -> Result<Option<RunnerEndpoint>, RuntimeError> {
        let _guard = self.lock(id).await;
        let ws = self.load(id).await?;
        if ws.archived_at.is_some() {
            return Err(RuntimeError::Archived);
        }
        let state = RunnerState::parse(&ws.runner_state).unwrap_or(RunnerState::Error);
        if state == RunnerState::Removing {
            return Err(RuntimeError::Conflict(
                "the removal of the workspace did not finish".to_owned(),
            ));
        }
        let should_run = matches!(
            state,
            RunnerState::Starting | RunnerState::Running | RunnerState::Error
        );
        let existing = self.docker.inspect_container(&container_name(id)).await?;
        if let Some(c) = &existing {
            self.check_owner(&c.labels, id)?;
        }
        if existing.is_none() && !should_run {
            // A stopped workspace stays stopped. A start creates the container.
            return Ok(None);
        }
        // Get the new image first. Without it, the old container must stay.
        self.ensure_image(&self.image_of(&ws)).await?;
        let Some(c) = existing else {
            return self.start_locked(&ws).await.map(Some);
        };
        // A dead container of a workspace that should run is started again after the change.
        // A running container is started again, unless the state says that a stop was asked
        // for (for example a stop that did not finish).
        let stop_asked = matches!(state, RunnerState::Stopping | RunnerState::Stopped);
        let start_after = should_run || (c.running && !stop_asked);
        if c.running {
            self.set_state(id, RunnerState::Stopping, None).await?;
            // A failure here must not leave the intent `stopping`: reconcile would not start
            // the runner again after a server restart. The state `error` means "should run".
            let stopped = ignore_not_found(
                self.docker
                    .stop_container(&c.id, self.config.stop_timeout_secs)
                    .await,
            );
            if let Err(e) = stopped {
                // A stop that was asked for keeps the state `stopping`.
                if start_after {
                    self.mark_error(id).await;
                }
                return Err(e);
            }
        }
        if let Err(e) = ignore_not_found(self.docker.remove_container(&c.id).await) {
            if start_after {
                self.mark_error(id).await;
            }
            return Err(e);
        }
        if start_after {
            self.start_locked(&ws).await.map(Some)
        } else {
            self.set_stopped(&ws, None).await?;
            Ok(None)
        }
    }

    async fn remove_locked(&self, id: &str) -> Result<(), RuntimeError> {
        let ws = self.db.get_workspace(id).await?;
        if ws.is_some() {
            self.set_state(id, RunnerState::Removing, None).await?;
        }
        let name = container_name(id);
        if let Some(c) = self.docker.inspect_container(&name).await? {
            self.check_owner(&c.labels, id)?;
            if c.running {
                ignore_not_found(
                    self.docker
                        .stop_container(&c.id, self.config.stop_timeout_secs)
                        .await,
                )?;
            }
            ignore_not_found(self.docker.remove_container(&c.id).await)?;
        }
        // Check the owner of each volume first. Never delete a volume of another application.
        let volumes = [data_volume_name(id), docker_volume_name(id)];
        for v in &volumes {
            if let Some(info) = self.docker.inspect_volume(v).await? {
                self.check_volume_owner(&info, id)?;
            }
        }
        for v in &volumes {
            ignore_not_found(self.docker.remove_volume(v).await)?;
        }
        if let Some(dir) = &self.data_dir {
            // A removal never deletes a folder of the host. An admin does that.
            tracing::info!(workspace = %id, folder = %format!("{dir}/{id}"),
                "the data folder of the removed workspace stays; delete it by hand");
        }
        self.ws_mounts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(id);
        if ws.is_some() {
            ignore_db_not_found(
                self.db
                    .delete_secret(SecretScope::Workspace, Some(id), RUNNER_TOKEN_SECRET)
                    .await,
            )?;
            self.set_state(id, RunnerState::None, Some(None)).await?;
        }
        self.activity
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(id);
        Ok(())
    }

    /// The URL and token of a runner. It does not start the runner and it does not
    /// check that the runner works. Call [`WorkspaceRuntime::ensure_running`] first.
    pub async fn runner_endpoint(&self, id: &str) -> Result<RunnerEndpoint, RuntimeError> {
        self.load(id).await?;
        let token = self
            .read_token(id)
            .await?
            .ok_or(RuntimeError::TokenMissing)?;
        Ok(self.endpoint(id, token))
    }

    /// Bring Docker and the database in step after a server start.
    ///
    /// - A workspace in state `starting`, `running` or `error` that is not archived is started.
    /// - A workspace in state `removing` gets its removal finished.
    /// - A workspace in any other state, and each archived workspace, is stopped if its
    ///   container runs.
    /// - Labeled containers and volumes without a workspace row are only reported.
    ///
    /// One failing workspace does not stop the others. When Docker is not reachable the
    /// call returns the error and changes no state.
    pub async fn reconcile(&self) -> Result<ReconcileReport, RuntimeError> {
        self.docker.ensure_network(&self.config.network).await?;
        let workspaces = self
            .db
            .list_workspaces(WorkspaceFilter {
                member_user_id: None,
                include_archived: true,
            })
            .await?;
        let managed = managed_labels();
        let containers = self.docker.list_containers(&managed).await?;
        let volumes = self.docker.list_volumes(&managed).await?;

        let mut report = ReconcileReport::default();
        for ws in &workspaces {
            let _guard = self.lock(&ws.id).await;
            // Read the row again: it can change while we wait for the lock.
            let Some(ws) = self.db.get_workspace(&ws.id).await? else {
                continue;
            };
            let state = RunnerState::parse(&ws.runner_state).unwrap_or(RunnerState::Error);
            let should_run = ws.archived_at.is_none()
                && matches!(
                    state,
                    RunnerState::Starting | RunnerState::Running | RunnerState::Error
                );
            let result = if state == RunnerState::Removing {
                // A removal did not finish. Finish it.
                match self.remove_locked(&ws.id).await {
                    Ok(()) => {
                        report.removed.push(ws.id.clone());
                        continue;
                    }
                    Err(e) => Err(e),
                }
            } else if should_run {
                self.start_locked(&ws).await.map(|_| true)
            } else if state == RunnerState::None && ws.archived_at.is_none() {
                continue;
            } else {
                self.stop_if_running(&ws).await.map(|_| false)
            };
            match result {
                Ok(true) => report.running.push(ws.id.clone()),
                Ok(false) => report.stopped.push(ws.id.clone()),
                Err(e) => {
                    tracing::warn!(workspace = %ws.id, error = %e, "reconcile failed");
                    report.failed.push((ws.id.clone(), e.to_string()));
                }
            }
        }

        let known: std::collections::HashSet<&str> =
            workspaces.iter().map(|w| w.id.as_str()).collect();
        for c in containers {
            if !is_known(&c.labels, &known) {
                report.orphan_containers.push(c.name);
            }
        }
        for v in volumes {
            if !is_known(&v.labels, &known) {
                report.orphan_volumes.push(v.name);
            }
        }
        for orphan in report
            .orphan_containers
            .iter()
            .chain(&report.orphan_volumes)
        {
            tracing::warn!(resource = %orphan, "orphan perry resource, not removed");
        }
        Ok(report)
    }

    /// How often the idle loop checks, when `idle_timeout_secs` is set: one tenth of the
    /// timeout, at least every second and at most every minute.
    pub fn idle_check_interval(&self) -> Option<Duration> {
        self.config
            .idle_timeout_secs
            .map(|secs| Duration::from_secs((secs / 10).clamp(1, 60)))
    }

    /// Do the work of a server start: reconcile, and start the idle loop when
    /// `idle_timeout_secs` is set. Call it once after the runtime is created. The idle
    /// loop checks at one tenth of the timeout, at least every second and at most every minute.
    pub async fn startup(
        self: &Arc<Self>,
    ) -> Result<(ReconcileReport, Option<tokio::task::JoinHandle<()>>), RuntimeError> {
        // Pull a missing workspace image now, so the first workspace starts fast. A failure only
        // gets logged (it is logged in `ensure_image`). A later start tries again.
        let _ = self.ensure_image(&self.default_image()).await;
        self.check_data_dir().await;
        let report = self.reconcile().await?;
        let handle = self
            .idle_check_interval()
            .map(|every| self.spawn_idle_loop(every));
        Ok((report, handle))
    }

    /// The IDs of the workspaces whose container runs now. A Docker error gives an empty list.
    pub async fn running_workspaces(&self) -> Vec<String> {
        match self.docker.list_containers(&managed_labels()).await {
            Ok(list) => list
                .into_iter()
                .filter(|c| c.running)
                .filter_map(|c| c.labels.get(LABEL_WORKSPACE).cloned())
                .collect(),
            Err(e) => {
                tracing::warn!(error = %e, "cannot list the workspace containers");
                Vec::new()
            }
        }
    }

    /// Mark a workspace as active now. This resets its idle timer.
    pub fn record_activity(&self, id: &str) {
        let mut map = self.activity.lock().unwrap_or_else(|e| e.into_inner());
        map.entry(id.to_owned()).or_default().last = Some(Instant::now());
    }

    /// Hold the workspace active until the guard is dropped.
    ///
    /// Call [`WorkspaceRuntime::ensure_running`] before you take a guard. If the idle timer
    /// stops the runner at the same moment, `ensure_running` waits for the stop and then
    /// starts the runner again, so a new client never keeps a stopped runner.
    pub fn activity_guard(&self, id: &str) -> ActivityGuard {
        let mut map = self.activity.lock().unwrap_or_else(|e| e.into_inner());
        let a = map.entry(id.to_owned()).or_default();
        a.active += 1;
        a.last = Some(Instant::now());
        ActivityGuard {
            map: Arc::clone(&self.activity),
            id: id.to_owned(),
        }
    }

    /// Stop each running workspace that has no activity for `idle_timeout_secs`.
    /// Returns the stopped IDs. It does nothing when the timeout is off. A workspace
    /// with no recorded activity (for example after a server start) starts its idle
    /// time at the first call.
    pub async fn stop_idle(&self) -> Result<Vec<String>, RuntimeError> {
        match self.config.idle_timeout_secs {
            Some(secs) => self.stop_idle_after(Duration::from_secs(secs)).await,
            None => Ok(Vec::new()),
        }
    }

    /// Like [`WorkspaceRuntime::stop_idle`] with an explicit limit.
    pub async fn stop_idle_after(&self, limit: Duration) -> Result<Vec<String>, RuntimeError> {
        let workspaces = self.db.list_workspaces(WorkspaceFilter::default()).await?;
        let mut stopped = Vec::new();
        for ws in workspaces {
            if ws.runner_state != RunnerState::Running.as_str() || !self.is_idle(&ws.id, limit) {
                continue;
            }
            let _guard = self.lock(&ws.id).await;
            // Check again under the lock: a start or a new activity can have happened.
            let Some(ws) = self.db.get_workspace(&ws.id).await? else {
                continue;
            };
            if ws.runner_state != RunnerState::Running.as_str() || !self.is_idle(&ws.id, limit) {
                continue;
            }
            match self.stop_locked(&ws).await {
                Ok(()) => stopped.push(ws.id),
                Err(e) => tracing::warn!(workspace = %ws.id, error = %e, "idle stop failed"),
            }
        }
        Ok(stopped)
    }

    /// Run [`WorkspaceRuntime::stop_idle`] every `interval` in a background task.
    pub fn spawn_idle_loop(self: &Arc<Self>, interval: Duration) -> tokio::task::JoinHandle<()> {
        let this = Arc::clone(self);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(interval).await;
                if let Err(e) = this.stop_idle().await {
                    tracing::warn!(error = %e, "idle check failed");
                }
            }
        })
    }

    // ---- internals ----

    /// True if the workspace has no guard and its last activity is older than `limit`.
    /// A workspace with no record gets one now and is not idle yet.
    fn is_idle(&self, id: &str, limit: Duration) -> bool {
        let mut map = self.activity.lock().unwrap_or_else(|e| e.into_inner());
        let a = map.entry(id.to_owned()).or_default();
        match a.last {
            None => {
                a.last = Some(Instant::now());
                false
            }
            Some(last) => a.active == 0 && last.elapsed() >= limit,
        }
    }

    async fn lock(&self, id: &str) -> OwnedMutexGuard<()> {
        let lock = {
            let mut locks = self.locks.lock().unwrap_or_else(|e| e.into_inner());
            Arc::clone(locks.entry(id.to_owned()).or_default())
        };
        lock.lock_owned().await
    }

    async fn load(&self, id: &str) -> Result<Workspace, RuntimeError> {
        self.db
            .get_workspace(id)
            .await?
            .ok_or(RuntimeError::WorkspaceNotFound)
    }

    fn endpoint(&self, id: &str, token: String) -> RunnerEndpoint {
        RunnerEndpoint {
            url: format!("ws://{}:{}", container_name(id), self.config.runner_port),
            token,
        }
    }

    async fn read_token(&self, id: &str) -> Result<Option<String>, RuntimeError> {
        let value = self
            .db
            .get_secret_value(SecretScope::Workspace, Some(id), RUNNER_TOKEN_SECRET)
            .await?;
        Ok(value.map(|v| String::from_utf8_lossy(&v).into_owned()))
    }

    async fn set_state(
        &self,
        id: &str,
        state: RunnerState,
        container_id: Option<Option<String>>,
    ) -> Result<(), RuntimeError> {
        self.db
            .update_workspace(
                id,
                UpdateWorkspace {
                    runner_state: Some(state.as_str().to_owned()),
                    runner_container_id: container_id,
                    ..Default::default()
                },
            )
            .await?;
        Ok(())
    }

    /// Set state `error` after a failure. A failure of this write only gets logged.
    async fn mark_error(&self, id: &str) {
        if let Err(e) = self.set_state(id, RunnerState::Error, None).await {
            tracing::warn!(workspace = %id, error = %e, "could not record the error state");
        }
    }

    fn check_owner(&self, labels: &Labels, id: &str) -> Result<(), RuntimeError> {
        let ok = labels.get(LABEL_MANAGED).map(String::as_str) == Some("true")
            && labels.get(LABEL_WORKSPACE).map(String::as_str) == Some(id);
        if ok {
            Ok(())
        } else {
            Err(RuntimeError::Conflict(format!(
                "container {} exists and is not a Perry container of this workspace",
                container_name(id)
            )))
        }
    }

    fn check_volume_owner(&self, v: &VolumeInfo, id: &str) -> Result<(), RuntimeError> {
        let ok = v.labels.get(LABEL_MANAGED).map(String::as_str) == Some("true")
            && v.labels.get(LABEL_WORKSPACE).map(String::as_str) == Some(id);
        if ok {
            Ok(())
        } else {
            Err(RuntimeError::Conflict(format!(
                "volume {} exists and is not a Perry volume of this workspace",
                v.name
            )))
        }
    }

    async fn start_locked(&self, ws: &Workspace) -> Result<RunnerEndpoint, RuntimeError> {
        match self.try_start(ws).await {
            Ok(endpoint) => Ok(endpoint),
            Err(e) => {
                self.mark_error(&ws.id).await;
                Err(e)
            }
        }
    }

    async fn try_start(&self, ws: &Workspace) -> Result<RunnerEndpoint, RuntimeError> {
        let id = ws.id.as_str();
        let name = container_name(id);
        let mut existing = self.docker.inspect_container(&name).await?;
        if let Some(c) = &existing {
            self.check_owner(&c.labels, id)?;
        }
        // Save the token before the container exists. A crash then cannot lose it.
        let token = match (self.read_token(id).await?, &existing) {
            (Some(token), _) => token,
            (None, None) => {
                let token = new_token();
                self.db
                    .put_secret(
                        SecretScope::Workspace,
                        Some(id),
                        RUNNER_TOKEN_SECRET,
                        token.as_bytes(),
                    )
                    .await?;
                token
            }
            (None, Some(_)) => return Err(RuntimeError::TokenMissing),
        };
        if let Some(c) = &existing {
            let want = format!("PERRY_RUNNER_TOKEN={token}");
            if !c.env.contains(&want) {
                return Err(RuntimeError::TokenMismatch);
            }
        }
        // A stopped container with an old image is replaced. The volumes and the token stay.
        // A running container is never replaced here: the replacement would end its sessions.
        // Use `recreate` for that.
        let workspace = self
            .db
            .get_workspace(id)
            .await?
            .ok_or(RuntimeError::WorkspaceNotFound)?;
        let image = self.image_of(&workspace);
        // A workspace image that is not local must be pulled before the comparison, or the
        // old container would start. A failed pull is an error for an override.
        if workspace.image_override.is_some() {
            self.ensure_image(&image).await?;
        }
        if let Some(c) = &existing
            && !c.running
            && self.image_changed(c, &image).await == Some(true)
        {
            tracing::info!(workspace = %id, image = %image,
                "the workspace image changed; the container is created again");
            ignore_not_found(self.docker.remove_container(&c.id).await)?;
            existing = None;
        }

        self.set_state(id, RunnerState::Starting, None).await?;
        let container_id = match existing {
            Some(c) => c,
            None => self.create(id, &token, &image).await?,
        };
        self.set_state(
            id,
            RunnerState::Starting,
            Some(Some(container_id.id.clone())),
        )
        .await?;
        if let Some(m) = &container_id.ws_mount {
            self.ws_mounts
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(id.to_owned(), m.clone());
        }
        if !container_id.running {
            self.docker.start_container(&container_id.id).await?;
        }
        self.wait_healthy(&name).await?;
        self.set_state(id, RunnerState::Running, None).await?;
        self.record_activity(id);
        Ok(self.endpoint(id, token))
    }

    /// The instance default workspace image.
    pub fn default_image(&self) -> String {
        self.default_image
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Change the instance default workspace image. A workspace without its own image uses it
    /// when its container is created again. An update does this (WI-114).
    pub fn set_default_image(&self, image: &str) {
        *self
            .default_image
            .write()
            .unwrap_or_else(|e| e.into_inner()) = image.to_owned();
    }

    /// The image of a workspace: its own image, or the instance default image.
    fn image_of(&self, w: &crate::db::Workspace) -> String {
        w.image_override
            .clone()
            .unwrap_or_else(|| self.default_image())
    }

    /// True if the image of the container is not the local image of `image`.
    /// The container keeps the ID of the image from its creation. A tag that points to a new
    /// build gets a new ID. `None` if this cannot be checked (the image is not present, the
    /// container has no image ID, or Docker failed). Then the container stays as it is.
    async fn image_changed(&self, c: &ContainerInfo, image: &str) -> Option<bool> {
        let want = match self.docker.inspect_image(image).await {
            Ok(Some(id)) => id,
            Ok(None) => {
                tracing::warn!(image = %image,
                    "the workspace image is not present; the runner keeps its container");
                return None;
            }
            Err(e) => {
                tracing::warn!(error = %e, "cannot read the workspace image");
                return None;
            }
        };
        if c.image_id.is_empty() {
            return None;
        }
        Some(c.image_id != want)
    }

    /// True if the container of the workspace uses another image than the local image of
    /// `docker.workspace_image`. `None` if this cannot be checked (no container, no image,
    /// Docker failed). `None` never means "current".
    pub async fn runner_image_outdated(&self, id: &str) -> Option<bool> {
        let c = match self.docker.inspect_container(&container_name(id)).await {
            Ok(Some(c)) => c,
            Ok(None) => return None,
            Err(e) => {
                tracing::warn!(workspace = %id, error = %e, "cannot inspect the workspace container");
                return None;
            }
        };
        if self.check_owner(&c.labels, id).is_err() {
            return None;
        }
        let workspace = self.db.get_workspace(id).await.ok().flatten()?;
        self.image_changed(&c, &self.image_of(&workspace)).await
    }

    /// Make sure that a workspace image is on the host, before a workspace uses it (WI-169).
    /// With `pull`, a missing image is pulled. Without it, a missing image is an error.
    pub async fn check_image(&self, image: &str, pull: bool) -> Result<(), RuntimeError> {
        if pull {
            return self.ensure_image(image).await;
        }
        match self.docker.inspect_image(image).await? {
            Some(_) => Ok(()),
            None => Err(RuntimeError::ImagePull {
                image: image.to_owned(),
                reason: "the image is not on the host".to_owned(),
            }),
        }
    }

    /// Pull `docker.workspace_image` when it is not present locally. A present image is never
    /// pulled again here, so a local `perry-workspace:dev` build stays in use.
    ///
    /// A failed pull is logged at the level `error` one time for each image. The next failures
    /// of the same image (for example from the periodic image check) are logged at the level
    /// `debug`, until a pull of the image works.
    async fn ensure_image(&self, image: &str) -> Result<(), RuntimeError> {
        let present = match self.docker.inspect_image(image).await {
            Ok(found) => found.is_some(),
            Err(e) => return Err(e.into()),
        };
        if present {
            return Ok(());
        }
        tracing::info!(image = %image, "the workspace image is not present; pull it");
        match self.docker.pull_image(image).await {
            Ok(()) => {
                tracing::info!(image = %image, "pulled the workspace image");
                self.failed_pulls
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(image);
                Ok(())
            }
            Err(e) => {
                let reason = e.to_string();
                let first = self
                    .failed_pulls
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(image.to_owned());
                if first {
                    tracing::error!(image = %image, error = %reason,
                        "cannot pull the workspace image; use an image that exists");
                } else {
                    tracing::debug!(image = %image, error = %reason,
                        "cannot pull the workspace image (again)");
                }
                Err(RuntimeError::ImagePull {
                    image: image.to_owned(),
                    reason,
                })
            }
        }
    }

    /// Create the network, the volumes and the container.
    async fn create(
        &self,
        id: &str,
        token: &str,
        image: &str,
    ) -> Result<ContainerInfo, RuntimeError> {
        self.ensure_image(image).await?;
        let workspace = self
            .db
            .get_workspace(id)
            .await?
            .ok_or(RuntimeError::WorkspaceNotFound)?;
        let limits = super::limits::resolve(
            self.config.cpus,
            self.config.memory.as_deref(),
            workspace.cpus_override,
            workspace.memory_override.as_deref(),
        )
        .map_err(|e| RuntimeError::InvalidConfig(e.to_string()))?;
        self.docker.ensure_network(&self.config.network).await?;
        let docker_vol = docker_volume_name(id);
        self.ensure_volume(id, &docker_vol, "docker").await?;
        let ws_mount = self.prepare_data(id, image).await?;
        let data_bind = match &ws_mount {
            WsMount::Volume(name) => format!("{name}:/ws"),
            WsMount::Folder(path) => format!("{path}:/ws"),
        };
        let mut env = vec![
            format!("PERRY_RUNNER_TOKEN={token}"),
            format!("PERRY_RUNNER_LISTEN=0.0.0.0:{}", self.config.runner_port),
            format!("PERRY_WORKSPACE_ID={id}"),
        ];
        // The dev registry (WI-113). `entrypoint.sh` trusts it as an insecure registry. The
        // container joins the stack network, where the name `perry-registry` resolves.
        if let Some(registry) = self
            .config
            .dev_registry
            .as_deref()
            .filter(|r| !r.is_empty())
        {
            env.push(format!("{}={registry}", super::DEV_REGISTRY_ENV));
        }
        let spec = ContainerSpec {
            name: container_name(id),
            image: image.to_owned(),
            env,
            labels: labels(id, "runner"),
            network: self.config.network.clone(),
            network_alias: container_name(id),
            binds: vec![data_bind, format!("{docker_vol}:/var/lib/docker")],
            privileged: true,
            stop_timeout_secs: self.config.stop_timeout_secs,
            // The runner comes back after a crash or a restart of the host. The reconcile
            // and the continue of the sessions find it ready.
            restart_unless_stopped: true,
            command: Vec::new(),
            auto_remove: false,
            limits,
        };
        let container_id = self.docker.create_container(&spec).await?;
        let image_id = self
            .docker
            .inspect_image(&spec.image)
            .await
            .ok()
            .flatten()
            .unwrap_or_default();
        self.db
            .update_workspace(
                id,
                UpdateWorkspace {
                    runner_image: Some(Some(spec.image.clone())),
                    ..Default::default()
                },
            )
            .await?;
        Ok(ContainerInfo {
            id: container_id,
            name: spec.name,
            image: spec.image,
            image_id,
            labels: spec.labels,
            env: spec.env,
            running: false,
            ws_mount: Some(ws_mount),
        })
    }

    /// Create a volume of the workspace if it does not exist. A foreign volume is an error.
    async fn ensure_volume(&self, id: &str, name: &str, kind: &str) -> Result<(), RuntimeError> {
        // `create_volume` returns an existing volume. Do not use a foreign one.
        if let Some(info) = self.docker.inspect_volume(name).await? {
            return self.check_volume_owner(&info, id);
        }
        self.docker
            .create_volume(&VolumeSpec {
                name: name.to_owned(),
                labels: labels(id, kind),
            })
            .await?;
        Ok(())
    }

    /// The place of `/ws` for a new container. The old container is gone, so nobody writes to the
    /// old volume.
    ///
    /// - Setting off, no old data volume: a new volume.
    /// - Setting off, an old volume: the volume, unless it says that the data moved to a folder.
    ///   Then the call fails, because the volume is old.
    /// - Setting on: the helper makes the folder, and copies the old volume into it when there is
    ///   one (copy, check, switch). A copy that fails keeps the volume as the place. The volume
    ///   stays after a move.
    async fn prepare_data(&self, id: &str, image: &str) -> Result<WsMount, RuntimeError> {
        let volume_name = data_volume_name(id);
        let volume = self.docker.inspect_volume(&volume_name).await?;
        if let Some(info) = &volume {
            self.check_volume_owner(info, id)?;
        }
        let Some(dir) = &self.data_dir else {
            if volume.is_some() {
                let r = self
                    .run_helper(
                        id,
                        image,
                        CHECK_MOVED_SCRIPT,
                        vec![],
                        vec![format!("{volume_name}:/src:ro")],
                    )
                    .await;
                match r {
                    // The old path must not break by a helper that cannot run (for example an
                    // image with no shell). Log it and use the volume as before.
                    Err(e) => {
                        tracing::warn!(workspace = %id, error = %e,
                            "cannot check the old data volume for a move marker");
                    }
                    Ok(r) if r.exit_code == 0 => {}
                    Ok(r) if r.exit_code == EXIT_MOVED_ELSEWHERE => {
                        return Err(RuntimeError::DataFolder(format!(
                            "{}. Set [docker] workspace_data_dir to that folder again",
                            r.output.trim()
                        )));
                    }
                    Ok(r) => {
                        tracing::warn!(workspace = %id, code = r.exit_code, output = %r.output.trim(),
                            "the check of the old data volume failed; the volume is used");
                    }
                }
            } else {
                self.ensure_volume(id, &volume_name, "data").await?;
            }
            return Ok(WsMount::Volume(volume_name));
        };
        if !valid_workspace_id(id) {
            return Err(RuntimeError::DataFolder(
                "the workspace ID is not valid in a path".to_owned(),
            ));
        }
        let mut binds = vec![format!("{dir}:/base")];
        if volume.is_some() {
            binds.push(format!("{volume_name}:/src"));
        }
        let env = vec![
            format!("PERRY_WS_ID={id}"),
            format!("PERRY_HAS_SRC={}", u8::from(volume.is_some())),
        ];
        let r = self
            .run_helper(id, image, PREPARE_SCRIPT, env, binds)
            .await?;
        match r.exit_code {
            0 => Ok(WsMount::Folder(format!("{dir}/{id}"))),
            EXIT_COPY_FAILED if volume.is_some() => {
                // Nothing is committed. The volume still has the data.
                tracing::error!(workspace = %id, output = %r.output.trim(),
                    "cannot move the workspace data to the folder; the workspace keeps its volume");
                Ok(WsMount::Volume(volume_name))
            }
            code => Err(RuntimeError::DataFolder(format!(
                "the helper ended with {code}: {}",
                r.output.trim()
            ))),
        }
    }

    async fn run_helper(
        &self,
        id: &str,
        image: &str,
        script: &str,
        mut env: Vec<String>,
        binds: Vec<String>,
    ) -> Result<super::HelperResult, RuntimeError> {
        env.push("LC_ALL=C".to_owned());
        let spec = HelperSpec {
            // One name for each workspace: Docker refuses a second helper of the same workspace,
            // also after a server crash that left a helper running.
            name: format!("perry-helper-{id}"),
            image: image.to_owned(),
            command: vec!["/bin/sh".to_owned(), "-c".to_owned(), script.to_owned()],
            env,
            binds,
        };
        if let Some(old) = self.docker.inspect_container(&spec.name).await? {
            if old.running {
                return Err(RuntimeError::DataFolder(format!(
                    "the helper {} still runs; try again when it ends",
                    spec.name
                )));
            }
            ignore_not_found(self.docker.remove_container(&old.id).await)?;
        }
        Ok(self.docker.run_helper(&spec).await?)
    }

    /// The check of the data folder at server start: make a folder, set the mode and the owner,
    /// read them back. A failure is only logged.
    async fn check_data_dir(&self) {
        let Some(dir) = &self.data_dir else { return };
        let image = self.default_image();
        let result = self
            .run_helper(
                "probe",
                &image,
                PROBE_SCRIPT,
                vec![],
                vec![format!("{dir}:/base")],
            )
            .await;
        match result {
            Ok(r) if r.exit_code == 0 => {
                tracing::info!(folder = %dir, "the workspace data folder works");
            }
            Ok(r) => tracing::error!(folder = %dir, output = %r.output.trim(),
                "the workspace data folder cannot keep folder modes and owners; use a file system that does"),
            Err(e) => tracing::error!(folder = %dir, error = %e,
                "cannot check the workspace data folder"),
        }
    }

    /// Where `/ws` of the container of a workspace comes from, as the runtime saw it at the last
    /// start. `None` when the runtime did not start a container since the server start.
    pub fn ws_mount(&self, id: &str) -> Option<WsMount> {
        self.ws_mounts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(id)
            .cloned()
    }

    async fn wait_healthy(&self, host: &str) -> Result<(), RuntimeError> {
        let deadline = Instant::now() + Duration::from_secs(self.config.health_timeout_secs);
        let interval = Duration::from_millis(self.config.health_interval_ms);
        loop {
            match self.health.check(host, self.config.runner_port).await {
                Ok(()) => return Ok(()),
                Err(e) if Instant::now() + interval >= deadline => {
                    return Err(RuntimeError::Unhealthy(e));
                }
                Err(_) => tokio::time::sleep(interval).await,
            }
        }
    }

    /// Stop and record `stopped`. On a failure the state stays `stopping`. It must not
    /// become `error`: reconcile starts workspaces in state `error`, and a stop was requested.
    async fn stop_locked(&self, ws: &Workspace) -> Result<(), RuntimeError> {
        if ws.runner_state != RunnerState::None.as_str() {
            self.set_state(&ws.id, RunnerState::Stopping, None).await?;
        }
        self.try_stop(ws).await
    }

    /// Stop only if the container runs. Used by reconcile.
    async fn stop_if_running(&self, ws: &Workspace) -> Result<(), RuntimeError> {
        let found = self
            .docker
            .inspect_container(&container_name(&ws.id))
            .await?;
        match found {
            Some(c) if c.running => self.stop_locked(ws).await,
            Some(c) => {
                self.check_owner(&c.labels, &ws.id)?;
                self.set_stopped(ws, Some(c.id)).await
            }
            None => self.set_stopped(ws, None).await,
        }
    }

    async fn set_stopped(
        &self,
        ws: &Workspace,
        container_id: Option<String>,
    ) -> Result<(), RuntimeError> {
        if ws.runner_state != RunnerState::None.as_str() || container_id.is_some() {
            self.set_state(&ws.id, RunnerState::Stopped, Some(container_id))
                .await?;
        }
        Ok(())
    }

    async fn try_stop(&self, ws: &Workspace) -> Result<(), RuntimeError> {
        let id = ws.id.as_str();
        let found = self.docker.inspect_container(&container_name(id)).await?;
        let Some(c) = found else {
            return self.set_stopped(ws, None).await;
        };
        self.check_owner(&c.labels, id)?;
        if c.running {
            ignore_not_found(
                self.docker
                    .stop_container(&c.id, self.config.stop_timeout_secs)
                    .await,
            )?;
        }
        self.set_stopped(ws, Some(c.id)).await
    }
}

pub(super) fn managed_labels() -> Labels {
    Labels::from([(LABEL_MANAGED.to_owned(), "true".to_owned())])
}

fn labels(workspace_id: &str, kind: &str) -> Labels {
    Labels::from([
        (LABEL_MANAGED.to_owned(), "true".to_owned()),
        (LABEL_WORKSPACE.to_owned(), workspace_id.to_owned()),
        (LABEL_KIND.to_owned(), kind.to_owned()),
    ])
}

fn is_known(labels: &Labels, known: &std::collections::HashSet<&str>) -> bool {
    labels
        .get(LABEL_WORKSPACE)
        .is_some_and(|id| known.contains(id.as_str()))
}

pub(super) fn ignore_not_found(r: Result<(), DockerError>) -> Result<(), RuntimeError> {
    match r {
        Ok(()) | Err(DockerError::NotFound) => Ok(()),
        Err(e) => Err(e.into()),
    }
}

fn ignore_db_not_found(r: Result<(), DbError>) -> Result<(), RuntimeError> {
    match r {
        Ok(()) | Err(DbError::NotFound) => Ok(()),
        Err(e) => Err(e.into()),
    }
}

/// A random 256-bit token as 64 hex characters.
fn new_token() -> String {
    let mut bytes = [0u8; 32];
    OsRng.fill_bytes(&mut bytes);
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
