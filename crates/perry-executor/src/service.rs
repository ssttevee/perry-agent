//! The service of the executor: the text of the service files and the commands that install
//! and remove them (design-v7 section 5).
//!
//! The text functions are pure, so unit tests can check them on any OS. The side effects
//! (files, `launchctl`, `systemctl`, `schtasks`) go through the `System` trait.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};

/// The default service name: the launchd label, the systemd unit name and the task name.
pub const DEFAULT_SERVICE_NAME: &str = "gg.perry.executor";

/// The file in the config directory that records which service `install` made.
pub const SERVICE_FILE: &str = "service.toml";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "kebab-case")]
pub enum ServiceKind {
    /// A launchd user agent (macOS).
    Launchd,
    /// A systemd system unit (Linux, root).
    SystemdSystem,
    /// A systemd user unit with linger (Linux, not root).
    SystemdUser,
    /// A Scheduled Task at logon (Windows).
    Task,
}

impl ServiceKind {
    /// The kind for this OS. `root` is true when the user is root (Linux only).
    pub fn detect(root: bool) -> Result<Self> {
        if cfg!(target_os = "macos") {
            Ok(Self::Launchd)
        } else if cfg!(target_os = "linux") {
            Ok(if root {
                Self::SystemdSystem
            } else {
                Self::SystemdUser
            })
        } else if cfg!(windows) {
            Ok(Self::Task)
        } else {
            Err(Error::Config(
                "no service kind for this OS; use --no-service".into(),
            ))
        }
    }
}

/// What the service needs to know.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceSpec {
    pub kind: ServiceKind,
    pub name: String,
    /// The full path of the `perry-executor` program.
    pub exe: PathBuf,
    /// The config directory (`PERRY_EXECUTOR_HOME`).
    pub home: PathBuf,
    /// The log file.
    pub log: PathBuf,
    /// The PATH for the service (launchd and systemd). `None` keeps the default of the manager.
    /// See [`merge_path`].
    pub path: Option<String>,
}

/// What is saved in `service.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServiceRecord {
    pub kind: ServiceKind,
    pub name: String,
    pub log: PathBuf,
}

impl ServiceRecord {
    pub fn load(dir: &Path) -> Option<Self> {
        let text = std::fs::read_to_string(dir.join(SERVICE_FILE)).ok()?;
        toml::from_str(&text).ok()
    }

    pub fn save(&self, dir: &Path) -> Result<()> {
        let text = toml::to_string_pretty(self).map_err(|e| Error::Config(e.to_string()))?;
        std::fs::write(dir.join(SERVICE_FILE), text)?;
        Ok(())
    }
}

/// The side effects of a service change. Tests use a fake.
pub trait System {
    /// Run a program. `Ok(true)` means it exited with code 0.
    fn run(&self, program: &str, args: &[String]) -> std::io::Result<bool>;
    /// Run a program and ignore a failure and its messages (for example removing a service
    /// that is not there).
    fn run_ignore(&self, program: &str, args: &[String]) {
        let _ = self.run(program, args);
    }
    /// Run a program and return its trimmed standard output when it succeeds.
    fn output(&self, program: &str, args: &[String]) -> Option<String>;
    fn write_file(&self, path: &Path, contents: &[u8]) -> std::io::Result<()>;
    fn remove_file(&self, path: &Path) -> std::io::Result<()>;
}

/// The real system.
pub struct RealSystem;

impl System for RealSystem {
    fn run(&self, program: &str, args: &[String]) -> std::io::Result<bool> {
        std::process::Command::new(program)
            .args(args)
            .stdin(std::process::Stdio::null())
            .status()
            .map(|s| s.success())
    }

    fn run_ignore(&self, program: &str, args: &[String]) {
        let _ = std::process::Command::new(program)
            .args(args)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    }

    fn output(&self, program: &str, args: &[String]) -> Option<String> {
        let out = std::process::Command::new(program)
            .args(args)
            .stdin(std::process::Stdio::null())
            .output()
            .ok()?;
        out.status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
    }

