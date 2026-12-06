//! Workspace container lifecycle (WI-013, design section 8.1).
//!
//! [`WorkspaceRuntime`] is the service for the rest of the server. It creates, starts,
//! stops and removes the workspace container of a workspace, and it keeps
//! `workspaces.runner_state` in step with Docker.
//!
//! - [`DockerApi`] is the Docker boundary. [`BollardDocker`] is the real one.
//! - [`RunnerHealth`] checks that a runner is ready. [`TcpHealth`] is the first one.
//! - Names: container and network alias `perry-ws-<id>`, volumes `perry-ws-<id>-data`
//!   and `perry-ws-<id>-docker`.
//! - With `workspace_data_dir`, `/ws` is the host folder `<dir>/<id>` (see `data_dir.rs`).
//! - Labels on every container and volume: `perry.managed=true`,
//!   `perry.workspace=<id>`, `perry.kind=runner|data|docker`.

mod api;
mod bollard_api;
mod cleanup;
mod data_dir;
mod health;
mod limits;
#[cfg(test)]
mod live_tests;
mod load_images;
pub mod own_container;
mod runtime;
pub mod spec_copy;
#[cfg(test)]
mod tests;

use serde::Deserialize;

pub use api::{
    ByteStream, ContainerInfo, ContainerSpec, DockerApi, DockerError, EXEC_TEXT_LIMIT, ExecEnd,
    ExecOutput, ExecStream, HelperResult, HelperSpec, Labels, VolumeInfo, VolumeSpec, WsMount,
};
pub use bollard_api::BollardDocker;
pub use cleanup::{CleanupItem, CleanupOutcome, CleanupReport, ResourceKind, cleanup_orphans};
pub use data_dir::{WORKSPACE_DATA_DIR_ENV, normalize_data_dir};
pub use health::{RunnerHealth, TcpHealth};
pub use limits::{LimitError, ResourceLimits, parse_cpus, parse_memory};
pub use load_images::{LoadError, LoadedImage, load_images, parse_names};
pub use runtime::{
    ActivityGuard, ReconcileReport, RunnerEndpoint, RunnerState, RuntimeError, WorkspaceRuntime,
    container_name, data_volume_name, docker_volume_name,
};

/// The minimum stop timeout. The runner entrypoint needs up to 40 s to stop cleanly.
pub const MIN_STOP_TIMEOUT_SECS: u64 = 45;

/// The default of `session_guard_max_quiet_secs`: six hours.
pub const DEFAULT_SESSION_GUARD_MAX_QUIET_SECS: u64 = 6 * 3600;

/// Docker and runner settings.
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct DockerConfig {
    /// The workspace container image. The old key `runner_image` is an alias; the server
    /// logs a warning when it reads that key. Both keys in one file is an error.
    #[serde(alias = "runner_image")]
    pub workspace_image: String,
    /// The Docker network for the server and the runners.
    pub network: String,
    /// The stop timeout for workspace containers, in seconds. At least 45.
    pub stop_timeout_secs: u64,
    /// The port of the runner WebSocket inside the container.
    pub runner_port: u16,
    /// How long `ensure_running` waits for the runner to become healthy, in seconds.
    pub health_timeout_secs: u64,
    /// The time between two health checks, in milliseconds.
    pub health_interval_ms: u64,
    /// Stop a runner after this many idle seconds. `None` (the default) turns it off.
    pub idle_timeout_secs: Option<u64>,
    /// A running session or a watched terminal holds its runner against the idle stop. The
    /// hold ends after this many seconds without an event. At least 1. Default: six hours.
    pub session_guard_max_quiet_secs: u64,
    /// How often the server checks whether a runner uses an old image, in seconds. An idle
    /// runner with an old image is created again. `0` turns the check off. Default: 300.
    pub image_check_interval_secs: u64,
    /// The CPU limit of a workspace container, for example `3.5`. `None` (the default) is
    /// no limit. A workspace can have its own value. A change takes effect when the
    /// container is created again.
    pub cpus: Option<f64>,
    /// The memory limit of a workspace container, for example `"12g"` (binary units).
    /// `None` (the default) is no limit. A workspace can have its own value.
    pub memory: Option<String>,
    /// The `host:port` of the local dev registry (WI-113), for example `perry-registry:5000`.
    /// The server gives it to the workspace containers as `PERRY_DEV_REGISTRY`. `None` (the
    /// default) is no registry. The environment variable `PERRY_DEV_REGISTRY` of the server
    /// sets it (see [`DockerConfig::apply_env_dev_registry`]).
    pub dev_registry: Option<String>,
    /// A folder of the Docker host that holds `/ws` of each workspace, as `<dir>/<workspace id>`
    /// (WI-163). Empty (the default): Docker volumes. The file system must keep owners and
    /// modes. An existing workspace moves to the folder when its container is created again.
    /// The environment variable `PERRY_DOCKER_WORKSPACE_DATA_DIR` sets it.
    pub workspace_data_dir: String,
}

/// The name of the environment variable with the dev registry, for the server and for the
/// workspace containers.
pub const DEV_REGISTRY_ENV: &str = "PERRY_DEV_REGISTRY";

impl DockerConfig {
    /// A non-empty value of `PERRY_DEV_REGISTRY` replaces `dev_registry`. An empty value is
    /// ignored.
    pub fn apply_env_dev_registry(&mut self, value: Option<&str>) {
        if let Some(v) = value.map(str::trim).filter(|v| !v.is_empty()) {
            self.dev_registry = Some(v.to_owned());
        }
    }
}

/// The local workspace image of a development build.
pub const DEV_WORKSPACE_IMAGE: &str = "perry-workspace:dev";

/// The default workspace image for a build.
///
/// A release build (no debug assertions, and a version without a `-` suffix) uses the
/// published image of its own version. A debug build, or a version such as `0.1.0-dev`, uses
/// the local image `perry-workspace:dev`.
pub fn default_workspace_image(version: &str, debug_build: bool) -> String {
    if debug_build || version.contains('-') {
        DEV_WORKSPACE_IMAGE.to_owned()
    } else {
        format!("ghcr.io/ssttevee/perry-workspace:{version}")
    }
}

/// True if the config text sets the old key `[docker] runner_image`. The server logs a
/// warning for it.
pub fn uses_legacy_image_key(text: &str) -> bool {
    text.parse::<toml::Table>()
        .ok()
        .and_then(|t| t.get("docker").and_then(|d| d.as_table().cloned()))
        .is_some_and(|d| d.contains_key("runner_image"))
}

impl Default for DockerConfig {
    fn default() -> Self {
        Self {
            workspace_image: default_workspace_image(
                env!("CARGO_PKG_VERSION"),
                cfg!(debug_assertions),
            ),
            network: "perry-net".to_owned(),
            stop_timeout_secs: MIN_STOP_TIMEOUT_SECS,
            runner_port: 7070,
            health_timeout_secs: 120,
            health_interval_ms: 500,
            idle_timeout_secs: None,
            session_guard_max_quiet_secs: DEFAULT_SESSION_GUARD_MAX_QUIET_SECS,
            image_check_interval_secs: 300,
            cpus: None,
            memory: None,
            dev_registry: None,
            workspace_data_dir: String::new(),
        }
    }
}
