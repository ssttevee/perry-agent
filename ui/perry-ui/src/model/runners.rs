//! Runners (executors) for the views: names, icons, label forms and access text (WI-091).
//! These functions do not use GPUI.

use perry_protocol::executor::{ExecutorInfo, ExecutorLabels, ExecutorStatus, REPORTED_LABEL_KEYS};
use perry_protocol::{Workspace, WorkspaceId};

/// The icon of an OS: a laptop for macOS, a monitor for Windows and a server for the rest.
pub fn os_icon(os: &str) -> &'static str {
    match os {
        "macos" => "laptop",
        "windows" => "monitor",
        _ => "server",
    }
}

/// The display name of an OS value.
pub fn os_name(os: &str) -> String {
    match os {
        "macos" => "macOS".to_owned(),
        "linux" => "Linux".to_owned(),
        "windows" => "Windows".to_owned(),
        other => other.to_owned(),
    }
}

/// The OS of an executor, from its labels.
pub fn executor_os(executor: &ExecutorInfo) -> &str {
    executor.labels.get("os").map_or("", String::as_str)
}

/// `os/arch`, for example `macos/aarch64`. Empty before the first connection.
pub fn os_arch(executor: &ExecutorInfo) -> String {
    match (executor.labels.get("os"), executor.labels.get("arch")) {
        (Some(os), Some(arch)) => format!("{os}/{arch}"),
        (Some(os), None) => os.clone(),
        _ => String::new(),
    }
}

pub fn is_online(executor: &ExecutorInfo) -> bool {
    executor.status == ExecutorStatus::Online && executor.revoked_at.is_none()
}

/// The executors that a "Terminal on <runner>" entry can use: the online ones, by name.
pub fn online_sorted(executors: &[ExecutorInfo]) -> Vec<ExecutorInfo> {
    let mut list: Vec<_> = executors.iter().filter(|e| is_online(e)).cloned().collect();
    list.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    list
}

/// The labels that a user can edit, as `(key, value)` rows. The reported labels are not here.
pub fn user_label_rows(executor: &ExecutorInfo) -> Vec<(String, String)> {
    executor
        .user_labels
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}

/// Make the label map from the rows of the form. An empty row (no key and no value) is
/// skipped. A key must not be empty, hold `=` or `,`, repeat, or be a reported key.
pub fn labels_from_rows(rows: &[(String, String)]) -> Result<ExecutorLabels, String> {
    let mut labels = ExecutorLabels::new();
    for (key, value) in rows {
        let (key, value) = (key.trim(), value.trim());
        if key.is_empty() && value.is_empty() {
            continue;
        }
        if key.is_empty() {
            return Err("A label needs a key.".to_owned());
        }
        if key.contains(['=', ',']) || value.contains(',') {
            return Err(format!(
                "The label \"{key}\" must not have \"=\" in the key or \",\" in the key or value."
            ));
        }
        if REPORTED_LABEL_KEYS.contains(&key) {
            return Err(format!(
                "The key \"{key}\" is reported by the runner. Use another key."
            ));
        }
        if labels.insert(key.to_owned(), value.to_owned()).is_some() {
            return Err(format!("The label key \"{key}\" is used twice."));
        }
    }
    Ok(labels)
}

/// The name of a runner must not be empty.
pub fn check_name(name: &str) -> Result<String, String> {
    let name = name.trim();
    if name.is_empty() {
        Err("Enter a name for the runner.".to_owned())
    } else if name.chars().count() > 64 {
        Err("The name has at most 64 characters.".to_owned())
    } else {
        Ok(name.to_owned())
    }
}

/// A text for the access of a runner: "All workspaces" or the names.
pub fn access_text(workspaces: &Option<Vec<WorkspaceId>>, all: &[Workspace]) -> String {
    match workspaces {
        None => "All workspaces".to_owned(),
        Some(ids) if ids.is_empty() => "No workspace".to_owned(),
        Some(ids) => ids
            .iter()
            .map(|id| {
                all.iter()
                    .find(|w| w.id == *id)
                    .map_or_else(|| "unknown workspace".to_owned(), |w| w.name.clone())
            })
            .collect::<Vec<_>>()
            .join(", "),
    }
}

/// The text of the 409 for an offline runner.
pub fn offline_text(name: &str) -> String {
    format!("The runner \"{name}\" is offline. Start perry-executor on it and try again.")
}

// ---- the `run_on` tool row ----

