//! `perry-executor doctor`: check the machine and print OK or a fix for each check.

use std::path::Path;
use std::time::Duration;

use crate::config::{self, Config};
use crate::enroll;
use crate::error::format_error_chain;
use crate::exec::ShellSpec;
use crate::tls::TlsOptions;
use crate::urls;

/// The result of one check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Check {
    pub name: &'static str,
    /// `Ok` has a detail, `Err` has a one-line fix.
    pub result: Result<String, String>,
    /// A note is not a failure, but the check could not decide. It prints `NOTE`.
    pub note: bool,
}

impl Check {
    fn ok(name: &'static str, detail: impl Into<String>) -> Self {
        Self {
            name,
            result: Ok(detail.into()),
            note: false,
        }
    }

    /// The check cannot tell. It does not fail, and it says what to do to find out.
    fn note(name: &'static str, text: impl Into<String>) -> Self {
        Self {
            name,
            result: Ok(text.into()),
            note: true,
        }
    }

    fn fix(name: &'static str, fix: impl Into<String>) -> Self {
        Self {
            name,
            result: Err(fix.into()),
            note: false,
        }
    }

    pub fn is_ok(&self) -> bool {
        self.result.is_ok()
    }

    /// The line that `doctor` prints.
    pub fn line(&self) -> String {
        match &self.result {
            Ok(detail) if self.note => format!("NOTE {}: {detail}", self.name),
            Ok(detail) => format!("OK   {}: {detail}", self.name),
            Err(fix) => format!("FIX  {}: {fix}", self.name),
        }
    }
}

/// The minimum git version.
pub const MIN_GIT: (u32, u32) = (2, 30);

/// Parse `2.47.1` or `2.39.5.windows.1` into major and minor.
pub fn parse_git_version(text: &str) -> Option<(u32, u32)> {
    let mut parts = text.trim().split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    Some((major, minor))
}

pub fn check_git(version: Option<&str>) -> Check {
    let Some(version) = version else {
        return Check::fix("git", "git is not installed. Install git 2.30 or later.");
    };
    match parse_git_version(version) {
        Some(v) if v >= MIN_GIT => Check::ok("git", format!("version {version}")),
        Some(_) => Check::fix(
            "git",
            format!("git {version} is too old. Install git 2.30 or later."),
        ),
        None => Check::fix("git", format!("cannot read the git version {version:?}.")),
    }
}

pub fn check_shell(shell: &ShellSpec, exists: impl Fn(&str) -> bool) -> Check {
    if exists(&shell.program) {
        Check::ok("shell", shell.program.clone())
    } else {
        Check::fix(
            "shell",
            format!(
                "the shell {} is not found. Set `shell` in config.toml (Windows) or $SHELL.",
                shell.program
            ),
        )
    }
}

/// A directory must exist (or be creatable) and accept a file.
pub fn check_dir(name: &'static str, dir: &Path) -> Check {
    if let Err(e) = std::fs::create_dir_all(dir) {
        return Check::fix(name, format!("cannot create {}: {e}", dir.display()));
    }
    let probe = dir.join(format!(".doctor-probe-{}", std::process::id()));
    let made = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe);
    match made {
        Ok(_) => {
            let _ = std::fs::remove_file(&probe);
            Check::ok(name, dir.display().to_string())
        }
        Err(e) => Check::fix(name, format!("cannot write to {}: {e}", dir.display())),
    }
}

/// The total size in bytes of the files in a directory tree. A missing directory has size 0.
/// Links are not followed.
pub fn dir_size(dir: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    entries
        .flatten()
        .map(|entry| match entry.file_type() {
            Ok(t) if t.is_dir() => dir_size(&entry.path()),
            Ok(t) if t.is_file() => entry.metadata().map(|m| m.len()).unwrap_or(0),
            _ => 0,
        })
        .sum()
}

/// A size as text, for example `1.5 GiB`.
pub fn format_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

/// The size of the warm caches. It is information: this check does not fail.
pub fn check_cache(dir: &Path) -> Check {
    let size = format_size(dir_size(dir));
    Check::ok(
        "cache",
        format!(
            "{size} in {}. `perry-executor uninstall --purge` removes it.",
            dir.display()
        ),
    )
}

pub fn check_url(url: &str) -> Check {
    match urls::http_base(url) {
        Ok(base) => Check::ok("server URL", base),
        Err(e) => Check::fix(
            "server URL",
            format!("{e}. Use https://host or http://host."),
        ),
    }
}

