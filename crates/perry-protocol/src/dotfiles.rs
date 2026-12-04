//! Dotfiles (`docs/design-v11.md`, section 4).
//!
//! A dotfile is a file with a path under `$HOME` of the workspace container. It has a level: the
//! instance or one workspace. This module holds the REST types, the rules for paths and
//! contents, and the error codes. The server and the runner share the rules, because the runner
//! is a separate trust boundary and checks the paths again.
//!
//! Routes (all of them need the right to manage the level; see the design):
//!
//! - `GET /config/global/dotfiles` answers [`List`](crate::rest::List) of [`Dotfile`].
//! - `GET|PUT|DELETE /config/global/dotfiles/{path}`.
//! - `GET /workspaces/{ws}/dotfiles` answers [`WorkspaceDotfiles`].
//! - `GET|PUT|DELETE /workspaces/{ws}/dotfiles/{path}`.
//!
//! A `PUT` takes [`PutDotfileRequest`] and answers [`Dotfile`]. `If-Match: <revision>` replaces a
//! known version. `If-None-Match: *` creates only. A failed condition answers 409. The response
//! has the header `x-perry-sync`: `ok` or `pending`, as for the config files.

use serde::{Deserialize, Serialize};

use crate::UserId;

/// `ApiError.code`: the path breaks a rule of [`check_path`] (HTTP 400).
pub const DOTFILE_ERROR_INVALID_PATH: &str = "invalid_path";
/// `ApiError.code`: Perry owns the path (HTTP 400).
pub const DOTFILE_ERROR_RESERVED_PATH: &str = "reserved_path";
/// `ApiError.code`: the content is larger than [`MAX_FILE_BYTES`] or not text (HTTP 400).
pub const DOTFILE_ERROR_INVALID_CONTENT: &str = "invalid_content";
/// `ApiError.code`: a level has more than [`MAX_FILES`] files (HTTP 400).
pub const DOTFILE_ERROR_TOO_MANY: &str = "too_many";
/// `ApiError.code`: a path is a file and the parent folder of another path (HTTP 400).
pub const DOTFILE_ERROR_CONFLICT: &str = "path_conflict";
/// `ApiError.code`: the `If-Match` revision is not the current one (HTTP 409).
pub const DOTFILE_ERROR_REVISION: &str = "revision_conflict";

/// The largest file, in bytes.
pub const MAX_FILE_BYTES: usize = 256 * 1024;
/// The most files of one level, and of the effective set of a workspace.
pub const MAX_FILES: usize = 100;
/// The longest path, in bytes.
pub const MAX_PATH_BYTES: usize = 256;
/// The deepest path, in parts.
pub const MAX_DEPTH: usize = 8;

/// The path that Perry merges with its default file (section 4 of the design).
pub const KNOWN_HOSTS: &str = ".ssh/known_hosts";

/// The level of a dotfile.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DotfileSource {
    Instance,
    Workspace,
}

/// One dotfile of one level.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Dotfile {
    pub path: String,
    /// The text. It is absent for an `unset` entry (an empty file has `content: ""`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    /// A workspace entry that hides the instance file of the same path.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unset: bool,
    /// Each write of a file sets a new revision. Use it in `If-Match`.
    pub revision: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_by: Option<UserId>,
    pub updated_at: String,
}

/// Body of `PUT .../dotfiles/{path}`. Give `content`, or `unset: true` (workspace level only),
/// not both and not none.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct PutDotfileRequest {
    #[serde(default)]
    pub content: Option<String>,
    #[serde(default)]
    pub unset: bool,
}

/// A file of the instance level, as a workspace sees it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InheritedDotfile {
    pub path: String,
    pub content: String,
}

/// A file of the effective set of a workspace, with its source.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EffectiveDotfile {
    pub path: String,
    pub content: String,
    pub source: DotfileSource,
}

/// Answer of `GET /workspaces/{ws}/dotfiles`. All lists are sorted by path.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct WorkspaceDotfiles {
    /// The entries of the workspace (files and `unset` entries).
    pub items: Vec<Dotfile>,
    /// The files of the instance level.
    #[serde(default)]
    pub inherited: Vec<InheritedDotfile>,
    /// The result for the workspace: what the runner writes.
    #[serde(default)]
    pub effective: Vec<EffectiveDotfile>,
}

