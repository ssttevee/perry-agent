//! Workspace container lifecycle (WI-013, design section 8.1).
//!
//! [`WorkspaceRuntime`] is the service for the rest of the server. It creates, starts,
//! stops and removes the runner container of a workspace, and it keeps
//! `workspaces.runner_state` in step with Docker.
//!
//! - [`DockerApi`] is the Docker boundary. [`BollardDocker`] is the real one.
//! - [`RunnerHealth`] checks that a runner is ready. [`TcpHealth`] is the first one.
//! - Names: container and network alias `perry-ws-<id>`, volumes `perry-ws-<id>-data`
//!   and `perry-ws-<id>-docker`.
//! - Labels on every container and volume: `perry.managed=true`,
//!   `perry.workspace=<id>`, `perry.kind=runner|data|docker`.

mod api;
mod bollard_api;
mod cleanup;
mod health;
#[cfg(test)]
mod live_tests;
mod runtime;
#[cfg(test)]
mod tests;

use serde::Deserialize;

pub use api::{
    ContainerInfo, ContainerSpec, DockerApi, DockerError, Labels, VolumeInfo, VolumeSpec,
};
pub use bollard_api::BollardDocker;
pub use cleanup::{CleanupItem, CleanupOutcome, CleanupReport, ResourceKind, cleanup_orphans};
pub use health::{RunnerHealth, TcpHealth};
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
    /// The runner image.
    pub runner_image: String,
    /// The Docker network for the server and the runners.
    pub network: String,
    /// The stop timeout for runner containers, in seconds. At least 45.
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
}

/// The local runner image of a development build.
pub const DEV_RUNNER_IMAGE: &str = "perry-runner:dev";

/// The default runner image for a build.
///
/// A release build (no debug assertions, and a version without a `-` suffix) uses the
/// published image of its own version. A debug build, or a version such as `0.1.0-dev`, uses
/// the local image `perry-runner:dev`.
pub fn default_runner_image(version: &str, debug_build: bool) -> String {
    if debug_build || version.contains('-') {
        DEV_RUNNER_IMAGE.to_owned()
    } else {
        format!("ghcr.io/ssttevee/perry-runner:{version}")
    }
}

impl Default for DockerConfig {
    fn default() -> Self {
        Self {
            runner_image: default_runner_image(env!("CARGO_PKG_VERSION"), cfg!(debug_assertions)),
            network: "perry-net".to_owned(),
            stop_timeout_secs: MIN_STOP_TIMEOUT_SECS,
            runner_port: 7070,
            health_timeout_secs: 120,
            health_interval_ms: 500,
            idle_timeout_secs: None,
            session_guard_max_quiet_secs: DEFAULT_SESSION_GUARD_MAX_QUIET_SECS,
            image_check_interval_secs: 300,
        }
    }
}
