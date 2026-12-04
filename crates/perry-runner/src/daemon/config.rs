//! Daemon settings. `from_env` reads the `PERRY_*` environment variables.

use std::fmt;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

use crate::delegates::{DEFAULT_EXTENSION, DelegateSettings};
use crate::supervisor::SupervisorConfig;
use crate::terminal::TerminalConfig;

/// Default listen address of the runner protocol.
pub const DEFAULT_LISTEN: &str = "0.0.0.0:7070";
/// Default workspace root inside the runner container.
pub const DEFAULT_WS_ROOT: &str = "/ws";

/// Settings of the runner daemon.
#[derive(Clone)]
pub struct DaemonConfig {
    /// The token that the server sends in `hello`. Never logged.
    pub token: String,
    /// Where the WebSocket server listens.
    pub listen: SocketAddr,
    /// The workspace root (`/ws`). See design section 8.2.
    pub ws_root: PathBuf,
    /// The pi executable.
    pub pi_bin: PathBuf,
    /// Settings of the session supervisor.
    pub supervisor: SupervisorConfig,
    /// Time that a new connection has to send a valid `hello`.
    pub hello_timeout: Duration,
    /// The workspace ID (`PERRY_WORKSPACE_ID`). Used in logs only.
    pub workspace_id: Option<String>,
    /// Settings of the terminals.
    pub terminal: TerminalConfig,
    /// The pi extension for the `delegate` tool. Each pi process gets `--extension <path>`.
    /// `None` starts pi without it.
    pub delegate_extension: Option<PathBuf>,
    /// Settings of the delegate service.
    pub delegates: DelegateSettings,
    /// The Node program for the extension introspection (`PERRY_NODE_BIN`).
    pub node_bin: PathBuf,
    /// The extension introspection script (`PERRY_INTROSPECT_SCRIPT`). `None`: the extension
    /// discovery fails with a clear error.
    pub introspect_script: Option<PathBuf>,
    /// The time limit of one extension discovery run.
    pub discovery_timeout: Duration,
    /// The private directory for the ssh-agents, their key files and the helper socket
    /// (`PERRY_SSH_ROOT`, WI-164). It must not be on a shared volume.
    pub ssh_root: PathBuf,
    /// The `ssh-agent` program.
    pub ssh_agent_bin: PathBuf,
    /// The `ssh-add` program.
    pub ssh_add_bin: PathBuf,
    /// The home folder for the dotfiles (`HOME`). `None` (the default of [`DaemonConfig::new`],
    /// so a test never writes into the real home) makes `sync_dotfiles` fail.
    pub home_dir: Option<PathBuf>,
    /// The default `known_hosts` of the image. Merged in front of the dotfile
    /// `.ssh/known_hosts` when the file exists (`PERRY_KNOWN_HOSTS_DEFAULT`).
    pub known_hosts_default: Option<PathBuf>,
}

/// Where the image keeps the default `known_hosts` (design-v11 section 3.2).
pub const DEFAULT_KNOWN_HOSTS: &str = "/opt/perry/ssh/known_hosts";

/// Where the runner image keeps the extension introspection script.
pub const DEFAULT_INTROSPECT_SCRIPT: &str = "/opt/perry/pi/introspect/introspect.mjs";

impl fmt::Debug for DaemonConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DaemonConfig")
            .field("token", &"<redacted>")
            .field("listen", &self.listen)
            .field("ws_root", &self.ws_root)
            .field("pi_bin", &self.pi_bin)
            .field("supervisor", &self.supervisor)
            .field("hello_timeout", &self.hello_timeout)
            .field("workspace_id", &self.workspace_id)
            .field("delegate_extension", &self.delegate_extension)
            .finish()
    }
}