/// The config and the key.
pub fn check_key(dir: &Path) -> Check {
    if !config::key_path(dir).exists() {
        return Check::fix(
            "key",
            "this machine is not enrolled. Run `perry-executor install --url <server> --token <token>`.",
        );
    }
    match config::load_key(dir) {
        Ok(_) => Check::ok("key", config::key_path(dir).display().to_string()),
        Err(e) => Check::fix("key", format!("{e}. Enroll again with a new token.")),
    }
}

/// Turn a failed request text into a fix line.
pub fn classify_connection_error(error: &str, has_ca: bool) -> String {
    let lower = error.to_lowercase();
    if lower.contains("unknownissuer")
        || lower.contains("unknown issuer")
        || lower.contains("certificate")
    {
        if has_ca {
            "TLS fails with the configured CA file. Download the CA file again and restart the service."
                .to_owned()
        } else {
            "this machine does not trust the server CA. Install with --ca-url <url> or --ca-cert <file>."
                .to_owned()
        }
    } else if lower.contains("dns") || lower.contains("lookup") || lower.contains("resolve") {
        format!("the host name does not resolve. Check the server URL and the network ({error}).")
    } else {
        format!("cannot reach the server ({error}). Check the URL, the firewall and the network.")
    }
}

/// The Rust toolchains that Perry pins: `rust-toolchain.toml` (root) and `ui/rust-toolchain.toml`.
/// Keep this list in step with those files.
pub const PINNED_TOOLCHAINS: [&str; 2] = ["stable", "1.100.0"];

/// The version of Zig that `ui/` needs (it builds libghostty-vt).
pub const ZIG_VERSION_PREFIX: &str = "0.17.";

/// The oldest major version of Node.
pub const MIN_NODE_MAJOR: u32 = 20;

/// The first number of a version text such as `v22.22.2`.
pub fn parse_node_major(text: &str) -> Option<u32> {
    text.trim()
        .trim_start_matches('v')
        .split('.')
        .next()?
        .parse()
        .ok()
}

/// Does the output of `rustup toolchain list` name this toolchain? A line looks like
/// `stable-aarch64-apple-darwin (default)` or `1.100.0-x86_64-pc-windows-msvc`.
pub fn toolchain_installed(list: &str, channel: &str) -> bool {
    list.lines().any(|line| {
        let name = line.split_whitespace().next().unwrap_or("");
        name == channel
            || name
                .strip_prefix(channel)
                .is_some_and(|rest| rest.starts_with('-'))
    })
}

pub fn check_rustup(version: Option<&str>) -> Check {
    match version {
        Some(v) => Check::ok("rustup", v.trim().to_owned()),
        None => Check::fix(
            "rustup",
            "rustup is not installed. Install it from https://rustup.rs (Windows: rustup-init.exe).",
        ),
    }
}

/// `list` is the output of `rustup toolchain list`, or `None` when rustup does not run.
pub fn check_toolchains(list: Option<&str>) -> Vec<Check> {
    let Some(list) = list else {
        return vec![Check::fix(
            "toolchain",
            "`rustup toolchain list` fails. Check the rustup installation.",
        )];
    };
    PINNED_TOOLCHAINS
        .iter()
        .map(|channel| {
            if toolchain_installed(list, channel) {
                Check::ok("toolchain", format!("{channel} is installed"))
            } else {
                Check::fix(
                    "toolchain",
                    format!("run `rustup toolchain install {channel} --profile minimal`."),
                )
            }
        })
        .collect()
}

pub fn check_zig(version: Option<&str>) -> Check {
    match version.map(str::trim) {
        None => Check::fix(
            "zig",
            "Zig is missing. Run `mise install` in the checkout (https://mise.jdx.dev), or install Zig 0.17 and put it on PATH, or set ZIG (see ui/README.md).",
        ),
        Some(v) if v.starts_with(ZIG_VERSION_PREFIX) => Check::ok("zig", format!("version {v}")),
        Some(v) => Check::fix(
            "zig",
            format!("Zig {v} is the wrong version. Install Zig 0.17 (see ui/README.md)."),
        ),
    }
}

pub fn check_node(version: Option<&str>) -> Check {
    match version {
        None => Check::fix(
            "node",
            format!(
                "Node is missing. Run `mise install` in the checkout, or install Node {MIN_NODE_MAJOR} or later."
            ),
        ),
        Some(v) => match parse_node_major(v) {
            Some(major) if major >= MIN_NODE_MAJOR => Check::ok("node", v.trim().to_owned()),
            _ => Check::fix(
                "node",
                format!(
                    "Node {} is too old. Install Node {MIN_NODE_MAJOR} or later.",
                    v.trim()
                ),
            ),
        },
    }
}

