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
    /// Executor settings (WI-088).
    #[serde(default)]
    pub executor: ExecutorConfig,
}

/// The `[executor]` section: where executors connect (design-v6 section 4.3).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExecutorConfig {
    /// An address for a second, plain listener that serves only `/executor/connect`, for
    /// example `0.0.0.0:7443`. Use it on a LAN or a Tailscale address. The environment
    /// variable `PERRY_EXECUTOR_LISTEN` replaces this value. Without both, the executors use
    /// the public listener.
    #[serde(default)]
    pub listen: Option<SocketAddr>,
}

/// The name of the environment variable that sets `executor.listen`.
pub const EXECUTOR_LISTEN_ENV: &str = "PERRY_EXECUTOR_LISTEN";

impl ExecutorConfig {
    /// The address of the private listener: `value` of the environment variable when it is set
    /// and not empty, else the config value.
    pub fn effective_listen(&self, env: Option<&str>) -> Result<Option<SocketAddr>, String> {
        match env.map(str::trim).filter(|v| !v.is_empty()) {
            Some(text) => text
                .parse()
                .map(Some)
                .map_err(|e| format!("{EXECUTOR_LISTEN_ENV} is not a socket address: {e}")),
            None => Ok(self.listen),
        }
    }
}

fn default_listen() -> SocketAddr {
    SocketAddr::from(([0, 0, 0, 0], 8080))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_env_replaces_the_executor_listen_setting() {
        let config = ExecutorConfig {
            listen: Some("127.0.0.1:1".parse().unwrap()),
        };
        assert_eq!(
            config.effective_listen(None).unwrap(),
            Some("127.0.0.1:1".parse().unwrap())
        );
        assert_eq!(
            config.effective_listen(Some("  ")).unwrap(),
            Some("127.0.0.1:1".parse().unwrap())
        );
        assert_eq!(
            config.effective_listen(Some("0.0.0.0:7443")).unwrap(),
            Some("0.0.0.0:7443".parse().unwrap())
        );
        assert!(config.effective_listen(Some("nope")).is_err());
        assert_eq!(
            ExecutorConfig::default().effective_listen(None).unwrap(),
            None
        );
    }

    #[test]
    fn the_section_is_optional() {
        let text = "base_url = \"http://x\"\ndata_dir = \"/d\"\nsecrets_key_file = \"/k\"\n";
        let config: ServerConfig = toml::from_str(text).unwrap();
        assert_eq!(config.executor.listen, None);
        let with = format!("{text}[executor]\nlisten = \"0.0.0.0:7443\"\n");
        let config: ServerConfig = toml::from_str(&with).unwrap();
        assert_eq!(
            config.executor.listen,
            Some("0.0.0.0:7443".parse().unwrap())
        );
    }
}