/// What a `run_on` tool row shows (design-v6 sections 5.1 and 7). The arguments come from the
/// call. The result is read defensively from the text and the `details` of the result: when
/// the text has no known header, the whole text is the output.
#[derive(Debug, Clone, PartialEq)]
pub struct RunOn {
    /// The `target` argument: a runner name or a label selector such as `os=macos`.
    pub target: String,
    pub command: String,
    pub timeout_s: Option<u64>,
    pub sync_back: bool,
    pub include: Vec<String>,
    pub exclude: Vec<String>,
    /// The result, when the call has one.
    pub result: Option<RunOnResult>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct RunOnResult {
    /// The runner that ran the command, when the result says it (a selector picks one).
    pub target: Option<String>,
    pub exit_code: Option<i32>,
    /// The duration as text, for example `12.3s`.
    pub duration: Option<String>,
    /// The output of the command, without the header lines.
    pub output: String,
}

impl RunOn {
    /// The runner name to show: the runner of the result, else the target.
    pub fn runner(&self) -> &str {
        self.result
            .as_ref()
            .and_then(|r| r.target.as_deref())
            .unwrap_or(&self.target)
    }

    /// The OS that the target asks for, from a selector such as `os=macos`.
    pub fn selector_os(&self) -> Option<&str> {
        perry_protocol::executor::parse_selector(&self.target)?
            .into_iter()
            .find(|(k, _)| *k == "os")
            .map(|(_, v)| v)
    }
}

fn strings(value: Option<&serde_json::Value>) -> Vec<String> {
    value
        .and_then(serde_json::Value::as_array)
        .map(|list| {
            list.iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

/// Read a `run_on` call. `None` when the arguments lack `target` or `command` as text: the
/// row then falls back to the normal tool row. `details` is the `details` of the result.
pub fn run_on_info(
    args: &serde_json::Value,
    details: Option<&serde_json::Value>,
    output: &str,
    has_result: bool,
) -> Option<RunOn> {
    let target = args.get("target")?.as_str()?.to_owned();
    let command = args.get("command")?.as_str()?.to_owned();
    let result = has_result.then(|| parse_run_on_result(output, details));
    Some(RunOn {
        target,
        command,
        timeout_s: args.get("timeout_s").and_then(serde_json::Value::as_u64),
        sync_back: args
            .get("sync_back")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false),
        include: strings(args.get("include")),
        exclude: strings(args.get("exclude")),
        result,
    })
}

/// Read the result text. A header of `key: value` lines may come first. The keys (any case)
/// are `target` (or `runner`), `exit code` (`exit`, `exit_code`) and `duration`. An `output:`
/// line or a blank line ends the header. The output is the rest. A text without a known key
/// is all output. The `details` (`target`, `exit_code`, `duration_ms`) win over the text.
pub fn parse_run_on_result(text: &str, details: Option<&serde_json::Value>) -> RunOnResult {
    let mut result = RunOnResult::default();
    let mut rest = text;
    let mut header = Vec::new();
    loop {
        let (line, tail) = rest.split_once('\n').unwrap_or((rest, ""));
        let trimmed = line.trim();
        if trimmed.eq_ignore_ascii_case("output:") || trimmed.eq_ignore_ascii_case("output") {
            rest = tail;
            break;
        }
        if trimmed.is_empty() && !header.is_empty() {
            rest = tail;
            break;
        }
        let Some((key, value)) = trimmed.split_once(':') else {
            header.clear();
            break;
        };
        let key = key.trim().to_ascii_lowercase().replace(['_', '-'], " ");
        let known = matches!(
            key.as_str(),
            "target" | "runner" | "exit code" | "exit" | "duration"
        );
        if !known {
            header.clear();
            break;
        }
        header.push((key, value.trim().to_owned()));
        if tail.is_empty() {
            rest = "";
            break;
        }
        rest = tail;
    }
    if header.is_empty() {
        rest = text;
    }
    for (key, value) in header {
        match key.as_str() {
            "target" | "runner" => result.target = Some(value),
            "exit code" | "exit" => {
                result.exit_code = value.split_whitespace().next().and_then(|v| v.parse().ok());
            }
            "duration" => result.duration = Some(value),
            _ => {}
        }
    }
    if let Some(details) = details {
        if let Some(t) = details.get("target").and_then(serde_json::Value::as_str) {
            result.target = Some(t.to_owned());
        }
        if let Some(c) = details
            .get("exit_code")
            .and_then(serde_json::Value::as_i64)
            .and_then(|c| i32::try_from(c).ok())
        {
            result.exit_code = Some(c);
        }
        if let Some(ms) = details
            .get("duration_ms")
            .and_then(serde_json::Value::as_u64)
        {
            result.duration = Some(format_duration_ms(ms));
        }
    }
    result.output = rest.trim_end_matches('\n').to_owned();
    result
}

/// `850 ms`, `12.3 s` or `2 min 5 s`.
pub fn format_duration_ms(ms: u64) -> String {
    if ms < 1000 {
        format!("{ms} ms")
    } else if ms < 60_000 {
        format!("{:.1} s", ms as f64 / 1000.0)
    } else {
        format!("{} min {} s", ms / 60_000, (ms % 60_000) / 1000)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(items: &[(&str, &str)]) -> Vec<(String, String)> {
        items
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect()
    }

    #[test]
    fn labels_are_checked() {
        let ok = labels_from_rows(&rows(&[("team", " ci "), ("", ""), ("gpu", "")])).unwrap();
        assert_eq!(ok["team"], "ci");
        assert_eq!(ok["gpu"], "");
        assert!(labels_from_rows(&rows(&[("", "x")])).is_err());
        assert!(labels_from_rows(&rows(&[("os", "x")])).is_err());
        assert!(labels_from_rows(&rows(&[("a=b", "x")])).is_err());
        assert!(labels_from_rows(&rows(&[("a", "x,y")])).is_err());
        assert!(labels_from_rows(&rows(&[("a", "1"), ("a", "2")])).is_err());
    }

    #[test]
    fn os_values_have_icons_and_names() {
        assert_eq!(os_icon("macos"), "laptop");
        assert_eq!(os_icon("linux"), "server");
        assert_eq!(os_icon("windows"), "monitor");
        assert_eq!(os_icon("plan9"), "server");
        assert_eq!(os_name("macos"), "macOS");
        assert_eq!(os_name("plan9"), "plan9");
    }

    #[test]
    fn a_name_is_trimmed_and_limited() {
        assert_eq!(check_name("  mac  ").unwrap(), "mac");
        assert!(check_name("   ").is_err());
        assert!(check_name(&"x".repeat(65)).is_err());
    }

    #[test]
    fn a_run_on_call_needs_a_target_and_a_command() {
        use serde_json::json;
        let args = json!({"target": "os=macos", "command": "uname -a", "timeout_s": 30,
                          "sync_back": true, "include": [".env"], "exclude": 5});
        let info = run_on_info(&args, None, "", false).unwrap();
        assert_eq!(info.selector_os(), Some("macos"));
        assert_eq!(info.timeout_s, Some(30));
        assert!(info.sync_back);
        assert_eq!(info.include, [".env"]);
        assert!(info.exclude.is_empty());
        assert!(info.result.is_none());
        assert!(run_on_info(&json!({"command": "x"}), None, "", false).is_none());
        assert!(run_on_info(&json!({"target": "a", "command": 1}), None, "", false).is_none());
        assert!(run_on_info(&json!("text"), None, "", false).is_none());
    }

    #[test]
    fn the_result_header_is_read_and_the_rest_is_output() {
        let text =
            "Target: mac-mini\nExit code: 2\nDuration: 12.3s\nOutput:\nline 1\nExit code: 9\n";
        let r = parse_run_on_result(text, None);
        assert_eq!(r.target.as_deref(), Some("mac-mini"));
        assert_eq!(r.exit_code, Some(2));
        assert_eq!(r.duration.as_deref(), Some("12.3s"));
        assert_eq!(r.output, "line 1\nExit code: 9");
        // A blank line ends the header too.
        let r = parse_run_on_result("exit: 0 (ok)\n\nhello", None);
        assert_eq!(r.exit_code, Some(0));
        assert_eq!(r.output, "hello");
    }

    #[test]
    fn a_result_without_a_known_header_is_all_output() {
        let text = "error: something broke\nsecond line";
        let r = parse_run_on_result(text, None);
        assert_eq!(
            r,
            RunOnResult {
                output: text.to_owned(),
                ..Default::default()
            }
        );
        let r = parse_run_on_result("", None);
        assert_eq!(r.output, "");
        assert_eq!(r.exit_code, None);
    }

    #[test]
    fn the_details_win_over_the_text() {
        use serde_json::json;
        let details = json!({"target": "linux-box", "exit_code": 1, "duration_ms": 90500});
        let r = parse_run_on_result("Target: x\nExit code: 0\nOutput:\nboom", Some(&details));
        assert_eq!(r.target.as_deref(), Some("linux-box"));
        assert_eq!(r.exit_code, Some(1));
        assert_eq!(r.duration.as_deref(), Some("1 min 30 s"));
        assert_eq!(r.output, "boom");
        assert_eq!(format_duration_ms(850), "850 ms");
        assert_eq!(format_duration_ms(12_300), "12.3 s");
    }
}