/// One file that the server pushes to the runner (`sync_dotfiles`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DotfileEntry {
    pub path: String,
    pub content: String,
}

/// Why a path is not accepted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PathError {
    Invalid(String),
    Reserved(String),
}

impl PathError {
    /// The `ApiError.code` for this error.
    pub fn code(&self) -> &'static str {
        match self {
            Self::Invalid(_) => DOTFILE_ERROR_INVALID_PATH,
            Self::Reserved(_) => DOTFILE_ERROR_RESERVED_PATH,
        }
    }

    pub fn message(&self) -> &str {
        match self {
            Self::Invalid(m) | Self::Reserved(m) => m,
        }
    }
}

impl std::fmt::Display for PathError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.message())
    }
}

/// Names that Windows treats as devices, with or without an extension.
const WINDOWS_DEVICES: &[&str] = &[
    "con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8",
    "com9", "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
];

/// Paths (and the folders below them) that Perry owns. They are not dotfiles. The comparison
/// ignores ASCII case, because a file system can fold case.
///
/// - `.config/git-credentials` and `.config/gh`: the credential file and `GH_CONFIG_DIR`
///   (`docs/design.md`, section on secrets).
/// - `.perry`: the folder of Perry itself.
const RESERVED_TREES: &[&str] = &[".config/git-credentials", ".config/gh", ".perry"];

/// Check a path. The path is relative to `$HOME`, uses `/`, and has at most [`MAX_DEPTH`] parts.
/// No part is empty, `.` or `..`. No part has a `\`, a `:`, a control character, a trailing dot
/// or a trailing space, or the name of a Windows device. Perry's own paths are refused.
pub fn check_path(path: &str) -> Result<(), PathError> {
    let bad = |m: &str| Err(PathError::Invalid(m.to_owned()));
    if path.is_empty() {
        return bad("the path is empty");
    }
    if path.len() > MAX_PATH_BYTES {
        return Err(PathError::Invalid(format!(
            "the path is longer than {MAX_PATH_BYTES} bytes"
        )));
    }
    if path.starts_with('/') {
        return bad("the path must be relative to the home folder");
    }
    let parts: Vec<&str> = path.split('/').collect();
    if parts.len() > MAX_DEPTH {
        return Err(PathError::Invalid(format!(
            "the path has more than {MAX_DEPTH} parts"
        )));
    }
    for part in &parts {
        if part.is_empty() || *part == "." || *part == ".." {
            return bad("a part of the path is empty, `.` or `..`");
        }
        if part.chars().any(|c| c.is_control() || c == '\\' || c == ':') {
            return bad("a part of the path has a control character, `\\` or `:`");
        }
        if part.ends_with('.') || part.ends_with(' ') {
            return bad("a part of the path must not end with a dot or a space");
        }
        let stem = part.split('.').next().unwrap_or(part).to_ascii_lowercase();
        if WINDOWS_DEVICES.contains(&stem.as_str()) {
            return bad("a part of the path is the name of a Windows device");
        }
        if part.ends_with(".perry-tmp") {
            return bad("a file name must not end with .perry-tmp");
        }
    }
    let lower = path.to_ascii_lowercase();
    for tree in RESERVED_TREES {
        if lower == *tree || lower.starts_with(&format!("{tree}/")) {
            return Err(PathError::Reserved(format!("Perry owns `{tree}`")));
        }
    }
    Ok(())
}

/// Check the content: at most [`MAX_FILE_BYTES`] and no NUL character.
pub fn check_content(content: &str) -> Result<(), String> {
    if content.len() > MAX_FILE_BYTES {
        return Err(format!("the file is larger than {MAX_FILE_BYTES} bytes"));
    }
    if content.contains('\0') {
        return Err("the file has a NUL character".to_owned());
    }
    Ok(())
}