    fn write_file(&self, path: &Path, contents: &[u8]) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(path, contents)
    }

    fn remove_file(&self, path: &Path) -> std::io::Result<()> {
        match std::fs::remove_file(path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            other => other,
        }
    }
}

fn args(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| (*s).to_owned()).collect()
}

// ---------------------------------------------------------------------------------------------
// Text of the service files
// ---------------------------------------------------------------------------------------------

/// Escape a text for XML.
fn xml_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c => out.push(c),
        }
    }
    out
}

/// How many times `install` tries `launchctl bootstrap` again after a failure.
const BOOTSTRAP_RETRIES: u32 = 20;
/// The wait between two tries of `launchctl bootstrap`.
#[cfg(not(test))]
const BOOTSTRAP_WAIT: std::time::Duration = std::time::Duration::from_millis(500);
#[cfg(test)]
const BOOTSTRAP_WAIT: std::time::Duration = std::time::Duration::from_millis(1);

/// The PATH of a launchd agent. launchd gives a short default, so list the usual places.
pub const LAUNCHD_PATH: &str = "/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin";

/// The PATH for a Unix service: the entries of `captured` (the PATH of the shell that ran
/// `install`) first, then the entries of [`LAUNCHD_PATH`]. The first copy of an entry stays,
/// later copies go. Empty entries go too.
pub fn merge_path(captured: Option<&str>) -> String {
    let mut seen: Vec<&str> = Vec::new();
    for entry in captured
        .unwrap_or("")
        .split(':')
        .chain(LAUNCHD_PATH.split(':'))
    {
        if !entry.is_empty() && !seen.contains(&entry) {
            seen.push(entry);
        }
    }
    seen.join(":")
}

/// Check a PATH for a service file: a line break cannot go into a unit or a plist value.
pub fn check_service_path(path: &str) -> Result<()> {
    if path.chars().any(char::is_control) {
        return Err(Error::Config(
            "the PATH has a control character; fix it or use --no-capture-path".into(),
        ));
    }
    Ok(())
}

/// The launchd plist. It starts at login, restarts on exit, and writes a log file.
pub fn launchd_plist(spec: &ServiceSpec) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>{label}</string>
  <key>ProgramArguments</key>
  <array>
    <string>{exe}</string>
    <string>run</string>
  </array>
  <key>EnvironmentVariables</key>
  <dict>
    <key>PATH</key><string>{path}</string>
    <key>PERRY_EXECUTOR_HOME</key><string>{home}</string>
  </dict>
  <key>RunAtLoad</key><true/>
  <key>KeepAlive</key><true/>
  <key>ThrottleInterval</key><integer>10</integer>
  <key>StandardErrorPath</key><string>{log}</string>
  <key>StandardOutPath</key><string>{log}</string>
</dict>
</plist>
"#,
        label = xml_escape(&spec.name),
        exe = xml_escape(&spec.exe.to_string_lossy()),
        path = xml_escape(spec.path.as_deref().unwrap_or(LAUNCHD_PATH)),
        home = xml_escape(&spec.home.to_string_lossy()),
        log = xml_escape(&spec.log.to_string_lossy()),
    )
}

