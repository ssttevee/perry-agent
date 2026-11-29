//! Server configuration (TOML). Each module owns its own section type.

use std::net::SocketAddr;
use std::path::PathBuf;

use serde::Deserialize;

/// The top-level server configuration.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServerConfig {
    /// The address for the HTTP listener.
    #[serde(default = "default_listen")]
    pub listen: SocketAddr,
    /// The public base URL, for example `https://perry.lab.example`.
    pub base_url: String,
    /// The directory for `perry.db` and other server files.
    pub data_dir: PathBuf,
    /// A file that holds the 32-byte secrets key (design section 5).
    pub secrets_key_file: PathBuf,
    /// API settings (WI-010).
    #[serde(default)]
    pub api: crate::api::ApiConfig,
    /// Auth settings (WI-011).
    #[serde(default)]
    pub auth: crate::auth::AuthConfig,
    /// Docker and runner settings (WI-013).
    #[serde(default)]
    pub docker: crate::docker::DockerConfig,
    /// Workspace port proxy settings (WI-019). The proxy is off without `base_domain`.
    #[serde(default)]
    pub proxy: crate::proxy::ProxyConfig,
    /// Scheduler settings (WI-016).
    #[serde(default)]
    pub scheduler: crate::scheduler::SchedulerConfig,
    /// Web app files (WI-017). Without `dir` the server does not serve the web app.
    #[serde(default)]
    pub web: crate::web::WebConfig,
}

fn default_listen() -> SocketAddr {
    SocketAddr::from(([0, 0, 0, 0], 8080))
}
