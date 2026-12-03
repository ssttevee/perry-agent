//! perry-layers: build the generated pi agent dir from the global and workspace layers.
//!
//! See `docs/design.md`, section 10. The crate does no network access and does not start pi.
//!
//! Use [`build_plan`] to make a [`Plan`] from the two layers and the secrets.
//! Use [`Plan::apply`] to write the plan to the workspace root (`/ws` in a runner).
//!
//! Output layout, relative to the root:
//!
//! ```text
//! AGENTS.md                      workspace context file (from the workspace layer)
//! .agent/settings.json           merged settings
//! .agent/AGENTS.md               global context file
//! .agent/models.json             merged file: `providers` joined by id, workspace wins
//! .agent/perry-providers.json   merged like models.json (providers that discover their models)
//! .agent/mcp.json                merged file: `mcpServers` joined by name, workspace wins
//! .agent/SYSTEM.md               workspace file, else global file
//! .agent/APPEND_SYSTEM.md        workspace file, else global file
//! .agent/auth.json               from the secrets
//! .config/global/<path>          copy of each global layer file
//! .config/workspace/<path>       copy of each workspace layer file
//! .config/.perry-layers.json     manifest of the files that Perry owns
//! ```

mod apply;
mod mcp;
mod merge;
mod models;
mod plan;

pub use apply::ApplyReport;
pub use mcp::merge_mcp;
pub use merge::merged_settings_view;
pub use models::merge_models;
pub use plan::{Layout, Plan, PlannedFile, build_plan};

use std::collections::BTreeMap;
use std::path::PathBuf;

/// Errors from the layer generator.
#[derive(Debug, thiserror::Error)]
pub enum LayerError {
    /// A layer file path is not a safe relative path.
    #[error("invalid layer path {path:?}: {reason}")]
    InvalidPath { path: String, reason: &'static str },
    /// Two layer paths conflict, for example `a` (file) and `a/b` (file).
    #[error("layer path {path:?} conflicts with {other:?}")]
    PathConflict { path: String, other: String },
    /// A settings file is not valid JSON.
    #[error("{layer} layer: invalid JSON in settings.json: {source}")]
    SettingsJson {
        layer: &'static str,
        source: serde_json::Error,
    },
    /// A settings value has the wrong type.
    #[error("{layer} layer: settings.json: {reason}")]
    SettingsShape { layer: &'static str, reason: String },
    /// An `mcp.json` file is not valid JSON.
    #[error("{layer} layer: invalid JSON in mcp.json: {source}")]
    McpJson {
        layer: &'static str,
        source: serde_json::Error,
    },
    /// An `mcp.json` file has the wrong shape.
    #[error("{layer} layer: mcp.json: {reason}")]
    McpShape { layer: &'static str, reason: String },
    /// A secret name is empty.
    #[error("secret name must not be empty")]
    EmptySecretName,
    /// The root path for the plan is not absolute.
    #[error("root path {0:?} must be absolute")]
    RootNotAbsolute(PathBuf),
    /// The destination contains a symbolic link or a wrong file type.
    #[error("unsafe destination {path:?}: {reason}")]
    UnsafeDestination { path: PathBuf, reason: &'static str },
    /// The ownership manifest is not valid.
    #[error("invalid manifest {path:?}: {reason}")]
    Manifest { path: PathBuf, reason: String },
    /// An I/O error.
    #[error("I/O error at {path:?}: {source}")]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
}

/// A set of layer files: relative path (with `/` separators) to bytes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LayerFiles {
    files: BTreeMap<String, Vec<u8>>,
}

impl LayerFiles {
    /// Make an empty file set.
    pub fn new() -> Self {
        Self::default()
    }

    /// Add a file. A second insert for the same path replaces the first.
    ///
    /// The path must be relative, use `/` separators, and have no empty, `.` or `..` parts.
    /// The path must not conflict with an existing path (file against directory).
    pub fn insert(
        &mut self,
        path: impl Into<String>,
        bytes: impl Into<Vec<u8>>,
    ) -> Result<(), LayerError> {
        let path = path.into();
        validate_rel_path(&path)?;
        for existing in self.files.keys() {
            if existing != &path
                && (is_dir_prefix(existing, &path) || is_dir_prefix(&path, existing))
            {
                return Err(LayerError::PathConflict {
                    path,
                    other: existing.clone(),
                });
            }
        }
        self.files.insert(path, bytes.into());
        Ok(())
    }

    /// Get the bytes of a file.
    pub fn get(&self, path: &str) -> Option<&[u8]> {
        self.files.get(path).map(Vec::as_slice)
    }

    /// Iterate over the files in path order.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &[u8])> {
        self.files.iter().map(|(p, b)| (p.as_str(), b.as_slice()))
    }

    /// Return true if the set has no files.
    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    /// Return true if any file is under the directory `dir`.
    pub(crate) fn has_dir(&self, dir: &str) -> bool {
        self.files.keys().any(|p| is_dir_prefix(dir, p))
    }
}

fn is_dir_prefix(dir: &str, path: &str) -> bool {
    path.len() > dir.len() && path.starts_with(dir) && path.as_bytes()[dir.len()] == b'/'
}

pub(crate) fn validate_rel_path(path: &str) -> Result<(), LayerError> {
    let bad = |reason| {
        Err(LayerError::InvalidPath {
            path: path.to_owned(),
            reason,
        })
    };
    if path.is_empty() {
        return bad("empty path");
    }
    if path.starts_with('/') {
        return bad("absolute path");
    }
    if path.contains('\\') {
        return bad("backslash in path");
    }
    if path.contains('\0') {
        return bad("NUL byte in path");
    }
    for part in path.split('/') {
        match part {
            "" => return bad("empty path part"),
            "." | ".." => return bad("'.' or '..' path part"),
            _ => {}
        }
    }
    Ok(())
}

/// Secrets for `auth.json`: provider name to API key.
///
/// A workspace secret replaces the global secret with the same provider name.
///
/// `preserved` holds entries of an existing `auth.json` that Perry does not own, for example
/// OAuth logins. The plan writes them without change. A secret with the same provider name
/// replaces a preserved entry.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Secrets {
    pub global: BTreeMap<String, String>,
    pub workspace: BTreeMap<String, String>,
    pub preserved: BTreeMap<String, serde_json::Value>,
}