/// Windows only: the scripts of Perry need bash (Git for Windows). `shell` is the program from
/// config.toml. `exists` tells whether a file is there.
pub fn check_git_bash(shell: &str, exists: impl Fn(&str) -> bool) -> Check {
    let lower = shell.to_lowercase();
    let is_bash = lower.ends_with("bash") || lower.ends_with("bash.exe");
    if is_bash && exists(shell) {
        return Check::ok("git bash", shell.to_owned());
    }
    // In a TOML literal string (single quotes), the backslashes need no escape.
    for candidate in [
        r"C:\Program Files\Git\bin\bash.exe",
        r"C:\Program Files (x86)\Git\bin\bash.exe",
    ] {
        if exists(candidate) {
            return Check::fix(
                "git bash",
                format!(
                    "set `shell = '\"{candidate}\" -lc'` in config.toml, so that commands run in Git Bash."
                ),
            );
        }
    }
    Check::fix(
        "git bash",
        r#"install Git for Windows, and set `shell = '"<path>\bin\bash.exe" -lc'` in config.toml."#,
    )
}

/// The names of the `[env]` table. Never show the values: they can hold secrets.
pub fn check_env(env: &std::collections::BTreeMap<String, String>) -> Check {
    if env.is_empty() {
        return Check::ok("env", "no [env] table in config.toml");
    }
    let keys: Vec<&str> = env.keys().map(String::as_str).collect();
    Check::ok(
        "env",
        format!("[env] sets {} (values not shown)", keys.join(", ")),
    )
}

/// The PATH that the installed service file sets. This is the configured value, not the PATH
/// of the running process.
pub fn check_service_path(dir: &Path) -> Option<Check> {
    let record = crate::service::ServiceRecord::load(dir)?;
    let name = "service PATH";
    let Some(file) = crate::install::home_dir()
        .ok()
        .and_then(|home| crate::service::service_file_path(record.kind, &record.name, &home))
    else {
        return Some(Check::ok(
            name,
            "the Scheduled Task gets the user environment at logon",
        ));
    };
    let Ok(text) = std::fs::read_to_string(&file) else {
        return Some(Check::fix(
            name,
            format!("cannot read {}. Run install again.", file.display()),
        ));
    };
    Some(
        match crate::service::path_of_service_text(record.kind, &text) {
            Some(path) => Check::ok(name, format!("{path} (from {})", file.display())),
            None => Check::ok(
                name,
                format!(
                    "{} sets no PATH; the manager default applies",
                    file.display()
                ),
            ),
        },
    )
}

/// What the checks know about mise (https://mise.jdx.dev). `mise.toml` lists the tools of Perry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MiseState {
    /// `mise` runs in the shell of the executor.
    pub available: bool,
    /// The current directory has a `mise.toml` (it is a Perry checkout).
    pub config_present: bool,
}

/// Check one tool. `direct` is the version that the shell finds on its `PATH`. `from_mise` is
/// the version of `mise exec`, which the caller asks only when mise and `mise.toml` are there.
/// `validate` turns a version into a check. A tool of mise wins, because `scripts/check-all.sh`
/// puts the tools of mise first on the `PATH`. `mise_probed` is true when the caller asked
/// `mise exec` (mise and `mise.toml` are there, and no `ZIG` overrides it). When `mise exec`
/// then fails, `check-all.sh` fails too, so a tool on the `PATH` does not make the check pass.
pub fn check_dev_tool(
    name: &'static str,
    direct: Option<&str>,
    from_mise: Option<&str>,
    mise_probed: bool,
    mise: MiseState,
    validate: impl Fn(Option<&str>) -> Check,
) -> Check {
    if let Some(version) = from_mise {
        let check = validate(Some(version));
        return match check.result {
            Ok(detail) => Check::ok(name, format!("{detail} (from mise)")),
            Err(fix) => Check::fix(name, format!("{fix} (mise.toml gives this version)")),
        };
    }
    if mise_probed {
        return Check::fix(
            name,
            format!(
                "mise.toml is here, but `mise exec` does not run {name}. Run `mise trust` and `mise install` in the checkout."
            ),
        );
    }
    if direct.is_some() {
        return validate(direct);
    }
    match (mise.available, mise.config_present) {
        // Both are here only when mise was probed, and that case returned above.
        (true, true) => validate(None),
        // The command runs outside a checkout: mise has no mise.toml to read.
        (true, false) => Check::note(
            name,
            format!(
                "{name} is not on PATH. mise is installed, but this directory has no mise.toml. Run `mise which {name}` in a Perry checkout to check."
            ),
        ),
        (false, _) => validate(None),
    }
}

