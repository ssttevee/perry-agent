//! Extension discovery and extension flags (design-v4 section 6, WI-059).
//!
//! [`query`] runs the introspection script (`docker/runner/pi/introspect/introspect.mjs`) with
//! Node. The script loads the extensions as a pi session in the same `cwd` does and prints one
//! JSON result. The runner limits the run (20 s, a heap limit, the size of the output), checks
//! the result and caches it for each `cwd` ([`ExtensionCache`]).
//!
//! [`args_for_start`] makes the pi arguments for the extension flags. The flag values are in the
//! merged `settings.json` of the agent dir, under `perryExtensionFlags`. The runner passes only
//! a flag that a loaded extension registers, because pi exits with code 1 on an unknown flag.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use perry_protocol::{
    EXTENSION_FLAGS_KEY, ExtensionFlag, ExtensionInfo, ExtensionIssue, ExtensionsInfo, FlagKind,
    PackageInfo,
};
use serde::Deserialize;
use serde_json::{Map, Value};
use tokio::io::{AsyncRead, AsyncReadExt};

use crate::error::{Error, Result};
use crate::short_pi::TtlCache;

/// A cache of discovery results for each `cwd`.
pub type ExtensionCache = TtlCache<ExtensionsInfo>;

/// The default time limit of one discovery run.
pub const DISCOVERY_TIMEOUT: Duration = Duration::from_secs(20);
/// The heap limit of the Node process, in MiB.
const HEAP_LIMIT_MB: u32 = 384;
/// The largest output of the script that the runner reads, in bytes.
const MAX_OUTPUT: usize = 4 * 1024 * 1024;
/// The part of the error output that the runner keeps, in bytes.
const MAX_STDERR: usize = 16 * 1024;
/// The line before the JSON result in the output of the script.
const MARKER: &str = "@@PERRY_EXTENSIONS@@";
/// The longest text of an issue or a flag value.
const MAX_TEXT: usize = 500;
/// The longest value of a string flag, in bytes.
const MAX_FLAG_VALUE: usize = 4096;
/// How often a start repeats the discovery when a layer write races with it.
const START_ATTEMPTS: u32 = 3;

/// The long options of pi 1.7.0 itself. An extension flag with one of these names is never
/// passed (`--offline` and `--model` would change how the session runs).
const PI_OPTIONS: &[&str] = &[
    "api-key",
    "append-system-prompt",
    "approve",
    "continue",
    "exclude-tools",
    "export",
    "extension",
    "fork",
    "help",
    "list-models",
    "mode",
    "model",
    "models",
    "name",
    "no-approve",
    "no-builtin-tools",
    "no-context-files",
    "no-extensions",
    "no-mcp",
    "no-prompt-templates",
    "no-session",
    "no-skills",
    "no-themes",
    "no-tools",
    "offline",
    "print",
    "prompt-template",
    "provider",
    "resume",
    "session",
    "session-dir",
    "session-id",
    "skill",
    "system-prompt",
    "theme",
    "thinking",
    "tools",
    "tui-mode",
    "use-theme",
    "verbose",
    "version",
];

/// What discovery needs to run.
#[derive(Debug, Clone)]
pub struct Discovery {
    /// The Node program.
    pub node_bin: PathBuf,
    /// The introspection script. `None` when the image has none: discovery then fails.
    pub script: Option<PathBuf>,
    /// The pi program. The runner finds the pi package from it.
    pub pi_bin: PathBuf,
    /// The pi agent dir (`/ws/.agent`).
    pub agent_dir: PathBuf,
    /// The Perry extension (`--extension`). It shows as bundled, with no options.
    pub bundled: Option<PathBuf>,
    /// The time limit of one run.
    pub timeout: Duration,
}

fn failed(text: impl Into<String>) -> Error {
    Error::InvalidCommand(text.into())
}

fn cut(text: &str) -> String {
    match text.char_indices().nth(MAX_TEXT) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.to_owned(),
    }
}

/// Read to the end. Keep at most `limit` bytes and drop the rest, so the process never blocks
/// on a full pipe. The second value tells that bytes were dropped.
async fn read_limited(mut from: impl AsyncRead + Unpin, limit: usize) -> (Vec<u8>, bool) {
    let mut kept = Vec::new();
    let mut dropped = false;
    let mut chunk = [0u8; 8192];
    loop {
        match from.read(&mut chunk).await {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                let room = limit.saturating_sub(kept.len());
                if n > room {
                    dropped = true;
                }
                kept.extend_from_slice(&chunk[..n.min(room)]);
            }
        }
    }
    (kept, dropped)
}

