//! `perry-executor install` and `uninstall` (design-v7 section 5).

use std::path::{Path, PathBuf};

use crate::config::{self, Config};
use crate::enroll::{self, EnrollOptions};
use crate::error::{Error, Result, format_error_chain};
use crate::service::{
    self, DEFAULT_SERVICE_NAME, RealSystem, ServiceKind, ServiceRecord, ServiceSpec, System,
};
use crate::tls::{TlsOptions, read_pem_certs};

/// What the user gave to `install`.
#[derive(Debug, Clone)]
pub struct InstallOptions {
    pub url: String,
    pub token: Option<String>,
    pub name: Option<String>,
    pub root: Option<PathBuf>,
    pub shell: Option<String>,
    pub ca_url: Option<String>,
    pub ca_cert: Option<PathBuf>,
    pub kind: Option<ServiceKind>,
    pub service_name: Option<String>,
    pub no_service: bool,
    /// Keep the fixed service PATH. Do not write the PATH of this shell into the service.
    pub no_capture_path: bool,
}

/// The home directory of the user.
pub fn home_dir() -> Result<PathBuf> {
    let var = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    std::env::var_os(var)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .ok_or_else(|| Error::Config(format!("cannot find the home directory (${var})")))
}

/// The directory name for the CA file of one server: its host and port, with only safe
/// characters. The same rule as the server uses for its commands, so the paths agree.
pub fn ca_dir_name(url: &str) -> String {
    let authority = url
        .split_once("://")
        .map_or(url, |(_, rest)| rest)
        .split('/')
        .next()
        .unwrap_or_default();
    let name: String = authority
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if name.is_empty() {
        "server".to_owned()
    } else {
        name
    }
}

/// The place of the CA file for a server: `<home>/.perry-executor/<host>/ca.crt`.
pub fn ca_file_path(home: &Path, server_url: &str) -> PathBuf {
    home.join(".perry-executor")
        .join(ca_dir_name(server_url.trim_end_matches('/')))
        .join("ca.crt")
}

/// Download the CA file. The text must hold at least one certificate. The file is replaced
/// only when the new text is valid.
pub async fn download_ca(ca_url: &str, dest: &Path) -> Result<()> {
    let client = enroll::http_client(&TlsOptions::default())?;
    let response = client.get(ca_url).send().await.map_err(|e| {
        Error::Config(format!(
            "cannot download the CA file from {ca_url}: {}",
            format_error_chain(&e)
        ))
    })?;
    if !response.status().is_success() {
        return Err(Error::Config(format!(
            "cannot download the CA file from {ca_url}: the server answered {}",
            response.status()
        )));
    }
    let bytes = response
        .bytes()
        .await
        .map_err(|e| Error::Config(format!("cannot read the CA file: {e}")))?;
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = dest.with_extension("crt.new");
    std::fs::write(&tmp, &bytes)?;
    if let Err(e) = read_pem_certs(&tmp) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    std::fs::rename(&tmp, dest)?;
    Ok(())
}

/// Move the old key and config aside while a new enrollment runs.
struct Aside {
    dir: PathBuf,
    moved: bool,
}

impl Aside {
    fn new(dir: &Path) -> Result<Self> {
        let key = config::key_path(dir);
        let moved = key.exists();
        if moved {
            std::fs::rename(&key, dir.join("key.old"))?;
            let cfg = config::config_path(dir);
            if cfg.exists() {
                std::fs::rename(&cfg, dir.join("config.toml.old"))?;
            }
        }
        Ok(Self {
            dir: dir.to_path_buf(),
            moved,
        })
    }

    /// The new enrollment worked: delete the old files.
    fn drop_old(self) {
        if self.moved {
            let _ = std::fs::remove_file(self.dir.join("key.old"));
            let _ = std::fs::remove_file(self.dir.join("config.toml.old"));
        }
    }

    /// The new enrollment failed: put the old files back.
    fn restore(self) {
        if self.moved {
            // Remove a new key or config first. A rename does not replace a file on Windows.
            let _ = std::fs::remove_file(config::key_path(&self.dir));
            let _ = std::fs::remove_file(config::config_path(&self.dir));
            let _ = std::fs::rename(self.dir.join("key.old"), config::key_path(&self.dir));
            let _ = std::fs::rename(
                self.dir.join("config.toml.old"),
                config::config_path(&self.dir),
            );
        }
    }
}