/// An error in the daemon settings.
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("environment variable {0} is required")]
    Missing(&'static str),
    #[error("environment variable {name} is not valid: {reason}")]
    Invalid { name: &'static str, reason: String },
}

impl DaemonConfig {
    /// Settings with defaults and the given token and workspace root.
    pub fn new(token: impl Into<String>, ws_root: impl Into<PathBuf>) -> Self {
        Self {
            token: token.into(),
            listen: DEFAULT_LISTEN.parse().expect("valid default address"),
            ws_root: ws_root.into(),
            pi_bin: "pi".into(),
            supervisor: SupervisorConfig::default(),
            hello_timeout: Duration::from_secs(10),
            workspace_id: None,
            terminal: TerminalConfig::default(),
            delegate_extension: None,
            delegates: DelegateSettings::default(),
            node_bin: "node".into(),
            introspect_script: None,
            discovery_timeout: crate::extensions::DISCOVERY_TIMEOUT,
            ssh_root: std::env::temp_dir().join("perry-ssh"),
            ssh_agent_bin: "ssh-agent".into(),
            ssh_add_bin: "ssh-add".into(),
            home_dir: None,
            known_hosts_default: None,
        }
    }

    /// Read the settings from the environment.
    ///
    /// | Variable | Default | Meaning |
    /// |---|---|---|
    /// | `PERRY_RUNNER_TOKEN` | required | Token for `hello`. |
    /// | `PERRY_RUNNER_LISTEN` | `0.0.0.0:7070` | Listen address. |
    /// | `PERRY_WS_ROOT` | `/ws` | Workspace root. |
    /// | `PERRY_WORKSPACE_ID` | none | Workspace ID, for logs. |
    /// | `PERRY_PI_BIN` | `pi` | Pi executable. |
    /// | `PERRY_IDLE_TIMEOUT_SECS` | `1800` | Idle stop of a pi process. |
    /// | `PERRY_HARD_IDLE_TIMEOUT_SECS` | `7200` | Stop after no event at all. `0` turns it off. |
    /// | `PERRY_BUFFER_CAPACITY` | `10000` | Events kept for each session. |
    /// | `PERRY_NODE_BIN` | `node` | Node program for the extension introspection. |
    /// | `PERRY_INTROSPECT_SCRIPT` | `/opt/perry/pi/introspect/introspect.mjs` if it exists | The introspection script. An empty value turns it off. |
    /// | `PERRY_SSH_ROOT` | `<temp dir>/perry-ssh` | The private directory for the ssh-agents. |
    /// | `HOME` | none | Home folder for the dotfiles. |
    /// | `PERRY_KNOWN_HOSTS_DEFAULT` | `/opt/perry/ssh/known_hosts` | Default `known_hosts`, used when the file exists. |
    /// | `PERRY_DELEGATE_EXTENSION` | `/opt/perry/pi/perry/index.ts` if it exists | The delegate extension. An empty value turns it off. |
    pub fn from_env() -> Result<Self, ConfigError> {
        let get = |name: &'static str| std::env::var(name).ok().filter(|v| !v.is_empty());
        let token = get("PERRY_RUNNER_TOKEN").ok_or(ConfigError::Missing("PERRY_RUNNER_TOKEN"))?;
        let ws_root = get("PERRY_WS_ROOT").unwrap_or_else(|| DEFAULT_WS_ROOT.to_owned());
        let mut config = Self::new(token, ws_root);
        if let Some(v) = get("PERRY_RUNNER_LISTEN") {
            config.listen = v.parse().map_err(|e| ConfigError::Invalid {
                name: "PERRY_RUNNER_LISTEN",
                reason: format!("{e}"),
            })?;
        }
        config.workspace_id = get("PERRY_WORKSPACE_ID");
        config.home_dir = get("HOME").map(PathBuf::from);
        config.known_hosts_default = Some(
            get("PERRY_KNOWN_HOSTS_DEFAULT")
                .map_or_else(|| DEFAULT_KNOWN_HOSTS.into(), PathBuf::from),
        );
        if let Some(v) = get("PERRY_PI_BIN") {
            config.pi_bin = v.into();
        }
        let number = |name: &'static str| -> Result<Option<u64>, ConfigError> {
            get(name)
                .map(|v| {
                    v.parse::<u64>().map_err(|e| ConfigError::Invalid {
                        name,
                        reason: format!("{e}"),
                    })
                })
                .transpose()
        };
        if let Some(s) = number("PERRY_IDLE_TIMEOUT_SECS")? {
            config.supervisor.idle_timeout = Duration::from_secs(s);
        }
        if let Some(s) = number("PERRY_HARD_IDLE_TIMEOUT_SECS")? {
            config.supervisor.hard_idle_timeout = (s > 0).then(|| Duration::from_secs(s));
        }
        if let Some(n) = number("PERRY_BUFFER_CAPACITY")? {
            config.supervisor.buffer_capacity = usize::try_from(n).unwrap_or(usize::MAX);
        }
        config.delegate_extension = match std::env::var("PERRY_DELEGATE_EXTENSION") {
            Ok(v) if v.is_empty() => None,
            Ok(v) => Some(v.into()),
            Err(_) => {
                let default = PathBuf::from(DEFAULT_EXTENSION);
                default.exists().then_some(default)
            }
        };
        if let Some(v) = get("PERRY_SSH_ROOT") {
            config.ssh_root = v.into();
        }
        if let Some(v) = get("PERRY_NODE_BIN") {
            config.node_bin = v.into();
        }
        config.introspect_script = match std::env::var("PERRY_INTROSPECT_SCRIPT") {
            Ok(v) if v.is_empty() => None,
            Ok(v) => Some(v.into()),
            Err(_) => {
                let default = PathBuf::from(DEFAULT_INTROSPECT_SCRIPT);
                default.exists().then_some(default)
            }
        };
        Ok(config)
    }

    /// The pi agent dir: `<ws_root>/.agent`.
    pub fn agent_dir(&self) -> PathBuf {
        self.ws_root.join(".agent")
    }

    /// The pi session dir: `<ws_root>/sessions`.
    pub fn session_dir(&self) -> PathBuf {
        self.ws_root.join("sessions")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_hides_the_token() {
        let c = DaemonConfig::new("very-secret", "/ws");
        assert!(!format!("{c:?}").contains("very-secret"));
    }
}