#[cfg(unix)]
fn kill_group(pid: Option<u32>) {
    use nix::sys::signal::{Signal, killpg};
    use nix::unistd::Pid;
    if let Some(pid) = pid.and_then(|p| i32::try_from(p).ok()) {
        let _ = killpg(Pid::from_raw(pid), Signal::SIGKILL);
    }
}

#[cfg(not(unix))]
fn kill_group(_pid: Option<u32>) {}

/// The names of the top-level keys of the pi settings schema. An extension cannot use one of
/// them as its settings key.
fn pi_setting_keys(pi_bin: &Path) -> Vec<String> {
    let Some(dir) = crate::daemon::pi_schemas::find_package_dir(pi_bin) else {
        return Vec::new();
    };
    std::fs::read(dir.join("schemas/settings.schema.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .and_then(|schema| {
            schema
                .get("properties")
                .and_then(Value::as_object)
                .map(|props| props.keys().cloned().collect())
        })
        .unwrap_or_default()
}

/// Run the introspection script for `cwd`.
pub async fn query(discovery: &Discovery, cwd: &Path) -> Result<ExtensionsInfo> {
    let script = discovery
        .script
        .as_ref()
        .ok_or_else(|| failed("the runner image has no extension introspection script"))?;
    let pi_bin = discovery.pi_bin.clone();
    let package =
        tokio::task::spawn_blocking(move || crate::daemon::pi_schemas::find_package_dir(&pi_bin))
            .await
            .ok()
            .flatten()
            .ok_or_else(|| failed("cannot find the pi package files"))?;
    let mut cmd = tokio::process::Command::new(&discovery.node_bin);
    cmd.arg(format!("--max-old-space-size={HEAP_LIMIT_MB}"))
        .arg(script)
        .arg(&package)
        .arg(cwd)
        .arg(&discovery.agent_dir)
        .current_dir(cwd)
        .env("PI_OFFLINE", "1")
        .env("PI_CODING_AGENT_DIR", &discovery.agent_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(unix)]
    cmd.process_group(0);
    let mut child = cmd.spawn().map_err(Error::Spawn)?;
    let pid = child.id();
    let stdout = child.stdout.take().expect("piped stdout");
    let stderr = child.stderr.take().expect("piped stderr");
    let work = async {
        let ((out, cut_out), (err, _)) = tokio::join!(
            read_limited(stdout, MAX_OUTPUT),
            read_limited(stderr, MAX_STDERR)
        );
        let status = child.wait().await;
        (out, cut_out, err, status)
    };
    let Ok((out, cut_out, err, status)) = tokio::time::timeout(discovery.timeout, work).await
    else {
        kill_group(pid);
        return Err(failed(format!(
            "the extension discovery did not end in {} s",
            discovery.timeout.as_secs()
        )));
    };
    // An extension can leave a child process: end the whole group.
    kill_group(pid);
    let status = status.map_err(Error::Io)?;
    if !status.success() {
        let tail = cut(String::from_utf8_lossy(&err).trim());
        return Err(failed(format!(
            "the extension discovery failed ({status}): {tail}"
        )));
    }
    if cut_out {
        return Err(failed("the extension discovery gave too much output"));
    }
    let known = {
        let pi_bin = discovery.pi_bin.clone();
        tokio::task::spawn_blocking(move || pi_setting_keys(&pi_bin))
            .await
            .unwrap_or_default()
    };
    let mut info = parse_output(&out, &known)?;
    if let Some(path) = &discovery.bundled {
        info.extensions.push(ExtensionInfo {
            path: path.display().to_string(),
            source: "perry".to_owned(),
            scope: "user".to_owned(),
            bundled: true,
            flags: Vec::new(),
            commands: Vec::new(),
            tools: Vec::new(),
            settings: None,
        });
    }
    Ok(info)
}

#[derive(Deserialize)]
struct RawIssue {
    #[serde(default)]
    path: String,
    #[serde(default)]
    error: String,
    #[serde(default)]
    warning: String,
}

#[derive(Deserialize)]
struct RawResult {
    #[serde(default)]
    extensions: Vec<ExtensionInfo>,
    #[serde(default)]
    packages: Vec<PackageInfo>,
    #[serde(default)]
    errors: Vec<RawIssue>,
    #[serde(default)]
    warnings: Vec<RawIssue>,
}

