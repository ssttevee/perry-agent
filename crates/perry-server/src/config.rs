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
    /// A file that holds the 32-byte secrets key (design section 5). Without it, the server
    /// uses `<data_dir>/secrets.key` and makes that file on the first start (see
    /// [`crate::secrets_key`]).
    #[serde(default)]
    pub secrets_key_file: Option<PathBuf>,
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

pub const BASE_URL_ENV: &str = "PERRY_BASE_URL";
pub const LISTEN_ENV: &str = "PERRY_LISTEN";
pub const DATA_DIR_ENV: &str = "PERRY_DATA_DIR";
pub const SECRETS_KEY_FILE_ENV: &str = "PERRY_SECRETS_KEY_FILE";
pub const AUTH_ISSUER_ENV: &str = "PERRY_AUTH_ISSUER";
pub const AUTH_IDENTITY_ISSUER_ENV: &str = "PERRY_AUTH_IDENTITY_ISSUER";
pub const AUTH_CLIENT_ID_ENV: &str = "PERRY_AUTH_CLIENT_ID";
pub const AUTH_CLIENT_SECRET_ENV: &str = "PERRY_AUTH_CLIENT_SECRET";
pub const AUTH_CLIENT_SECRET_FILE_ENV: &str = "PERRY_AUTH_CLIENT_SECRET_FILE";
pub const AUTH_ADMIN_GROUP_ENV: &str = "PERRY_AUTH_ADMIN_GROUP";
pub const AUTH_CA_FILE_ENV: &str = "PERRY_AUTH_CA_FILE";
pub const AUTH_SCOPES_ENV: &str = "PERRY_AUTH_SCOPES";
pub const WORKSPACE_IMAGE_ENV: &str = "PERRY_WORKSPACE_IMAGE";
pub const RUNNER_IMAGE_ENV: &str = "PERRY_RUNNER_IMAGE";
pub const NETWORK_ENV: &str = "PERRY_NETWORK";
pub const APPS_DOMAIN_ENV: &str = "PERRY_APPS_DOMAIN";
/// The environment variable that sets `api.max_import_bytes`.
pub const MAX_IMPORT_BYTES_ENV: &str = "PERRY_API_MAX_IMPORT_BYTES";

/// The environment variable that sets `api.ssh_unlock_ttl_secs`.
pub const SSH_UNLOCK_TTL_ENV: &str = "PERRY_API_SSH_UNLOCK_TTL_SECS";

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

/// The data directory of the container image, when no file and no variable sets one.
pub const DEFAULT_DATA_DIR: &str = "/data";

/// The OIDC client id when no file and no variable sets one.
pub const DEFAULT_CLIENT_ID: &str = "perry";

/// An error while the server builds its config.
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("invalid config file: {0}")]
    File(String),
    #[error("{0}")]
    Env(String),
    #[error("{0}")]
    Invalid(String),
}

