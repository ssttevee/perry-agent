//! Config directory, `config.toml` and the key file (design-v6 section 4.2).

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use ed25519_dalek::SigningKey;
use perry_protocol::ExecutorId;
use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};

/// The environment variable that sets the config directory.
pub const HOME_ENV: &str = "PERRY_EXECUTOR_HOME";

/// The name of the directory in the root that holds the caches of the workspaces.
pub const CACHE_DIR: &str = "cache";

/// The environment variable that tells a command where its warm cache is.
pub const CACHE_ENV: &str = "PERRY_CACHE_DIR";

/// What `enroll` writes to `config.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Config {
    /// The server URL as the user gave it (`http`, `https`, `ws` or `wss`).
    pub server_url: String,
    pub executor_id: ExecutorId,
    pub name: String,
    /// The root directory. Checkouts live in `<root>/checkouts`.
    pub root: PathBuf,
    /// A PEM file with extra CA certificates to trust.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ca_cert: Option<PathBuf>,
    /// The shell for commands on Windows (for example `pwsh -NoProfile -Command`). Unused on Unix.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shell: Option<String>,
    /// Extra environment variables for each command and terminal (`[env]` table). A value can
    /// use `$PATH` (`%PATH%` on Windows) to add to the old value. The values can be secrets:
    /// never print them.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
}

/// The config directory: `$PERRY_EXECUTOR_HOME`, else `~/.config/perry-executor` (Linux and
/// macOS) or `%APPDATA%\perry-executor` (Windows).
pub fn config_dir() -> Result<PathBuf> {
    if let Some(dir) = std::env::var_os(HOME_ENV).filter(|v| !v.is_empty()) {
        return Ok(PathBuf::from(dir));
    }
    #[cfg(windows)]
    let base = std::env::var_os("APPDATA").map(PathBuf::from);
    #[cfg(not(windows))]
    let base = std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(|home| PathBuf::from(home).join(".config"));
    base.map(|b| b.join("perry-executor")).ok_or_else(|| {
        Error::Config("cannot find a home directory; set PERRY_EXECUTOR_HOME".into())
    })
}

pub fn config_path(dir: &Path) -> PathBuf {
    dir.join("config.toml")
}

pub fn key_path(dir: &Path) -> PathBuf {
    dir.join("key")
}

impl Config {
    pub fn load(dir: &Path) -> Result<Self> {
        let path = config_path(dir);
        let text = fs::read_to_string(&path).map_err(|e| {
            Error::Config(format!(
                "cannot read {}: {e} (run enroll first)",
                path.display()
            ))
        })?;
        toml::from_str(&text).map_err(|e| Error::Config(format!("bad {}: {e}", path.display())))
    }

    pub fn save(&self, dir: &Path) -> Result<()> {
        fs::create_dir_all(dir)?;
        let text = toml::to_string_pretty(self).map_err(|e| Error::Config(e.to_string()))?;
        // The `[env]` table can hold secrets: only the owner may read the file.
        let path = config_path(dir);
        fs::write(&path, text)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
        }
        Ok(())
    }

    /// The directory that holds the caches of the workspaces.
    pub fn cache_root(&self) -> PathBuf {
        self.root.join(CACHE_DIR)
    }

    /// The directory that holds the checkouts.
    pub fn checkouts_dir(&self) -> PathBuf {
        self.root.join("checkouts")
    }
}

/// Make a new key pair and write the private key (base64 of the 32 byte seed, mode `0600`).
/// It fails when the key file exists.
pub fn generate_key(dir: &Path) -> Result<SigningKey> {
    let mut seed = [0u8; 32];
    getrandom::fill(&mut seed).map_err(|e| Error::Config(format!("no random source: {e}")))?;
    fs::create_dir_all(dir)?;
    let mut opts = fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts
        .open(key_path(dir))
        .map_err(|e| Error::Config(format!("cannot create the key file: {e}")))?;
    file.write_all(STANDARD.encode(seed).as_bytes())?;
    Ok(SigningKey::from_bytes(&seed))
}

pub fn load_key(dir: &Path) -> Result<SigningKey> {
    let path = key_path(dir);
    let text = fs::read_to_string(&path)
        .map_err(|e| Error::Config(format!("cannot read {}: {e}", path.display())))?;
    let bytes = STANDARD
        .decode(text.trim())
        .map_err(|e| Error::Config(format!("bad key file: {e}")))?;
    let seed: [u8; 32] = bytes
        .try_into()
        .map_err(|_| Error::Config("bad key file: wrong length".into()))?;
    Ok(SigningKey::from_bytes(&seed))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_round_trip_and_mode() {
        let dir = tempfile::tempdir().unwrap();
        let key = generate_key(dir.path()).unwrap();
        assert_eq!(load_key(dir.path()).unwrap().to_bytes(), key.to_bytes());
        assert!(
            generate_key(dir.path()).is_err(),
            "the key is never replaced"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(key_path(dir.path()))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }

    #[test]
    fn config_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = Config {
            server_url: "https://perry.example".into(),
            executor_id: "018f6b2e-7c3a-7b1e-8a4d-3f2e1d0c9b8a".parse().unwrap(),
            name: "mac".into(),
            root: dir.path().join("root"),
            ca_cert: None,
            shell: None,
            env: BTreeMap::new(),
        };
        cfg.save(dir.path()).unwrap();
        assert_eq!(Config::load(dir.path()).unwrap(), cfg);
        let text = fs::read_to_string(config_path(dir.path())).unwrap();
        assert!(!text.contains("[env]"), "an empty table is not written");
    }

    const BASE: &str = "server_url = \"https://x\"\n\
        executor_id = \"018f6b2e-7c3a-7b1e-8a4d-3f2e1d0c9b8a\"\n\
        name = \"n\"\nroot = \"/r\"\n";

    #[test]
    fn old_config_has_no_env() {
        let cfg: Config = toml::from_str(BASE).unwrap();
        assert!(cfg.env.is_empty());
    }

    #[test]
    fn env_table_keeps_literal_windows_paths() {
        let text = format!(
            "{BASE}[env]\nZIG = 'C:\\Program Files\\Zig\\zig.exe'\nPATH = \"/opt/zig:$PATH\"\n"
        );
        let cfg: Config = toml::from_str(&text).unwrap();
        assert_eq!(cfg.env["ZIG"], r"C:\Program Files\Zig\zig.exe");
        assert_eq!(cfg.env["PATH"], "/opt/zig:$PATH");
        let dir = tempfile::tempdir().unwrap();
        cfg.save(dir.path()).unwrap();
        assert_eq!(Config::load(dir.path()).unwrap(), cfg);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(config_path(dir.path()))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600, "the config can hold secrets");
        }
    }
}