/// Check a set of paths together: at most [`MAX_FILES`], no path that is a file and the folder
/// of another path, and no two paths that differ only in ASCII case (macOS and Windows fold
/// case). Returns the first problem as text.
pub fn check_set<'a>(paths: impl IntoIterator<Item = &'a str>) -> Result<(), String> {
    let mut lower: Vec<String> = paths.into_iter().map(str::to_ascii_lowercase).collect();
    if lower.len() > MAX_FILES {
        return Err(format!("there are more than {MAX_FILES} files"));
    }
    lower.sort();
    for pair in lower.windows(2) {
        if pair[0] == pair[1] {
            return Err(format!("`{}` is in the set two times", pair[0]));
        }
        if pair[1].starts_with(&format!("{}/", pair[0])) {
            return Err(format!(
                "`{}` is a file and the folder of `{}`",
                pair[0], pair[1]
            ));
        }
    }
    Ok(())
}

/// True when a path gets the mode 0600: all files under `.ssh/`.
pub fn is_private_path(path: &str) -> bool {
    path.to_ascii_lowercase().starts_with(".ssh/")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn good_paths_pass() {
        for p in [
            ".gitconfig",
            ".ssh/config",
            ".config/gh2/config.yml",
            ".ssh/known_hosts",
            "a/b/c",
        ] {
            assert_eq!(check_path(p), Ok(()), "{p}");
        }
    }

    #[test]
    fn escapes_and_odd_paths_are_refused() {
        for p in [
            "",
            "/etc/passwd",
            "../x",
            "a/../x",
            "a/./b",
            "a//b",
            "a/",
            "a\\b",
            "C:/x",
            "a:b",
            "x\0y",
            "a\nb",
            "dir/file.",
            "dir/file ",
            "con",
            "a/NUL.txt",
            "a/b/c/d/e/f/g/h/i",
            "x.perry-tmp",
        ] {
            assert!(
                matches!(check_path(p), Err(PathError::Invalid(_))),
                "{p:?} must be invalid"
            );
        }
        assert!(check_path(&"a".repeat(MAX_PATH_BYTES + 1)).is_err());
    }

    #[test]
    fn the_paths_of_perry_are_reserved_with_any_case() {
        for p in [
            ".config/git-credentials",
            ".config/gh",
            ".config/gh/hosts.yml",
            ".Config/GH/config.yml",
            ".perry/dotfiles.json",
            ".PERRY",
        ] {
            assert!(
                matches!(check_path(p), Err(PathError::Reserved(_))),
                "{p:?} must be reserved"
            );
        }
        assert_eq!(check_path(".config/ghost"), Ok(()));
        assert_eq!(check_path(".perryx"), Ok(()));
    }

    #[test]
    fn content_rules() {
        assert!(check_content("").is_ok());
        assert!(check_content(&"a".repeat(MAX_FILE_BYTES)).is_ok());
        assert!(check_content(&"a".repeat(MAX_FILE_BYTES + 1)).is_err());
        assert!(check_content("a\0b").is_err());
    }

    #[test]
    fn a_set_has_no_file_that_is_a_folder_and_no_case_twins() {
        assert!(check_set([".a", ".ssh/config"]).is_ok());
        assert!(check_set([".ssh", ".ssh/config"]).is_err());
        assert!(check_set([".A", ".a"]).is_err());
        assert!(check_set(["x/y", "X/Z"]).is_ok());
        let many: Vec<String> = (0..=MAX_FILES).map(|i| format!("f{i}")).collect();
        assert!(check_set(many.iter().map(String::as_str)).is_err());
    }

    #[test]
    fn only_the_ssh_folder_is_private() {
        assert!(is_private_path(".ssh/config"));
        assert!(is_private_path(".SSH/config"));
        assert!(!is_private_path(".sshrc"));
        assert!(!is_private_path(".gitconfig"));
    }

    #[test]
    fn json_shapes() {
        let f = Dotfile {
            path: ".a".into(),
            content: None,
            unset: true,
            revision: 3,
            updated_by: None,
            updated_at: "t".into(),
        };
        let v = serde_json::to_value(&f).unwrap();
        assert_eq!(
            v,
            serde_json::json!({"path": ".a", "unset": true, "revision": 3, "updated_at": "t"})
        );
        let empty = Dotfile {
            content: Some(String::new()),
            unset: false,
            ..f
        };
        let v = serde_json::to_value(&empty).unwrap();
        assert_eq!(v["content"], "");
        assert!(v.get("unset").is_none());
        let req: PutDotfileRequest = serde_json::from_str(r#"{"unset":true}"#).unwrap();
        assert!(req.unset && req.content.is_none());
    }
}