/// Add the values of the environment variables to a config.
///
/// - `file` is the text of the config file. `None` means there is no file. Then the defaults
///   of the container image apply (`data_dir`, the client id).
/// - `env` reads one environment variable. An empty value counts as not set.
/// - A variable replaces the value of the file.
///
/// Error messages name a variable but never show a value.
pub fn load_config(
    file: Option<&str>,
    env: &dyn Fn(&str) -> Option<String>,
) -> Result<ServerConfig, ConfigError> {
    use toml::Value;
    use toml::map::Map;

    let get = |name: &str| {
        env(name)
            .map(|v| v.trim().to_owned())
            .filter(|v| !v.is_empty())
    };
    let mut root: Map<String, Value> = match file {
        Some(text) => text
            .parse::<toml::Table>()
            // Only the message: the full error quotes the source line, and that line can hold
            // a client secret.
            .map_err(|e| ConfigError::File(e.message().to_owned()))?,
        None => Map::new(),
    };
    fn section<'a>(
        root: &'a mut Map<String, Value>,
        name: &str,
    ) -> Result<&'a mut Map<String, Value>, ConfigError> {
        root.entry(name.to_owned())
            .or_insert_with(|| Value::Table(Map::new()))
            .as_table_mut()
            .ok_or_else(|| ConfigError::File(format!("[{name}] must be a table")))
    }
    let text = |v: String| Value::String(v);

    if file.is_none() {
        root.insert("data_dir".into(), text(DEFAULT_DATA_DIR.into()));
        section(&mut root, "auth")?.insert("client_id".into(), text(DEFAULT_CLIENT_ID.into()));
    }
    if let Some(v) = get(BASE_URL_ENV) {
        root.insert("base_url".into(), text(v));
    }
    if let Some(v) = get(LISTEN_ENV) {
        root.insert("listen".into(), text(v));
    }
    if let Some(v) = get(DATA_DIR_ENV) {
        root.insert("data_dir".into(), text(v));
    }
    if let Some(v) = get(SECRETS_KEY_FILE_ENV) {
        root.insert("secrets_key_file".into(), text(v));
    }
    {
        let auth = section(&mut root, "auth")?;
        for (name, key) in [
            (AUTH_ISSUER_ENV, "issuer"),
            (AUTH_IDENTITY_ISSUER_ENV, "identity_issuer"),
            (AUTH_CLIENT_ID_ENV, "client_id"),
            (AUTH_ADMIN_GROUP_ENV, "admin_group"),
            (AUTH_CA_FILE_ENV, "ca_file"),
        ] {
            if let Some(v) = get(name) {
                auth.insert(key.into(), text(v));
            }
        }
        match (
            get(AUTH_CLIENT_SECRET_ENV),
            get(AUTH_CLIENT_SECRET_FILE_ENV),
        ) {
            (Some(_), Some(_)) => {
                return Err(ConfigError::Env(format!(
                    "set only one of {AUTH_CLIENT_SECRET_ENV} and {AUTH_CLIENT_SECRET_FILE_ENV}"
                )));
            }
            (Some(v), None) => {
                auth.remove("client_secret_file");
                auth.insert("client_secret".into(), text(v));
            }
            (None, Some(v)) => {
                auth.remove("client_secret");
                auth.insert("client_secret_file".into(), text(v));
            }
            (None, None) => {}
        }
        if let Some(v) = get(AUTH_SCOPES_ENV) {
            let scopes = v
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| text(s.to_owned()))
                .collect();
            auth.insert("scopes".into(), Value::Array(scopes));
        }
    }
    // The new name wins over the old name. A key of the old name in the file would clash.
    if let Some(v) = get(WORKSPACE_IMAGE_ENV).or_else(|| get(RUNNER_IMAGE_ENV)) {
        let docker = section(&mut root, "docker")?;
        docker.remove("runner_image");
        docker.insert("workspace_image".into(), text(v));
    }
    if let Some(v) = get(crate::docker::WORKSPACE_DATA_DIR_ENV) {
        section(&mut root, "docker")?.insert("workspace_data_dir".into(), text(v));
    }
    if let Some(v) = get(NETWORK_ENV) {
        section(&mut root, "docker")?.insert("network".into(), text(v));
    }
    if let Some(v) = get(APPS_DOMAIN_ENV) {
        section(&mut root, "proxy")?.insert("base_domain".into(), text(v));
    }

    if let Some(v) = get(MAX_IMPORT_BYTES_ENV) {
        let bytes: u64 = v.parse().map_err(|_| {
            ConfigError::Env(format!(
                "{MAX_IMPORT_BYTES_ENV} must be a whole number of bytes"
            ))
        })?;
        section(&mut root, "api")?.insert(
            "max_import_bytes".into(),
            Value::Integer(
                i64::try_from(bytes).map_err(|_| {
                    ConfigError::Env(format!("{MAX_IMPORT_BYTES_ENV} is too large"))
                })?,
            ),
        );
    }

    if let Some(v) = get(SSH_UNLOCK_TTL_ENV) {
        let secs: u64 = v.parse().map_err(|_| {
            ConfigError::Env(format!(
                "{SSH_UNLOCK_TTL_ENV} must be a whole number of seconds"
            ))
        })?;
        section(&mut root, "api")?.insert(
            "ssh_unlock_ttl_secs".into(),
            Value::Integer(
                i64::try_from(secs)
                    .map_err(|_| ConfigError::Env(format!("{SSH_UNLOCK_TTL_ENV} is too large")))?,
            ),
        );
    }

    if !root.contains_key("base_url") {
        return Err(ConfigError::Invalid(format!(
            "the public base URL is not set (set {BASE_URL_ENV}, or base_url in the config file)"
        )));
    }
    let config: ServerConfig = Value::Table(root)
        .try_into()
        .map_err(|e: toml::de::Error| {
            // The message of a type error can quote a value. Show only the first line.
            ConfigError::Invalid(e.message().to_owned())
        })?;
    if config.api.max_import_bytes == 0 {
        return Err(ConfigError::Invalid(format!(
            "api.max_import_bytes ({MAX_IMPORT_BYTES_ENV}) must be larger than 0"
        )));
    }
    Ok(config)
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

    fn env_of<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |name| {
            pairs
                .iter()
                .find(|(k, _)| *k == name)
                .map(|(_, v)| (*v).to_owned())
        }
    }

    #[test]
    fn a_config_from_the_environment_only() {
        let env = env_of(&[
            ("PERRY_BASE_URL", "https://perry.example.org"),
            ("PERRY_AUTH_ISSUER", "https://auth.example.org"),
            ("PERRY_AUTH_CLIENT_SECRET", "s3cret"),
            ("PERRY_AUTH_ADMIN_GROUP", "perry-admins"),
            ("PERRY_AUTH_SCOPES", "profile, email"),
            ("PERRY_APPS_DOMAIN", "apps.example.org"),
            ("PERRY_NETWORK", "my-net"),
            ("PERRY_RUNNER_IMAGE", "old:1"),
            ("PERRY_LISTEN", "127.0.0.1:9000"),
        ]);
        let config = load_config(None, &env).unwrap();
        assert_eq!(config.base_url, "https://perry.example.org");
        assert_eq!(config.data_dir, PathBuf::from("/data"));
        assert_eq!(config.secrets_key_file, None);
        assert_eq!(config.listen, "127.0.0.1:9000".parse().unwrap());
        assert_eq!(config.auth.client_id.as_deref(), Some("perry"));
        assert_eq!(
            config.auth.issuer.as_deref(),
            Some("https://auth.example.org")
        );
        assert_eq!(config.auth.client_secret.as_deref(), Some("s3cret"));
        assert_eq!(config.auth.admin_group.as_deref(), Some("perry-admins"));
        assert_eq!(config.auth.scopes, ["profile", "email"]);
        assert_eq!(
            config.proxy.base_domain.as_deref(),
            Some("apps.example.org")
        );
        assert_eq!(config.docker.network, "my-net");
        assert_eq!(config.docker.workspace_image, "old:1");
        // The debug output hides the secret.
        assert!(!format!("{config:?}").contains("s3cret"));
    }

    #[test]
    fn the_import_size_comes_from_the_file_or_the_environment() {
        let base = [("PERRY_BASE_URL", "http://x")];
        let default = load_config(None, &env_of(&base)).unwrap();
        assert_eq!(default.api.max_import_bytes, 256 * 1024 * 1024);
        let file = "base_url = \"http://x\"\ndata_dir = \"/d\"\n[api]\nmax_import_bytes = 1000\n";
        let config = load_config(Some(file), &env_of(&[])).unwrap();
        assert_eq!(config.api.max_import_bytes, 1000);
        // The variable wins over the file.
        let env = env_of(&[("PERRY_API_MAX_IMPORT_BYTES", "2000")]);
        let config = load_config(Some(file), &env).unwrap();
        assert_eq!(config.api.max_import_bytes, 2000);
        let env = env_of(&[
            ("PERRY_BASE_URL", "http://x"),
            ("PERRY_API_MAX_IMPORT_BYTES", " 3000 "),
        ]);
        assert_eq!(load_config(None, &env).unwrap().api.max_import_bytes, 3000);
    }

    #[test]
    fn a_bad_import_size_is_refused() {
        for value in ["0", "abc", "-5", "1.5", "99999999999999999999"] {
            let pairs = [
                ("PERRY_BASE_URL", "http://x"),
                ("PERRY_API_MAX_IMPORT_BYTES", value),
            ];
            let env = env_of(&pairs);
            let err = load_config(None, &env).unwrap_err().to_string();
            assert!(
                err.contains("max_import_bytes") || err.contains("PERRY_API"),
                "{err}"
            );
        }
        let file = "base_url = \"http://x\"\ndata_dir = \"/d\"\n[api]\nmax_import_bytes = 0\n";
        let err = load_config(Some(file), &env_of(&[]))
            .unwrap_err()
            .to_string();
        assert!(err.contains("max_import_bytes"), "{err}");
    }

    #[test]
    fn a_syntax_error_does_not_quote_the_line() {
        let err = load_config(Some("client_secret = \"topsecret\" oops\n"), &env_of(&[]))
            .unwrap_err()
            .to_string();
        assert!(!err.contains("topsecret"), "{err}");
    }

    #[test]
    fn the_base_url_is_needed_without_a_file() {
        let err = load_config(None, &env_of(&[])).unwrap_err().to_string();
        assert!(err.contains("PERRY_BASE_URL"), "{err}");
        // An empty value counts as not set.
        assert!(load_config(None, &env_of(&[("PERRY_BASE_URL", " ")])).is_err());
    }

    #[test]
    fn a_variable_replaces_a_value_of_the_file() {
        let file = "base_url = \"http://file\"\ndata_dir = \"/d\"\nsecrets_key_file = \"/k\"\n\
                    [auth]\nissuer = \"https://a\"\nclient_id = \"x\"\nclient_secret_file = \"/s\"\n\
                    [docker]\nrunner_image = \"old:1\"\nnetwork = \"n\"\n";
        let env = env_of(&[
            ("PERRY_BASE_URL", "http://env"),
            ("PERRY_AUTH_CLIENT_SECRET", "inline"),
            ("PERRY_WORKSPACE_IMAGE", "new:2"),
        ]);
        let config = load_config(Some(file), &env).unwrap();
        assert_eq!(config.base_url, "http://env");
        assert_eq!(config.data_dir, PathBuf::from("/d"));
        assert_eq!(config.secrets_key_file, Some(PathBuf::from("/k")));
        assert_eq!(config.auth.client_id.as_deref(), Some("x"));
        assert_eq!(config.auth.client_secret.as_deref(), Some("inline"));
        assert_eq!(config.auth.client_secret_file, None);
        assert_eq!(config.docker.workspace_image, "new:2");
        assert_eq!(config.docker.network, "n");
    }

    #[test]
    fn a_file_without_variables_keeps_its_behavior() {
        let file = "base_url = \"http://x\"\ndata_dir = \"/d\"\nsecrets_key_file = \"/k\"\n";
        let config = load_config(Some(file), &env_of(&[])).unwrap();
        assert_eq!(config.auth.client_id, None);
        // A file still needs its own required keys.
        assert!(load_config(Some("data_dir = \"/d\"\n"), &env_of(&[])).is_err());
        // An unknown key is still an error.
        assert!(load_config(Some(&format!("{file}bogus = 1\n")), &env_of(&[])).is_err());
    }

    #[test]
    fn both_secret_variables_are_an_error_and_errors_hide_values() {
        let env = env_of(&[
            ("PERRY_BASE_URL", "http://x"),
            ("PERRY_AUTH_CLIENT_SECRET", "topsecret"),
            ("PERRY_AUTH_CLIENT_SECRET_FILE", "/s"),
        ]);
        let err = load_config(None, &env).unwrap_err().to_string();
        assert!(err.contains("only one"), "{err}");
        let env = env_of(&[
            ("PERRY_BASE_URL", "http://x"),
            ("PERRY_LISTEN", "topsecret"),
        ]);
        let err = load_config(None, &env).unwrap_err().to_string();
        assert!(!err.contains("topsecret"), "{err}");
    }
}