/// Check a flag name. A flag name has letters, digits, `-` and `_`, starts with a letter or a
/// digit, and is not an option of pi itself.
pub fn valid_flag_name(name: &str) -> bool {
    let mut chars = name.chars();
    let first_ok = chars.next().is_some_and(|c| c.is_ascii_alphanumeric());
    first_ok
        && name.len() <= 64
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        && !PI_OPTIONS.contains(&name)
}

/// Read the output of the script: the text after the last marker line is one JSON object. Drop
/// what the runner does not trust (bad flag names, a settings key that pi uses).
fn parse_output(out: &[u8], pi_keys: &[String]) -> Result<ExtensionsInfo> {
    let text = String::from_utf8_lossy(out);
    let json = text
        .rsplit_once(MARKER)
        .map(|(_, rest)| rest.trim())
        .ok_or_else(|| failed("the extension discovery gave no result"))?;
    let raw: RawResult = serde_json::from_str(json)
        .map_err(|e| failed(format!("the extension discovery gave bad JSON: {e}")))?;
    let mut extensions = raw.extensions;
    for ext in &mut extensions {
        ext.flags.retain(|f| valid_flag_name(&f.name));
        ext.flags.dedup_by(|a, b| a.name == b.name);
        ext.source = cut(&ext.source);
        ext.settings = ext.settings.take().filter(|s| {
            !s.key.is_empty()
                && s.key.len() <= 128
                && s.key != EXTENSION_FLAGS_KEY
                && !pi_keys.contains(&s.key)
        });
        if ext.bundled {
            ext.flags.clear();
            ext.settings = None;
        }
    }
    let issue = |i: RawIssue, text: String| ExtensionIssue {
        path: i.path,
        message: cut(&text),
    };
    Ok(ExtensionsInfo {
        extensions,
        packages: raw.packages,
        errors: raw
            .errors
            .into_iter()
            .map(|i| {
                let t = i.error.clone();
                issue(i, t)
            })
            .collect(),
        warnings: raw
            .warnings
            .into_iter()
            .map(|i| {
                let t = i.warning.clone();
                issue(i, t)
            })
            .collect(),
    })
}

/// The discovery result for `cwd`: from the cache, or from a new run.
pub async fn cached(
    cache: &ExtensionCache,
    discovery: &Discovery,
    cwd: &Path,
) -> Result<ExtensionsInfo> {
    cache
        .get_or_query(cwd, async || query(discovery, cwd).await)
        .await
}