/// The `pkg-config` modules of the UI build (`ui/`). Each one has an apt package in
/// [`LINUX_APT_PACKAGES`].
pub const LINUX_PKG_CONFIG_MODULES: [&str; 8] = [
    "fontconfig",
    "wayland-client",
    "xkbcommon",
    "xkbcommon-x11",
    "x11-xcb",
    "xcb",
    "alsa",
    "vulkan",
];

/// The apt packages of a Perry build machine. A test keeps this list equal to the list in
/// `scripts/dev/linux-deps.sh`, which CI and the dev image use.
pub const LINUX_APT_PACKAGES: [&str; 13] = [
    "build-essential",
    "clang",
    "cmake",
    "pkg-config",
    "xz-utils",
    "libasound2-dev",
    "libfontconfig-dev",
    "libwayland-dev",
    "libx11-xcb-dev",
    "libxcb1-dev",
    "libxkbcommon-dev",
    "libxkbcommon-x11-dev",
    "libvulkan-dev",
];

/// The command that installs the packages. It is the output of `scripts/dev/linux-deps.sh`.
pub fn linux_apt_command() -> String {
    format!(
        "sudo apt-get update && sudo apt-get install -y --no-install-recommends {}",
        LINUX_APT_PACKAGES.join(" ")
    )
}

/// The result of the probe of the C libraries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinuxProbe {
    pub pkg_config: bool,
    /// The modules for which `pkg-config --exists` fails.
    pub missing_modules: Vec<String>,
    pub clang: bool,
}

/// The `sh` script of the probe. It prints `pkg-config:yes|no`, `missing:<module>` and
/// `clang:yes|no`. It runs with `sh -c`, so the login shell of the user (for example fish) does
/// not change the syntax.
pub fn linux_probe_command() -> String {
    format!(
        "sh -c 'if command -v pkg-config >/dev/null 2>&1; then echo pkg-config:yes; \
         for m in {}; do pkg-config --exists \"$m\" || echo \"missing:$m\"; done; \
         else echo pkg-config:no; fi; \
         if command -v clang >/dev/null 2>&1; then echo clang:yes; else echo clang:no; fi'",
        LINUX_PKG_CONFIG_MODULES.join(" ")
    )
}

/// Read the output of [`linux_probe_command`]. `None` (the probe did not run) counts as
/// "nothing found".
pub fn parse_linux_probe(output: Option<&str>) -> LinuxProbe {
    let mut probe = LinuxProbe {
        pkg_config: false,
        missing_modules: Vec::new(),
        clang: false,
    };
    for line in output.unwrap_or("").lines().map(str::trim) {
        match line {
            "pkg-config:yes" => probe.pkg_config = true,
            "clang:yes" => probe.clang = true,
            _ => {
                if let Some(module) = line.strip_prefix("missing:") {
                    probe.missing_modules.push(module.to_owned());
                }
            }
        }
    }
    probe
}

/// Linux only: the C libraries of the UI build and `clang`. Without them, the `ui` steps of
/// `scripts/check-all.sh` fail in a build script. mise does not install them.
pub fn check_linux_deps(probe: &LinuxProbe) -> Check {
    let name = "linux libraries";
    let apt = linux_apt_command();
    if !probe.pkg_config {
        return Check::fix(
            name,
            format!("pkg-config is missing, so the libraries cannot be checked. Run `{apt}`."),
        );
    }
    let mut missing: Vec<String> = probe.missing_modules.clone();
    if !probe.clang {
        missing.push("clang".to_owned());
    }
    if missing.is_empty() {
        return Check::ok(
            name,
            format!(
                "{} libraries and clang found",
                LINUX_PKG_CONFIG_MODULES.len()
            ),
        );
    }
    Check::fix(
        name,
        format!("missing: {}. Run `{apt}`.", missing.join(", ")),
    )
}

/// The output of a command line that runs in the shell of the executor, like a `run_on`
/// command. A tool that a login script puts on the `PATH` is found this way. It returns `None`
/// when the command fails.
async fn shell_output(shell: &ShellSpec, command_line: &str) -> Option<String> {
    let out = tokio::process::Command::new(&shell.program)
        .args(&shell.args)
        .arg(command_line)
        .envs(shell.child_env())
        .stdin(std::process::Stdio::null())
        .output()
        .await
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    (!text.is_empty()).then_some(text)
}

