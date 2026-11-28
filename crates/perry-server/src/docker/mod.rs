//! Workspace container lifecycle (WI-013).

use serde::Deserialize;

/// Docker and runner settings.
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct DockerConfig {
    /// The runner image.
    pub runner_image: String,
    /// The Docker network for the server and the runners.
    pub network: String,
    /// The stop timeout for runner containers, in seconds.
    pub stop_timeout_secs: u64,
}

impl Default for DockerConfig {
    fn default() -> Self {
        Self {
            runner_image: "perry-runner:dev".to_owned(),
            network: "perry-net".to_owned(),
            stop_timeout_secs: 45,
        }
    }
}