/// Quote a value for a systemd unit line (an `Environment=` value or an `ExecStart=` word).
fn systemd_quote(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '%' => out.push_str("%%"),
            '$' => out.push_str("$$"),
            '\n' => out.push_str("\\n"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Quote a value for a systemd `Environment=` line. `$` is not special there, but `%` is.
fn systemd_env_quote(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '%' => out.push_str("%%"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// The systemd unit. `user` makes a user unit (it needs linger to start at boot).
pub fn systemd_unit(spec: &ServiceSpec) -> String {
    let wanted_by = if spec.kind == ServiceKind::SystemdUser {
        "default.target"
    } else {
        "multi-user.target"
    };
    format!(
        "[Unit]\n\
         Description=Perry executor\n\
         After=network-online.target\n\
         Wants=network-online.target\n\
         \n\
         [Service]\n\
         Environment={env}\n\
         {path_line}\
         ExecStart={exe} run\n\
         Restart=always\n\
         RestartSec=5\n\
         StandardOutput=append:{log}\n\
         StandardError=append:{log}\n\
         \n\
         [Install]\n\
         WantedBy={wanted_by}\n",
        env = systemd_quote(&format!("PERRY_EXECUTOR_HOME={}", spec.home.display())),
        path_line = spec
            .path
            .as_deref()
            .map(|p| format!("Environment={}\n", systemd_env_quote(&format!("PATH={p}"))))
            .unwrap_or_default(),
        exe = systemd_quote(&spec.exe.to_string_lossy()),
        log = spec.log.display(),
    )
}

/// Quote a text for `cmd.exe` inside double quotes (`"` is not allowed in Windows paths).
fn cmd_quote(text: &str) -> String {
    format!("\"{}\"", text.replace('"', ""))
}

/// The argument line of `cmd.exe` for the Windows task. The task needs a log file, and a
/// Scheduled Task has no log redirect, so `cmd` makes it.
pub fn task_cmd_arguments(spec: &ServiceSpec) -> String {
    format!(
        "/d /c \"set \"PERRY_EXECUTOR_HOME={home}\"&& {exe} run >> {log} 2>&1\"",
        home = spec.home.to_string_lossy().replace('"', ""),
        exe = cmd_quote(&spec.exe.to_string_lossy()),
        log = cmd_quote(&spec.log.to_string_lossy()),
    )
}

/// The Scheduled Task XML: run at logon of the current user, restart on failure, no time limit.
pub fn task_xml(spec: &ServiceSpec, user: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.4" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo>
    <Description>Perry executor</Description>
  </RegistrationInfo>
  <Triggers>
    <LogonTrigger>
      <Enabled>true</Enabled>
      <UserId>{user}</UserId>
    </LogonTrigger>
  </Triggers>
  <Principals>
    <Principal id="Author">
      <UserId>{user}</UserId>
      <LogonType>InteractiveToken</LogonType>
      <RunLevel>LeastPrivilege</RunLevel>
    </Principal>
  </Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <StartWhenAvailable>true</StartWhenAvailable>
    <RestartOnFailure>
      <Interval>PT1M</Interval>
      <Count>999</Count>
    </RestartOnFailure>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <Hidden>true</Hidden>
  </Settings>
  <Actions Context="Author">
    <Exec>
      <Command>cmd.exe</Command>
      <Arguments>{arguments}</Arguments>
    </Exec>
  </Actions>
</Task>
"#,
        user = xml_escape(user),
        arguments = xml_escape(&task_cmd_arguments(spec)),
    )
}

/// The text of a task XML as bytes that `schtasks /XML` reads: UTF-16 little endian with BOM.
pub fn utf16_le_with_bom(text: &str) -> Vec<u8> {
    let mut out = vec![0xFF, 0xFE];
    for unit in text.encode_utf16() {
        out.extend_from_slice(&unit.to_le_bytes());
    }
    out
}

// ---------------------------------------------------------------------------------------------
// Paths and commands
// ---------------------------------------------------------------------------------------------

/// The PATH that a service file sets: the `PATH` of a plist or the `Environment=` line of a
/// unit. `None` when the file sets no PATH (the manager default applies).
pub fn path_of_service_text(kind: ServiceKind, text: &str) -> Option<String> {
    match kind {
        ServiceKind::Launchd => {
            let rest = text.split("<key>PATH</key>").nth(1)?;
            let value = rest.trim_start().strip_prefix("<string>")?;
            let value = &value[..value.find("</string>")?];
            Some(
                value
                    .replace("&lt;", "<")
                    .replace("&gt;", ">")
                    .replace("&quot;", "\"")
                    .replace("&apos;", "'")
                    .replace("&amp;", "&"),
            )
        }
        ServiceKind::SystemdSystem | ServiceKind::SystemdUser => text.lines().find_map(|line| {
            let quoted = line.strip_prefix("Environment=")?.strip_prefix('"')?;
            let inner = quoted.strip_suffix('"')?;
            let mut out = String::new();
            let mut chars = inner.chars().peekable();
            while let Some(c) = chars.next() {
                match (c, chars.peek()) {
                    ('\\', Some(&n)) => {
                        out.push(n);
                        chars.next();
                    }
                    ('%', Some('%')) => {
                        out.push('%');
                        chars.next();
                    }
                    (c, _) => out.push(c),
                }
            }
            out.strip_prefix("PATH=").map(str::to_owned)
        }),
        ServiceKind::Task => None,
    }
}

/// Where the service file of a kind goes. `home` is the home directory of the user.
pub fn service_file_path(kind: ServiceKind, name: &str, home: &Path) -> Option<PathBuf> {
    match kind {
        ServiceKind::Launchd => Some(
            home.join("Library/LaunchAgents")
                .join(format!("{name}.plist")),
        ),
        ServiceKind::SystemdSystem => {
            Some(PathBuf::from(format!("/etc/systemd/system/{name}.service")))
        }
        ServiceKind::SystemdUser => Some(
            home.join(".config/systemd/user")
                .join(format!("{name}.service")),
        ),
        ServiceKind::Task => None,
    }
}

/// The default log file of a kind.
pub fn default_log_path(kind: ServiceKind, name: &str, home: &Path, config_dir: &Path) -> PathBuf {
    match kind {
        ServiceKind::Launchd => home.join("Library/Logs").join(format!("{name}.log")),
        ServiceKind::SystemdSystem => PathBuf::from(format!("/var/log/{name}.log")),
        ServiceKind::SystemdUser | ServiceKind::Task => config_dir.join("executor.log"),
    }
}

/// Install (or replace) the service and start it. `sys` runs the commands.
/// `home` is the home directory, `user` the user name (for the Windows task).
pub fn install_service(
    sys: &dyn System,
    spec: &ServiceSpec,
    home: &Path,
    user: &str,
) -> Result<()> {
    if let Some(parent) = spec.log.parent() {
        // The log directory must exist before the service starts. A failure shows later.
        let _ = std::fs::create_dir_all(parent);
    }
    let name = spec.name.as_str();
    match spec.kind {
        ServiceKind::Launchd => {
            let path = service_file_path(spec.kind, name, home).expect("launchd has a file");
            let uid = sys
                .output("id", &args(&["-u"]))
                .ok_or_else(|| Error::Config("cannot find the user id (id -u)".into()))?;
            let domain = format!("gui/{uid}");
            // Remove an old copy first. A failure here is fine: it was not loaded.
            sys.run_ignore(
                "launchctl",
                &args(&["bootout", &format!("{domain}/{name}")]),
            );
            write(sys, &path, launchd_plist(spec).as_bytes())?;
            // `bootout` returns before the old job has stopped. A `bootstrap` in that time
            // fails with "5: Input/output error", so try again for some seconds.
            let bootstrap = args(&["bootstrap", &domain, &path.to_string_lossy()]);
            let mut result = sys.run("launchctl", &bootstrap);
            for _ in 0..BOOTSTRAP_RETRIES {
                if matches!(result, Ok(true)) {
                    break;
                }
                std::thread::sleep(BOOTSTRAP_WAIT);
                result = sys.run("launchctl", &bootstrap);
            }
            check(result, "launchctl bootstrap")?;
            check(
                sys.run(
                    "launchctl",
                    &args(&["kickstart", "-k", &format!("{domain}/{name}")]),
                ),
                "launchctl kickstart",
            )?;
        }
        ServiceKind::SystemdSystem | ServiceKind::SystemdUser => {
            let per_user = spec.kind == ServiceKind::SystemdUser;
            let path = service_file_path(spec.kind, name, home).expect("systemd has a file");
            write(sys, &path, systemd_unit(spec).as_bytes())?;
            let ctl = |rest: &[&str]| -> Vec<String> {
                let mut v = Vec::new();
                if per_user {
                    v.push("--user".to_owned());
                }
                v.extend(rest.iter().map(|s| (*s).to_owned()));
                v
            };
            check(
                sys.run("systemctl", &ctl(&["daemon-reload"])),
                "systemctl daemon-reload",
            )?;
            check(
                sys.run("systemctl", &ctl(&["enable", name])),
                "systemctl enable",
            )?;
            check(
                sys.run("systemctl", &ctl(&["restart", name])),
                "systemctl restart",
            )?;
            if per_user {
                // Linger starts the user manager at boot, before the first login.
                let login = sys
                    .output("id", &args(&["-un"]))
                    .unwrap_or_else(|| user.to_owned());
                let lingered = sys
                    .run("loginctl", &args(&["enable-linger", &login]))
                    .unwrap_or(false);
                if !lingered {
                    tracing::warn!(
                        "cannot enable linger: the service starts at your first login, not at boot. \
                         Run `sudo loginctl enable-linger $USER` to start it at boot."
                    );
                    eprintln!(
                        "Note: the service starts at your first login, not at boot. \
                         Run `sudo loginctl enable-linger $USER` to change this."
                    );
                }
            }
        }
        ServiceKind::Task => {
            let xml = std::env::temp_dir().join(format!("{name}-task.xml"));
            sys.write_file(&xml, &utf16_le_with_bom(&task_xml(spec, user)))?;
            let created = sys.run(
                "schtasks",
                &args(&["/Create", "/TN", name, "/XML", &xml.to_string_lossy(), "/F"]),
            );
            let _ = sys.remove_file(&xml);
            check(created, "schtasks /Create")?;
            // Start it now. The next logon starts it again.
            check(
                sys.run("schtasks", &args(&["/Run", "/TN", name])),
                "schtasks /Run",
            )?;
        }
    }
    Ok(())
}

fn write(sys: &dyn System, path: &Path, contents: &[u8]) -> Result<()> {
    sys.write_file(path, contents)
        .map_err(|e| Error::Config(format!("cannot write {}: {e}", path.display())))
}

fn check(result: std::io::Result<bool>, what: &str) -> Result<()> {
    match result {
        Ok(true) => Ok(()),
        Ok(false) => Err(Error::Config(format!("{what} failed"))),
        Err(e) => Err(Error::Config(format!("cannot run {what}: {e}"))),
    }
}

/// Stop and remove the service. It does not fail when the service is already gone.
pub fn uninstall_service(sys: &dyn System, record: &ServiceRecord, home: &Path) -> Result<()> {
    let name = record.name.as_str();
    let path = service_file_path(record.kind, name, home);
    match record.kind {
        ServiceKind::Launchd => {
            if let Some(uid) = sys.output("id", &args(&["-u"])) {
                sys.run_ignore(
                    "launchctl",
                    &args(&["bootout", &format!("gui/{uid}/{name}")]),
                );
            }
        }
        ServiceKind::SystemdSystem | ServiceKind::SystemdUser => {
            let mut a = Vec::new();
            if record.kind == ServiceKind::SystemdUser {
                a.push("--user".to_owned());
            }
            a.extend(["disable", "--now", name].map(str::to_owned));
            sys.run_ignore("systemctl", &a);
        }
        ServiceKind::Task => {
            sys.run_ignore("schtasks", &args(&["/End", "/TN", name]));
            sys.run_ignore("schtasks", &args(&["/Delete", "/TN", name, "/F"]));
        }
    }
    if let Some(path) = path {
        sys.remove_file(&path)
            .map_err(|e| Error::Config(format!("cannot remove {}: {e}", path.display())))?;
        if matches!(
            record.kind,
            ServiceKind::SystemdSystem | ServiceKind::SystemdUser
        ) {
            let mut a = Vec::new();
            if record.kind == ServiceKind::SystemdUser {
                a.push("--user".to_owned());
            }
            a.push("daemon-reload".to_owned());
            sys.run_ignore("systemctl", &a);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    fn spec(kind: ServiceKind) -> ServiceSpec {
        ServiceSpec {
            kind,
            name: "gg.perry.executor".into(),
            exe: "/Users/a b/.local/bin/perry-executor".into(),
            home: "/Users/a b/.config/perry-executor".into(),
            log: "/Users/a b/Library/Logs/gg.perry.executor.log".into(),
            path: None,
        }
    }

    #[test]
    fn merged_path_keeps_the_order_and_drops_copies() {
        assert_eq!(merge_path(None), LAUNCHD_PATH);
        assert_eq!(merge_path(Some("")), LAUNCHD_PATH);
        assert_eq!(
            merge_path(Some("/home/u/zig::/usr/bin:/home/u/zig:/x y")),
            "/home/u/zig:/usr/bin:/x y:/opt/homebrew/bin:/usr/local/bin:/bin:/usr/sbin:/sbin"
        );
    }

    #[test]
    fn plist_uses_the_captured_path() {
        let mut s = spec(ServiceKind::Launchd);
        assert!(
            launchd_plist(&s).contains(&format!("<key>PATH</key><string>{LAUNCHD_PATH}</string>"))
        );
        s.path = Some(merge_path(Some("/Users/a/zig & co")));
        let text = launchd_plist(&s);
        assert!(text.contains("<key>PATH</key><string>/Users/a/zig &amp; co:/opt/homebrew/bin:"));
    }

    #[test]
    fn unit_has_the_path_only_when_it_is_set() {
        let mut s = spec(ServiceKind::SystemdUser);
        assert!(!systemd_unit(&s).contains("PATH="));
        s.path = Some("/a/$b:/c\"d%e".into());
        let text = systemd_unit(&s);
        assert!(
            text.contains("Environment=\"PATH=/a/$b:/c\\\"d%%e\"\n"),
            "{text}"
        );
        assert!(text.contains("ExecStart="));
    }

    #[test]
    fn the_path_is_read_back_from_the_service_text() {
        let path = "/a b/zig & co:/c\"d%e:/usr/bin";
        let mut s = spec(ServiceKind::Launchd);
        s.path = Some(path.into());
        let plist = launchd_plist(&s);
        assert_eq!(
            path_of_service_text(ServiceKind::Launchd, &plist).as_deref(),
            Some(path)
        );
        let mut s = spec(ServiceKind::SystemdUser);
        assert_eq!(
            path_of_service_text(ServiceKind::SystemdUser, &systemd_unit(&s)),
            None
        );
        s.path = Some(path.into());
        assert_eq!(
            path_of_service_text(ServiceKind::SystemdUser, &systemd_unit(&s)).as_deref(),
            Some(path)
        );
        assert_eq!(path_of_service_text(ServiceKind::Task, "x"), None);
    }

    #[test]
    fn path_with_a_line_break_is_refused() {
        assert!(check_service_path("/a:/b").is_ok());
        assert!(check_service_path("/a\n/b").is_err());
    }

    #[test]
    fn plist_has_the_needed_keys() {
        let text = launchd_plist(&spec(ServiceKind::Launchd));
        assert!(text.contains("<key>Label</key><string>gg.perry.executor</string>"));
        assert!(text.contains("<string>/Users/a b/.local/bin/perry-executor</string>"));
        assert!(text.contains("<string>run</string>"));
        assert!(text.contains("<key>RunAtLoad</key><true/>"));
        assert!(text.contains("<key>KeepAlive</key><true/>"));
        assert!(text.contains("PERRY_EXECUTOR_HOME"));
        assert!(text.contains("<key>StandardErrorPath</key>"));
    }

    #[test]
    fn plist_escapes_xml() {
        let mut s = spec(ServiceKind::Launchd);
        s.exe = "/a&b/<x>".into();
        let text = launchd_plist(&s);
        assert!(text.contains("/a&amp;b/&lt;x&gt;"));
        assert!(!text.contains("/a&b/"));
    }

    #[test]
    fn unit_restarts_and_logs() {
        let text = systemd_unit(&spec(ServiceKind::SystemdSystem));
        assert!(text.contains("ExecStart=\"/Users/a b/.local/bin/perry-executor\" run\n"));
        assert!(
            text.contains(
                "Environment=\"PERRY_EXECUTOR_HOME=/Users/a b/.config/perry-executor\"\n"
            )
        );
        assert!(text.contains("Restart=always"));
        assert!(
            text.contains("StandardOutput=append:/Users/a b/Library/Logs/gg.perry.executor.log")
        );
        assert!(text.contains("WantedBy=multi-user.target"));
        let user = systemd_unit(&spec(ServiceKind::SystemdUser));
        assert!(user.contains("WantedBy=default.target"));
    }

    #[test]
    fn unit_quotes_special_characters() {
        let mut s = spec(ServiceKind::SystemdSystem);
        s.exe = "/opt/100%/per\"ry$".into();
        let text = systemd_unit(&s);
        assert!(text.contains("ExecStart=\"/opt/100%%/per\\\"ry$$\" run"));
    }

    #[test]
    fn task_xml_has_logon_trigger_and_restart() {
        let mut s = spec(ServiceKind::Task);
        s.exe = r"C:\Users\Al & Bo\AppData\Local\Perry\bin\perry-executor.exe".into();
        s.home = r"C:\Users\Al & Bo\AppData\Roaming\perry-executor".into();
        s.log = r"C:\Users\Al & Bo\AppData\Roaming\perry-executor\executor.log".into();
        let text = task_xml(&s, r"PC\Al & Bo");
        assert!(text.contains("<LogonTrigger>"));
        assert!(text.contains("<UserId>PC\\Al &amp; Bo</UserId>"));
        assert!(text.contains("<RestartOnFailure>"));
        assert!(text.contains("<ExecutionTimeLimit>PT0S</ExecutionTimeLimit>"));
        assert!(text.contains("<Command>cmd.exe</Command>"));
        assert!(text.contains("set &quot;PERRY_EXECUTOR_HOME=C:\\Users\\Al &amp; Bo"));
        assert!(text.contains("&gt;&gt;"));
    }

    #[test]
    fn task_xml_is_utf16() {
        let bytes = utf16_le_with_bom("ab");
        assert_eq!(bytes, vec![0xFF, 0xFE, b'a', 0, b'b', 0]);
    }

    #[test]
    fn paths_by_kind() {
        let home = Path::new("/home/u");
        assert_eq!(
            service_file_path(ServiceKind::Launchd, "x", home).unwrap(),
            Path::new("/home/u/Library/LaunchAgents/x.plist")
        );
        assert_eq!(
            service_file_path(ServiceKind::SystemdUser, "x", home).unwrap(),
            Path::new("/home/u/.config/systemd/user/x.service")
        );
        assert_eq!(
            service_file_path(ServiceKind::SystemdSystem, "x", home).unwrap(),
            Path::new("/etc/systemd/system/x.service")
        );
        assert!(service_file_path(ServiceKind::Task, "x", home).is_none());
    }

    #[derive(Default)]
    struct Fake {
        calls: RefCell<Vec<String>>,
        files: RefCell<Vec<(PathBuf, Vec<u8>)>>,
        removed: RefCell<Vec<PathBuf>>,
        /// The number of `launchctl bootstrap` calls that fail before one works.
        bootstrap_failures: std::cell::Cell<u32>,
    }

    impl System for Fake {
        fn run(&self, program: &str, args: &[String]) -> std::io::Result<bool> {
            self.calls
                .borrow_mut()
                .push(format!("{program} {}", args.join(" ")));
            if args.first().map(String::as_str) == Some("bootstrap") {
                let left = self.bootstrap_failures.get();
                if left > 0 {
                    self.bootstrap_failures.set(left - 1);
                    return Ok(false);
                }
            }
            Ok(true)
        }
        fn output(&self, program: &str, args: &[String]) -> Option<String> {
            self.calls
                .borrow_mut()
                .push(format!("{program} {}", args.join(" ")));
            Some("501".into())
        }
        fn write_file(&self, path: &Path, contents: &[u8]) -> std::io::Result<()> {
            self.files
                .borrow_mut()
                .push((path.to_path_buf(), contents.to_vec()));
            Ok(())
        }
        fn remove_file(&self, path: &Path) -> std::io::Result<()> {
            self.removed.borrow_mut().push(path.to_path_buf());
            Ok(())
        }
    }

    #[test]
    fn launchd_install_replaces_and_starts() {
        let fake = Fake::default();
        let s = spec(ServiceKind::Launchd);
        install_service(&fake, &s, Path::new("/home/u"), "u").unwrap();
        let calls = fake.calls.borrow();
        assert_eq!(calls[1], "launchctl bootout gui/501/gg.perry.executor");
        // Path::join uses the separator of the host, so build the prefix the same way.
        let agents = Path::new("/home/u").join("Library/LaunchAgents");
        let prefix = format!("launchctl bootstrap gui/501 {}", agents.display());
        assert!(calls[2].starts_with(&prefix), "{}", calls[2]);
        assert_eq!(calls[3], "launchctl kickstart -k gui/501/gg.perry.executor");
        assert_eq!(fake.files.borrow().len(), 1);
    }

    #[test]
    fn launchd_install_tries_bootstrap_again_while_the_old_job_stops() {
        let fake = Fake::default();
        fake.bootstrap_failures.set(3);
        let s = spec(ServiceKind::Launchd);
        install_service(&fake, &s, Path::new("/home/u"), "u").unwrap();
        let calls = fake.calls.borrow();
        let tries = calls
            .iter()
            .filter(|c| c.starts_with("launchctl bootstrap"))
            .count();
        assert_eq!(tries, 4);
        assert_eq!(
            calls.last().unwrap(),
            "launchctl kickstart -k gui/501/gg.perry.executor"
        );
    }

    #[test]
    fn launchd_install_fails_when_bootstrap_never_works() {
        let fake = Fake::default();
        fake.bootstrap_failures.set(u32::MAX);
        let s = spec(ServiceKind::Launchd);
        assert!(install_service(&fake, &s, Path::new("/home/u"), "u").is_err());
    }

    #[test]
    fn systemd_user_install_enables_linger() {
        let fake = Fake::default();
        let s = spec(ServiceKind::SystemdUser);
        install_service(&fake, &s, Path::new("/home/u"), "u").unwrap();
        let calls = fake.calls.borrow();
        assert!(calls.contains(&"systemctl --user daemon-reload".to_owned()));
        assert!(calls.contains(&"systemctl --user enable gg.perry.executor".to_owned()));
        assert!(calls.contains(&"systemctl --user restart gg.perry.executor".to_owned()));
        assert!(calls.contains(&"loginctl enable-linger 501".to_owned()));
    }

    #[test]
    fn uninstall_removes_the_file() {
        let fake = Fake::default();
        let record = ServiceRecord {
            kind: ServiceKind::Launchd,
            name: "x".into(),
            log: "/l".into(),
        };
        uninstall_service(&fake, &record, Path::new("/home/u")).unwrap();
        assert_eq!(
            fake.removed.borrow()[0],
            Path::new("/home/u/Library/LaunchAgents/x.plist")
        );
        assert!(fake.calls.borrow().iter().any(|c| c.contains("bootout")));
    }

    #[test]
    fn record_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let record = ServiceRecord {
            kind: ServiceKind::SystemdUser,
            name: "n".into(),
            log: "/l".into(),
        };
        record.save(dir.path()).unwrap();
        assert_eq!(ServiceRecord::load(dir.path()).unwrap(), record);
    }
}