/// Install. It returns the config and the service record (none with `--no-service`).
pub async fn install(
    dir: &Path,
    opts: &InstallOptions,
    sys: &dyn System,
) -> Result<(Config, Option<ServiceRecord>)> {
    let home = home_dir()?;
    let key_exists = config::key_path(dir).exists();
    let ca_cert = match (&opts.ca_url, &opts.ca_cert) {
        (Some(_), Some(_)) => {
            return Err(Error::Config("use --ca-url or --ca-cert, not both".into()));
        }
        (Some(url), None) => {
            let dest = ca_file_path(&home, &opts.url);
            download_ca(url, &dest).await?;
            println!("Saved the CA file to {}.", dest.display());
            Some(dest)
        }
        (None, cert) => cert.clone(),
    };
    let cfg = match (&opts.token, key_exists) {
        (None, false) => {
            return Err(Error::Enroll(
                "this machine is not enrolled: give --token".into(),
            ));
        }
        (None, true) => {
            println!("Keeping the existing key. Give --token to enroll again.");
            Config::load(dir)?
        }
        (Some(token), _) => {
            // Keep the `[env]` table of an old config.
            let old_env = Config::load(dir).map(|c| c.env).unwrap_or_default();
            let aside = Aside::new(dir)?;
            let result = enroll::enroll(
                dir,
                &EnrollOptions {
                    url: opts.url.clone(),
                    token: token.clone(),
                    name: opts.name.clone(),
                    root: opts.root.clone(),
                    tls: TlsOptions {
                        ca_cert,
                        insecure: false,
                    },
                    shell: opts.shell.clone(),
                },
            )
            .await;
            match result {
                Ok(cfg) => {
                    if aside.moved {
                        println!(
                            "Enrolled again. Revoke the old executor entry in Settings > Instance > Executors."
                        );
                    }
                    aside.drop_old();
                    let mut cfg = cfg;
                    if !old_env.is_empty() {
                        cfg.env = old_env;
                        cfg.save(dir)?;
                    }
                    cfg
                }
                Err(e) => {
                    aside.restore();
                    return Err(e);
                }
            }
        }
    };
    println!("Enrolled as {} ({}).", cfg.name, cfg.executor_id);
    if opts.no_service {
        return Ok((cfg, None));
    }
    let root_user = sys.output("id", &["-u".to_owned()]).as_deref() == Some("0");
    let kind = match opts.kind {
        Some(kind) => kind,
        None => ServiceKind::detect(root_user)?,
    };
    let name = opts
        .service_name
        .clone()
        .unwrap_or_else(|| DEFAULT_SERVICE_NAME.to_owned());
    let exe = std::env::current_exe()?;
    // Only launchd and systemd need the PATH. A Scheduled Task gets the user environment.
    let path = if opts.no_capture_path || kind == ServiceKind::Task {
        None
    } else {
        let captured = match std::env::var("PATH") {
            Ok(p) => Some(p),
            Err(std::env::VarError::NotPresent) => None,
            Err(_) => {
                return Err(Error::Config(
                    "the PATH is not valid UTF-8; fix it or use --no-capture-path".into(),
                ));
            }
        };
        let merged = service::merge_path(captured.as_deref());
        service::check_service_path(&merged)?;
        Some(merged)
    };
    let spec = ServiceSpec {
        path,
        kind,
        log: service::default_log_path(kind, &name, &home, dir),
        name,
        exe,
        home: std::path::absolute(dir)?,
    };
    // Replace the old service when it has another kind or name.
    if let Some(old) = ServiceRecord::load(dir)
        && (old.kind != spec.kind || old.name != spec.name)
    {
        service::uninstall_service(sys, &old, &home)?;
    }
    let user = std::env::var("USERNAME")
        .or_else(|_| std::env::var("USER"))
        .unwrap_or_default();
    let user = match std::env::var("USERDOMAIN") {
        Ok(domain) if cfg!(windows) && !domain.is_empty() => format!("{domain}\\{user}"),
        _ => user,
    };
    service::install_service(sys, &spec, &home, &user)?;
    let record = ServiceRecord {
        kind: spec.kind,
        name: spec.name.clone(),
        log: spec.log.clone(),
    };
    record.save(dir)?;
    println!(
        "The service {} runs now. Log file: {}",
        spec.name,
        spec.log.display()
    );
    Ok((cfg, Some(record)))
}