/// The flag values of the merged `settings.json`: the object under `perryExtensionFlags`.
/// A missing file, a bad file or a bad key gives an empty map.
pub fn flag_values_of(settings_path: &Path) -> Map<String, Value> {
    std::fs::read(settings_path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .and_then(|v| match v {
            Value::Object(mut map) => match map.remove(EXTENSION_FLAGS_KEY) {
                Some(Value::Object(flags)) => Some(flags),
                _ => None,
            },
            _ => None,
        })
        .unwrap_or_default()
}

/// The pi arguments for the flag values. A flag is passed only when an extension registers it
/// with the same type:
///
/// - A boolean flag with `true` gives `--name`. With `false` it gives nothing.
/// - A string flag with a text gives `--name=value` (one argument, so a value that starts with
///   `-` or `@` stays a value).
///
/// Anything else is not passed. The arguments go to pi without a shell.
pub fn select_flags(values: &Map<String, Value>, info: &ExtensionsInfo) -> Vec<OsString> {
    let mut registered: Vec<&ExtensionFlag> = Vec::new();
    for ext in info.extensions.iter().filter(|e| !e.bundled) {
        for flag in &ext.flags {
            if !registered.iter().any(|f| f.name == flag.name) {
                registered.push(flag);
            }
        }
    }
    let mut args = Vec::new();
    for (name, value) in values {
        if !valid_flag_name(name) {
            continue;
        }
        let Some(flag) = registered.iter().find(|f| &f.name == name) else {
            continue;
        };
        match (flag.kind, value) {
            (FlagKind::Boolean, Value::Bool(true)) => args.push(format!("--{name}").into()),
            (FlagKind::String, Value::String(text))
                if !text.is_empty() && text.len() <= MAX_FLAG_VALUE && !text.contains('\0') =>
            {
                args.push(format!("--{name}={text}").into());
            }
            _ => {}
        }
    }
    args
}

/// The extension flag arguments for a pi start in `cwd`.
///
/// With no flag value, this does not run a discovery. Else it uses the cache only when no layer
/// write happened during the run (the cache `generation` is the same before and after). If a
/// write races with the run, it tries again. An error gives a text for the session.
pub async fn args_for_start(
    cache: &ExtensionCache,
    discovery: &Discovery,
    settings_path: &Path,
    cwd: &Path,
) -> std::result::Result<Vec<OsString>, String> {
    let mut last_error = String::new();
    for _ in 0..START_ATTEMPTS {
        let generation = cache.generation();
        let values = flag_values_of(settings_path);
        if values.is_empty() {
            return Ok(Vec::new());
        }
        match cached(cache, discovery, cwd).await {
            Ok(info) if cache.generation() == generation => {
                return Ok(select_flags(&values, &info));
            }
            Ok(_) => last_error = "the config changed while the extensions loaded".to_owned(),
            Err(e) => {
                tracing::warn!(error = %e, "extension discovery failed at a pi start");
                return Err(format!(
                    "Extension flags were not passed, because the extensions could not be listed: {e}"
                ));
            }
        }
    }
    Err(format!("Extension flags were not passed: {last_error}"))
}

/// A hook for [`crate::SessionConfig::args_hook`].
pub fn args_hook(
    cache: Arc<ExtensionCache>,
    discovery: Discovery,
    settings_path: PathBuf,
) -> crate::backend::ArgsHook {
    crate::backend::ArgsHook(Arc::new(move |cwd| {
        let cache = cache.clone();
        let discovery = discovery.clone();
        let settings_path = settings_path.clone();
        Box::pin(async move { args_for_start(&cache, &discovery, &settings_path, &cwd).await })
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use perry_protocol::ExtensionItem;
    use serde_json::json;

    fn flag(name: &str, kind: FlagKind) -> ExtensionFlag {
        ExtensionFlag {
            name: name.to_owned(),
            kind,
            default: None,
            description: None,
        }
    }

    fn info_with(flags: Vec<ExtensionFlag>) -> ExtensionsInfo {
        ExtensionsInfo {
            extensions: vec![ExtensionInfo {
                path: "/p/index.ts".into(),
                source: "/p".into(),
                scope: "user".into(),
                bundled: false,
                flags,
                commands: vec![ExtensionItem {
                    name: "c".into(),
                    description: None,
                }],
                tools: vec![],
                settings: None,
            }],
            ..ExtensionsInfo::default()
        }
    }

    fn values(v: Value) -> Map<String, Value> {
        v.as_object().unwrap().clone()
    }

    #[test]
    fn flag_names_follow_the_grammar() {
        assert!(valid_flag_name("plan"));
        assert!(valid_flag_name("my_flag-2"));
        assert!(!valid_flag_name(""));
        assert!(!valid_flag_name("-x"));
        assert!(!valid_flag_name("a b"));
        assert!(!valid_flag_name("a=b"));
        assert!(!valid_flag_name("model"));
        assert!(!valid_flag_name("offline"));
        assert!(!valid_flag_name(&"a".repeat(65)));
    }

    #[test]
    fn select_passes_only_registered_flags_of_the_right_type() {
        let info = info_with(vec![
            flag("plan", FlagKind::Boolean),
            flag("quiet", FlagKind::Boolean),
            flag("label", FlagKind::String),
            flag("model", FlagKind::String),
        ]);
        let args = select_flags(
            &values(json!({
                "plan": true,
                "quiet": false,
                "label": "-x @y",
                "unknown": true,
                "model": "evil",
                "bad name": true,
            })),
            &info,
        );
        let args: Vec<_> = args
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(args, ["--label=-x @y", "--plan"]);
    }

    #[test]
    fn select_skips_type_mismatches_and_bundled_flags() {
        let mut info = info_with(vec![
            flag("plan", FlagKind::Boolean),
            flag("label", FlagKind::String),
        ]);
        info.extensions.push(ExtensionInfo {
            bundled: true,
            flags: vec![flag("own", FlagKind::Boolean)],
            ..info.extensions[0].clone()
        });
        let args = select_flags(
            &values(json!({"plan": "yes", "label": true, "own": true, "x": null})),
            &info,
        );
        assert!(args.is_empty());
    }

    #[test]
    fn parse_reads_the_last_marker_and_cleans_the_result() {
        let out = format!(
            "noise\n{MARKER}\n{}\n",
            json!({
                "extensions": [{
                    "path": "/p/index.ts", "source": "/p", "scope": "user", "bundled": false,
                    "flags": [
                        {"name": "plan", "type": "boolean"},
                        {"name": "model", "type": "string"},
                        {"name": "bad name", "type": "boolean"}],
                    "commands": [], "tools": [],
                    "settings": {"key": "packages", "schema": {}}
                }, {
                    "path": "builtin:mcp", "source": "builtin", "scope": "user",
                    "bundled": true, "flags": [{"name": "x", "type": "boolean"}],
                    "commands": [], "tools": []
                }],
                "packages": [{"source": "npm:x@1", "scope": "user", "installed": false}],
                "errors": [{"path": "/e.ts", "error": "boom"}],
                "warnings": [{"path": "/w.ts", "warning": "careful"}]
            })
        );
        let info = parse_output(out.as_bytes(), &["packages".to_owned()]).unwrap();
        let names: Vec<_> = info.extensions[0]
            .flags
            .iter()
            .map(|f| f.name.as_str())
            .collect();
        assert_eq!(names, ["plan"]);
        assert!(info.extensions[0].settings.is_none(), "pi key refused");
        assert!(
            info.extensions[1].flags.is_empty(),
            "bundled has no options"
        );
        assert_eq!(info.errors[0].message, "boom");
        assert_eq!(info.warnings[0].message, "careful");
        assert!(!info.packages[0].installed);
    }

    #[test]
    fn parse_fails_without_a_result() {
        assert!(parse_output(b"nothing", &[]).is_err());
        assert!(parse_output(format!("{MARKER}\nnot json").as_bytes(), &[]).is_err());
    }

    #[test]
    fn flag_values_read_the_object_only() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        assert!(flag_values_of(&path).is_empty());
        std::fs::write(&path, r#"{"perryExtensionFlags": {"a": true}, "x": 1}"#).unwrap();
        assert_eq!(flag_values_of(&path).len(), 1);
        std::fs::write(&path, r#"{"perryExtensionFlags": [1]}"#).unwrap();
        assert!(flag_values_of(&path).is_empty());
        std::fs::write(&path, "not json").unwrap();
        assert!(flag_values_of(&path).is_empty());
    }

    /// A layer write during a discovery run makes the start run discovery again.
    #[tokio::test]
    async fn a_write_during_the_run_makes_the_start_try_again() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let pkg = dir.path().join("pkg");
        std::fs::create_dir_all(pkg.join("bin")).unwrap();
        std::fs::create_dir_all(pkg.join("schemas")).unwrap();
        std::fs::write(pkg.join("schemas/settings.schema.json"), "{}").unwrap();
        std::fs::write(pkg.join("bin/pi"), "#!/bin/sh\n").unwrap();
        let log = dir.path().join("runs.log");
        let node = dir.path().join("node");
        std::fs::write(
            &node,
            format!(
                "#!/bin/sh\necho run >> '{}'\nsleep 0.5\nprintf '%s\\n' '{MARKER}' '{{\"extensions\": [{{\"path\": \"/p\", \"flags\": [{{\"name\": \"plan\", \"type\": \"boolean\"}}]}}], \"packages\": []}}'\n",
                log.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&node, std::fs::Permissions::from_mode(0o755)).unwrap();
        let settings = dir.path().join("settings.json");
        std::fs::write(&settings, r#"{"perryExtensionFlags": {"plan": true}}"#).unwrap();
        let discovery = Discovery {
            node_bin: node,
            script: Some(dir.path().join("introspect.mjs")),
            pi_bin: pkg.join("bin/pi"),
            agent_dir: dir.path().join("agent"),
            bundled: None,
            timeout: Duration::from_secs(10),
        };
        let cache = Arc::new(ExtensionCache::default());
        let task = {
            let (cache, discovery, settings, cwd) = (
                cache.clone(),
                discovery.clone(),
                settings.clone(),
                dir.path().to_path_buf(),
            );
            tokio::spawn(async move { args_for_start(&cache, &discovery, &settings, &cwd).await })
        };
        while !log.exists() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        // A layer write starts now: it clears the cache while the first run goes on.
        cache.clear();
        let args = task.await.unwrap().unwrap();
        assert_eq!(args, [OsString::from("--plan")]);
        let runs = std::fs::read_to_string(&log).unwrap().lines().count();
        assert_eq!(runs, 2, "the first answer was not trusted");
    }
}
