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
}