/// The checks for a machine that runs the Perry checks (`scripts/check-all.sh`):
/// rustup, the pinned toolchains, Zig, Node, (Linux) the C libraries and (Windows) Git Bash.
/// The tools run in the shell of the executor, so the result is the one that `run_on` sees.
/// Zig and Node can come from mise (`mise.toml` in the current directory).
pub async fn run_dev(dir: &Path) -> Vec<Check> {
    let mut checks = Vec::new();
    let cfg = Config::load(dir).ok();
    let shell = ShellSpec::from_full_config(cfg.as_ref());
    let rustup = shell_output(&shell, "rustup --version").await;
    checks.push(check_rustup(rustup.as_deref()));
    if rustup.is_some() {
        let list = shell_output(&shell, "rustup toolchain list").await;
        checks.extend(check_toolchains(list.as_deref()));
    }
    let mise = MiseState {
        available: shell_output(&shell, "mise --version").await.is_some(),
        config_present: Path::new("mise.toml").is_file(),
    };
    let use_mise = mise.available && mise.config_present;
    // `[env].ZIG` wins over the `ZIG` of this process, as it does for a command. A ZIG that
    // you set also wins over mise (scripts/check-all.sh does the same).
    let zig_override = shell
        .child_env()
        .into_iter()
        .find(|(k, _)| k == "ZIG")
        .map(|(_, v)| v)
        .or_else(|| std::env::var("ZIG").ok());
    let zig = zig_override.clone().unwrap_or_else(|| "zig".into());
    let zig_direct = shell_output(&shell, &format!("\"{zig}\" version")).await;
    let zig_mise = if use_mise && zig_override.is_none() {
        shell_output(&shell, "mise exec -- zig version").await
    } else {
        None
    };
    checks.push(check_dev_tool(
        "zig",
        zig_direct.as_deref(),
        zig_mise.as_deref(),
        use_mise && zig_override.is_none(),
        mise,
        check_zig,
    ));
    let node_direct = shell_output(&shell, "node --version").await;
    let node_mise = if use_mise {
        shell_output(&shell, "mise exec -- node --version").await
    } else {
        None
    };
    checks.push(check_dev_tool(
        "node",
        node_direct.as_deref(),
        node_mise.as_deref(),
        use_mise,
        mise,
        check_node,
    ));
    if cfg!(target_os = "linux") {
        let output = shell_output(&shell, &linux_probe_command()).await;
        checks.push(check_linux_deps(&parse_linux_probe(output.as_deref())));
    }
    if cfg!(windows) {
        checks.push(check_git_bash(&shell.program, |p| Path::new(p).exists()));
    }
    checks
}