/// `uninstall [--purge]`: remove the service. With `purge`, also delete the config directory
/// (the key, the config and the log), the checkouts and the caches.
pub fn uninstall(dir: &Path, purge: bool, sys: &dyn System) -> Result<()> {
    let home = home_dir()?;
    match ServiceRecord::load(dir) {
        Some(record) => {
            service::uninstall_service(sys, &record, &home)?;
            let _ = std::fs::remove_file(dir.join(service::SERVICE_FILE));
            println!("Removed the service {}.", record.name);
        }
        None => println!("No service is recorded in {}.", dir.display()),
    }
    if purge {
        if let Ok(cfg) = Config::load(dir) {
            for path in [cfg.checkouts_dir(), cfg.cache_root()] {
                if path.exists() {
                    std::fs::remove_dir_all(&path)?;
                    println!("Removed {}.", path.display());
                }
            }
        }
        // Remove only the files of the executor. The directory can be shared (the root of
        // the checkouts can be there too), so remove it only when it is empty.
        for name in [
            "key",
            "key.old",
            "config.toml",
            "config.toml.old",
            service::SERVICE_FILE,
            "executor.log",
        ] {
            let path = dir.join(name);
            if path.is_file() {
                std::fs::remove_file(&path)?;
                println!("Removed {}.", path.display());
            }
        }
        if std::fs::remove_dir(dir).is_ok() {
            println!("Removed {}.", dir.display());
        }
    }
    Ok(())
}

/// The real system, for the program.
pub fn real_system() -> RealSystem {
    RealSystem
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ca_dir_name_replaces_unsafe_characters() {
        assert_eq!(
            ca_dir_name("https://perry.example.com:9443"),
            "perry.example.com_9443"
        );
        assert_eq!(ca_dir_name("https://h/path"), "h");
        assert_eq!(ca_dir_name(""), "server");
    }

    #[test]
    fn ca_file_path_uses_the_server_host() {
        assert_eq!(
            ca_file_path(Path::new("/home/u"), "https://p.example:9443/"),
            Path::new("/home/u/.perry-executor/p.example_9443/ca.crt")
        );
    }

    #[test]
    fn uninstall_purge_removes_only_its_files() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("cfg");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("key"), "x").unwrap();
        // A fake system that does nothing.
        struct Nop;
        impl System for Nop {
            fn run(&self, _: &str, _: &[String]) -> std::io::Result<bool> {
                Ok(true)
            }
            fn output(&self, _: &str, _: &[String]) -> Option<String> {
                None
            }
            fn write_file(&self, _: &Path, _: &[u8]) -> std::io::Result<()> {
                Ok(())
            }
            fn remove_file(&self, _: &Path) -> std::io::Result<()> {
                Ok(())
            }
        }
        std::fs::write(dir.join("other.txt"), "keep").unwrap();
        uninstall(&dir, true, &Nop).unwrap();
        assert!(!dir.join("key").exists());
        assert!(
            dir.join("other.txt").exists(),
            "purge keeps unrelated files"
        );
        std::fs::remove_file(dir.join("other.txt")).unwrap();
        uninstall(&dir, true, &Nop).unwrap();
        assert!(!dir.exists(), "an empty directory goes");
    }

    #[test]
    fn uninstall_purge_removes_the_caches_and_without_purge_keeps_them() {
        struct Nop;
        impl System for Nop {
            fn run(&self, _: &str, _: &[String]) -> std::io::Result<bool> {
                Ok(true)
            }
            fn output(&self, _: &str, _: &[String]) -> Option<String> {
                None
            }
            fn write_file(&self, _: &Path, _: &[u8]) -> std::io::Result<()> {
                Ok(())
            }
            fn remove_file(&self, _: &Path) -> std::io::Result<()> {
                Ok(())
            }
        }
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("cfg");
        let cfg = Config {
            server_url: "https://perry.example".into(),
            executor_id: "018f6b2e-7c3a-7b1e-8a4d-3f2e1d0c9b8a".parse().unwrap(),
            name: "mac".into(),
            root: tmp.path().join("root"),
            ca_cert: None,
            shell: None,
            env: Default::default(),
        };
        cfg.save(&dir).unwrap();
        let cache = cfg.cache_root().join("ws1/target");
        std::fs::create_dir_all(&cache).unwrap();
        std::fs::create_dir_all(cfg.checkouts_dir().join("ws1")).unwrap();
        uninstall(&dir, false, &Nop).unwrap();
        assert!(cache.exists(), "uninstall without purge keeps the cache");
        uninstall(&dir, true, &Nop).unwrap();
        assert!(!cfg.cache_root().exists());
        assert!(!cfg.checkouts_dir().exists());
    }
}