/// Run all checks. It does network I/O for the connection check.
pub async fn run(dir: &Path) -> Vec<Check> {
    let mut checks = Vec::new();
    let git = crate::git::git_version().await;
    checks.push(check_git(git.as_deref()));
    let cfg = Config::load(dir).ok();
    let shell = ShellSpec::from_full_config(cfg.as_ref());
    checks.push(check_shell(&shell, |p| {
        crate::caps::on_path(p) || Path::new(p).exists()
    }));
    checks.push(check_dir("data directory", dir));
    if let Some(cfg) = &cfg {
        checks.push(check_dir("checkout directory", &cfg.checkouts_dir()));
        checks.push(check_cache(&cfg.cache_root()));
    }
    checks.push(check_key(dir));
    let Some(cfg) = cfg else {
        checks.push(Check::fix(
            "config",
            "no config.toml. Run `perry-executor install --url <server> --token <token>`.",
        ));
        return checks;
    };
    checks.push(check_env(&cfg.env));
    checks.extend(check_service_path(dir));
    let url_check = check_url(&cfg.server_url);
    let url_ok = url_check.is_ok();
    checks.push(url_check);
    if !url_ok {
        return checks;
    }
    if let Some(ca) = &cfg.ca_cert {
        checks.push(match crate::tls::read_pem_certs(ca) {
            Ok(certs) => Check::ok(
                "CA file",
                format!("{} ({} certificate(s))", ca.display(), certs.len()),
            ),
            Err(e) => Check::fix("CA file", format!("{e}. Download the CA file again.")),
        });
    }
    let tls = TlsOptions {
        ca_cert: cfg.ca_cert.clone(),
        insecure: false,
    };
    let endpoint = format!(
        "{}/api/v1/version",
        urls::http_base(&cfg.server_url).unwrap_or_default()
    );
    checks.push(match enroll::http_client(&tls) {
        Err(e) => Check::fix("connection", e.to_string()),
        Ok(client) => {
            match tokio::time::timeout(Duration::from_secs(15), client.get(&endpoint).send()).await
            {
                Err(_) => Check::fix(
                    "connection",
                    "the server did not answer in 15 seconds. Check the network.",
                ),
                Ok(Err(e)) => Check::fix(
                    "connection",
                    classify_connection_error(&format_error_chain(&e), cfg.ca_cert.is_some()),
                ),
                Ok(Ok(r)) if r.status().is_success() => {
                    Check::ok("connection", format!("{endpoint} answers {}", r.status()))
                }
                Ok(Ok(r)) => Check::fix(
                    "connection",
                    format!(
                        "{endpoint} answers {}. Check that this is a Perry server.",
                        r.status()
                    ),
                ),
            }
        }
    });
    checks
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn git_versions() {
        assert_eq!(parse_git_version("2.47.1"), Some((2, 47)));
        assert_eq!(parse_git_version("2.39.5.windows.1"), Some((2, 39)));
        assert_eq!(parse_git_version("x"), None);
        assert!(check_git(Some("2.30.0")).is_ok());
        assert!(check_git(Some("2.29.9")).line().starts_with("FIX"));
        assert!(check_git(None).line().starts_with("FIX"));
        assert!(check_git(Some("garbage")).line().starts_with("FIX"));
    }

    #[test]
    fn env_check_shows_keys_and_never_values() {
        let mut env = std::collections::BTreeMap::new();
        assert!(check_env(&env).line().contains("no [env]"));
        env.insert("TOKEN".into(), "s3cret-value".into());
        env.insert("ZIG".into(), "/opt/zig".into());
        let line = check_env(&env).line();
        assert!(line.contains("TOKEN") && line.contains("ZIG"));
        assert!(!line.contains("s3cret-value") && !line.contains("/opt/zig"));
    }

    #[test]
    fn shell_check() {
        let shell = ShellSpec {
            program: "zsh".into(),
            args: vec![],
            env: Default::default(),
        };
        assert!(check_shell(&shell, |_| true).is_ok());
        assert!(!check_shell(&shell, |_| false).is_ok());
    }

    #[test]
    fn dir_check() {
        let tmp = tempfile::tempdir().unwrap();
        assert!(check_dir("data directory", &tmp.path().join("a/b")).is_ok());
        // A file in place of the directory cannot be used.
        let file = tmp.path().join("f");
        std::fs::write(&file, "x").unwrap();
        assert!(!check_dir("data directory", &file.join("sub")).is_ok());
    }

    #[test]
    fn cache_size_is_counted_and_shown() {
        let tmp = tempfile::tempdir().unwrap();
        let cache = tmp.path().join("cache");
        assert_eq!(dir_size(&cache), 0, "a missing directory is empty");
        std::fs::create_dir_all(cache.join("ws1/target")).unwrap();
        std::fs::write(cache.join("ws1/target/a"), vec![0u8; 1500]).unwrap();
        std::fs::write(cache.join("ws1/b"), vec![0u8; 548]).unwrap();
        assert_eq!(dir_size(&cache), 2048);
        assert_eq!(format_size(0), "0 B");
        assert_eq!(format_size(1023), "1023 B");
        assert_eq!(format_size(2048), "2.0 KiB");
        assert_eq!(format_size(3 * 1024 * 1024 * 1024), "3.0 GiB");
        let check = check_cache(&cache);
        assert!(check.is_ok());
        assert!(check.line().contains("2.0 KiB"), "{}", check.line());
    }

    #[test]
    fn url_check() {
        assert!(check_url("https://perry.example").is_ok());
        assert!(!check_url("perry.example").is_ok());
        assert!(!check_url("ftp://x").is_ok());
    }

    #[test]
    fn key_check() {
        let tmp = tempfile::tempdir().unwrap();
        assert!(!check_key(tmp.path()).is_ok());
        config::generate_key(tmp.path()).unwrap();
        assert!(check_key(tmp.path()).is_ok());
        std::fs::write(config::key_path(tmp.path()), "not base64!").unwrap();
        assert!(!check_key(tmp.path()).is_ok());
    }

    #[test]
    fn connection_errors_give_fixes() {
        assert!(
            classify_connection_error("invalid peer certificate: UnknownIssuer", false)
                .contains("--ca-url")
        );
        assert!(
            classify_connection_error("invalid peer certificate: UnknownIssuer", true)
                .contains("Download the CA")
        );
        assert!(
            classify_connection_error("dns error: failed to lookup", false).contains("resolve")
        );
        assert!(classify_connection_error("connection refused", false).contains("firewall"));
    }

    #[test]
    fn dev_tool_checks() {
        assert_eq!(parse_node_major("v22.22.2\n"), Some(22));
        assert_eq!(parse_node_major("x"), None);
        assert!(check_node(Some("v20.1.0")).is_ok());
        assert!(!check_node(Some("v18.9.0")).is_ok());
        assert!(!check_node(None).is_ok());
        assert!(check_zig(Some("0.17.0\n")).is_ok());
        assert!(check_zig(Some("0.16.1")).line().starts_with("FIX"));
        assert!(!check_zig(None).is_ok());
        assert!(check_rustup(Some("rustup 1.28.2")).is_ok());
        assert!(!check_rustup(None).is_ok());
    }

    #[test]
    fn toolchain_list_is_read() {
        let list = "stable-aarch64-apple-darwin (active, default)\n1.100.0-aarch64-apple-darwin\n";
        assert!(toolchain_installed(list, "stable"));
        assert!(toolchain_installed(list, "1.100.0"));
        assert!(!toolchain_installed(list, "1.100"));
        assert!(!toolchain_installed(
            "nightly-x86_64-unknown-linux-gnu",
            "stable"
        ));
        assert!(check_toolchains(Some(list)).iter().all(Check::is_ok));
        let fixes = check_toolchains(Some("stable-x86_64-pc-windows-msvc"));
        assert_eq!(fixes.iter().filter(|c| !c.is_ok()).count(), 1);
        assert!(!check_toolchains(None)[0].is_ok());
    }

    #[test]
    fn git_bash_check() {
        let bash = r"C:\Program Files\Git\bin\bash.exe";
        assert!(check_git_bash(bash, |_| true).is_ok());
        assert!(!check_git_bash("cmd", |p| p == bash).is_ok());
        assert!(
            check_git_bash("cmd", |p| p == bash)
                .line()
                .contains("config.toml")
        );
        assert!(!check_git_bash("cmd", |_| false).is_ok());
    }

    const NO_MISE: MiseState = MiseState {
        available: false,
        config_present: false,
    };
    const MISE_NO_CONFIG: MiseState = MiseState {
        available: true,
        config_present: false,
    };
    const MISE_CHECKOUT: MiseState = MiseState {
        available: true,
        config_present: true,
    };

    #[test]
    fn a_tool_of_mise_is_accepted() {
        // Not on the PATH, but `mise exec` runs it.
        let check = check_dev_tool("zig", None, Some("0.17.0"), true, MISE_CHECKOUT, check_zig);
        assert!(check.is_ok() && !check.note);
        assert!(check.line().starts_with("OK"), "{}", check.line());
        assert!(check.line().contains("from mise"));
        // The version of mise wins over an old zig on the PATH.
        let check = check_dev_tool(
            "zig",
            Some("0.16.1"),
            Some("0.17.0"),
            true,
            MISE_CHECKOUT,
            check_zig,
        );
        assert!(check.is_ok());
        // A wrong version from mise is a fix.
        let check = check_dev_tool(
            "node",
            None,
            Some("v18.1.0"),
            true,
            MISE_CHECKOUT,
            check_node,
        );
        assert!(check.line().starts_with("FIX"), "{}", check.line());
    }

    #[test]
    fn a_tool_on_the_path_works_without_mise() {
        assert!(check_dev_tool("zig", Some("0.17.0"), None, false, NO_MISE, check_zig).is_ok());
        assert!(
            check_dev_tool("zig", Some("0.17.0"), None, false, MISE_CHECKOUT, check_zig).is_ok()
        );
        let wrong = check_dev_tool("zig", Some("0.16.1"), None, false, MISE_CHECKOUT, check_zig);
        assert!(wrong.line().starts_with("FIX"));
    }

    #[test]
    fn a_missing_tool_without_mise_is_a_fix_that_names_mise() {
        let check = check_dev_tool("zig", None, None, false, NO_MISE, check_zig);
        assert!(check.line().starts_with("FIX"));
        assert!(check.line().contains("mise install"), "{}", check.line());
    }

    #[test]
    fn mise_outside_a_checkout_is_a_note_and_not_a_false_fix() {
        let check = check_dev_tool("zig", None, None, false, MISE_NO_CONFIG, check_zig);
        assert!(check.is_ok(), "a note does not fail doctor");
        assert!(check.line().starts_with("NOTE"), "{}", check.line());
        assert!(check.line().contains("mise which zig"), "{}", check.line());
    }

    #[test]
    fn a_failed_mise_probe_is_a_fix_even_when_the_path_has_the_tool() {
        // check-all.sh fails when `mise trust` or `mise install` fails, so doctor must too.
        let check = check_dev_tool("zig", Some("0.17.0"), None, true, MISE_CHECKOUT, check_zig);
        assert!(check.line().starts_with("FIX"), "{}", check.line());
        assert!(check.line().contains("mise install"));
    }

    #[test]
    fn mise_in_a_checkout_that_cannot_run_the_tool_is_a_fix() {
        let check = check_dev_tool("zig", None, None, true, MISE_CHECKOUT, check_zig);
        assert!(check.line().starts_with("FIX"), "{}", check.line());
        assert!(check.line().contains("mise install"));
        assert!(check.line().contains("mise trust"));
    }

    #[test]
    fn the_linux_probe_is_read() {
        let all = "pkg-config:yes\nclang:yes\n";
        let probe = parse_linux_probe(Some(all));
        assert!(check_linux_deps(&probe).is_ok());
        assert!(check_linux_deps(&probe).line().starts_with("OK"));

        let probe = parse_linux_probe(Some(
            "pkg-config:yes\nmissing:fontconfig\nmissing:alsa\nclang:yes\n",
        ));
        assert_eq!(probe.missing_modules, ["fontconfig", "alsa"]);
        let line = check_linux_deps(&probe).line();
        assert!(line.starts_with("FIX"), "{line}");
        assert!(line.contains("fontconfig, alsa"), "{line}");
        assert!(
            line.contains("libfontconfig-dev"),
            "the fix has the apt command: {line}"
        );

        let line = check_linux_deps(&parse_linux_probe(Some("pkg-config:yes\nclang:no\n"))).line();
        assert!(
            line.starts_with("FIX") && line.contains("missing: clang"),
            "{line}"
        );
    }

    #[test]
    fn a_missing_pkg_config_is_not_a_list_of_missing_libraries() {
        let probe = parse_linux_probe(Some("pkg-config:no\nclang:yes\n"));
        assert!(probe.missing_modules.is_empty());
        let line = check_linux_deps(&probe).line();
        assert!(
            line.starts_with("FIX") && line.contains("pkg-config is missing"),
            "{line}"
        );
        assert!(line.contains("sudo apt-get install"), "{line}");
        // A probe that did not run finds nothing.
        assert!(!check_linux_deps(&parse_linux_probe(None)).is_ok());
    }

    #[test]
    fn the_probe_command_names_all_modules() {
        let command = linux_probe_command();
        for module in LINUX_PKG_CONFIG_MODULES {
            assert!(command.contains(module), "{module}");
        }
        assert!(command.starts_with("sh -c '") && command.contains("clang"));
    }

    /// The probe script runs in a real `sh` with fake `pkg-config` and `clang` programs.
    #[cfg(unix)]
    #[test]
    fn the_probe_script_finds_missing_modules_with_fake_programs() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let write = |name: &str, body: &str| {
            let file = tmp.path().join(name);
            std::fs::write(&file, body).unwrap();
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
        };
        // pkg-config knows xcb only. clang is not there.
        write("pkg-config", "#!/bin/sh\n[ \"$2\" = xcb ]\n");
        let run = |path: &str| {
            let out = std::process::Command::new("/bin/sh")
                .arg("-c")
                .arg(linux_probe_command())
                .env("PATH", path)
                .output()
                .unwrap();
            assert!(out.status.success());
            parse_linux_probe(Some(&String::from_utf8_lossy(&out.stdout)))
        };
        let path = format!("{}:/usr/bin:/bin", tmp.path().display());
        let probe = run(&path);
        assert!(probe.pkg_config);
        assert_eq!(
            probe.missing_modules.len(),
            LINUX_PKG_CONFIG_MODULES.len() - 1
        );
        assert!(!probe.missing_modules.iter().any(|m| m == "xcb"));
        assert!(probe.missing_modules.iter().any(|m| m == "fontconfig"));
        // Without pkg-config on the PATH, the probe says so. The directory has only a link
        // to sh, because the probe command starts `sh`.
        let empty = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink("/bin/sh", empty.path().join("sh")).unwrap();
        let probe = run(&empty.path().display().to_string());
        assert!(!probe.pkg_config && probe.missing_modules.is_empty());
    }

    #[test]
    fn the_apt_list_equals_linux_deps_sh() {
        let script = include_str!("../../../scripts/dev/linux-deps.sh");
        let packages: Vec<&str> = script
            .lines()
            .skip_while(|l| l.trim() != "packages=(")
            .skip(1)
            .take_while(|l| l.trim() != ")")
            .map(str::trim)
            .collect();
        assert_eq!(packages, LINUX_APT_PACKAGES);
        assert!(linux_apt_command().contains("--no-install-recommends"));
    }

    #[test]
    fn the_zig_prefix_matches_mise_toml() {
        let toml = include_str!("../../../mise.toml");
        let zig = toml
            .lines()
            .find_map(|l| l.strip_prefix("zig = \""))
            .and_then(|l| l.strip_suffix('"'))
            .expect("mise.toml has a zig line");
        assert!(zig.starts_with(ZIG_VERSION_PREFIX), "{zig}");
        assert!(check_zig(Some(zig)).is_ok());
    }
}
