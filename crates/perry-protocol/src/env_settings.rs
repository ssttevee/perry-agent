//! Environment settings (`docs/design-v9.md`, section 11).
//!
//! Perry has environment variable settings at two levels: the instance and the workspace. This
//! module holds the REST types of the routes, the rules for names and values, and the error
//! codes. The server and the clients share it.
//!
//! - `GET /config/global/env` answers [`GlobalEnv`]. `PUT /config/global/env` takes
//!   [`PutGlobalEnv`] and answers [`GlobalEnv`].
//! - `GET /workspaces/{ws}/env` answers [`WorkspaceEnv`]. `PUT /workspaces/{ws}/env` takes
//!   [`PutWorkspaceEnv`] and answers [`WorkspaceEnv`].
//! - Each level has its own `revision`. A change of the instance level does not change the
//!   `revision` of a workspace. A `PUT` with an old revision answers 409.
//! - The response of a `PUT` has the header `x-perry-sync`: `ok` or `pending`, as for the config
//!   files.
//!
//! The values are not secrets. Keys and tokens belong on the Secrets page.

use serde::{Deserialize, Serialize};

/// `ApiError.code`: the name does not match [`check_name`] (HTTP 400).
pub const ENV_ERROR_INVALID_NAME: &str = "invalid_name";
/// `ApiError.code`: Perry owns the name or the name breaks the runner (HTTP 400).
pub const ENV_ERROR_RESERVED_NAME: &str = "reserved_name";
/// `ApiError.code`: a value is longer than [`MAX_VALUE_BYTES`] (HTTP 400).
pub const ENV_ERROR_VALUE_TOO_LONG: &str = "value_too_long";
/// `ApiError.code`: a level has more than [`MAX_VARIABLES`] variables (HTTP 400).
pub const ENV_ERROR_TOO_MANY: &str = "too_many";
/// `ApiError.code`: the `revision` of a `PUT` is not the current one (HTTP 409).
pub const ENV_ERROR_REVISION: &str = "revision_conflict";

/// The longest value, in bytes.
pub const MAX_VALUE_BYTES: usize = 4096;
/// The most variables of one level.
pub const MAX_VARIABLES: usize = 200;
/// The longest name, in bytes.
pub const MAX_NAME_BYTES: usize = 128;

/// The token that the server replaces with the ID of the workspace.
pub const WORKSPACE_TOKEN: &str = "{WORKSPACE}";
/// The text that gives the literal [`WORKSPACE_TOKEN`].
pub const WORKSPACE_TOKEN_ESCAPE: &str = "{{WORKSPACE}}";

/// The names that Perry owns or that break the runner, besides the prefixes `PERRY_` and `PI_`.
pub const RESERVED_NAMES: &[&str] = &["PATH", "HOME", "USER", "SHELL", "PWD"];

/// Why a name is not accepted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NameError {
    /// The name does not match `^[A-Za-z_][A-Za-z0-9_]{0,127}$`.
    Invalid,
    /// Perry owns the name or the name breaks the runner.
    Reserved,
}

impl NameError {
    /// The `ApiError.code` for this error.
    pub fn code(self) -> &'static str {
        match self {
            Self::Invalid => ENV_ERROR_INVALID_NAME,
            Self::Reserved => ENV_ERROR_RESERVED_NAME,
        }
    }
}

/// True when the name is one that Perry never lets a setting change: `PERRY_*`, `PI_*`, `PATH`,
/// `HOME`, `USER`, `SHELL` and `PWD`. The check is case-sensitive.
pub fn is_reserved(name: &str) -> bool {
    name.starts_with("PERRY_") || name.starts_with("PI_") || RESERVED_NAMES.contains(&name)
}

/// Check a name against the rules of section 11.1.
pub fn check_name(name: &str) -> Result<(), NameError> {
    let mut bytes = name.bytes();
    let first_ok = bytes
        .next()
        .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_');
    if !first_ok
        || name.len() > MAX_NAME_BYTES
        || !bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
    {
        return Err(NameError::Invalid);
    }
    if is_reserved(name) {
        return Err(NameError::Reserved);
    }
    Ok(())
}

/// One variable with a value. The instance level and the lists of the result use it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnvVar {
    pub name: String,
    pub value: String,
}

/// One own row of a workspace: a value, or `unset` to remove the instance variable.
///
/// With `unset: true`, `value` is absent. With `unset: false`, `value` is required.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceEnvItem {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    #[serde(default)]
    pub unset: bool,
}

/// Where the value of an effective variable comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EnvSource {
    Instance,
    Workspace,
}

/// One variable of the effective environment, with its source.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EffectiveEnvVar {
    pub name: String,
    pub value: String,
    pub source: EnvSource,
}

/// The instance level. Answer of `GET` and `PUT /config/global/env`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GlobalEnv {
    /// Sorted by name.
    pub items: Vec<EnvVar>,
    pub revision: u64,
}

/// Body of `PUT /config/global/env`. `items` replaces the list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PutGlobalEnv {
    pub items: Vec<EnvVar>,
    /// The `revision` that the client read. A different current revision gives 409.
    pub revision: u64,
}

/// One workspace. Answer of `GET` and `PUT /workspaces/{ws}/env`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceEnv {
    /// The own rows of the workspace, sorted by name.
    pub items: Vec<WorkspaceEnvItem>,
    /// The instance list after `{WORKSPACE}` is replaced, sorted by name.
    pub inherited: Vec<EnvVar>,
    /// The result for this workspace, sorted by name. `${NAME}` is not expanded yet.
    pub effective: Vec<EffectiveEnvVar>,
    /// The revision of the own list of this workspace.
    pub revision: u64,
}

/// Body of `PUT /workspaces/{ws}/env`. `items` replaces the own list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PutWorkspaceEnv {
    pub items: Vec<WorkspaceEnvItem>,
    pub revision: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert_eq!(check_name("XDG_CACHE_HOME"), Ok(()));
        assert_eq!(check_name("_x1"), Ok(()));
        assert_eq!(check_name(""), Err(NameError::Invalid));
        assert_eq!(check_name("1A"), Err(NameError::Invalid));
        assert_eq!(check_name("A-B"), Err(NameError::Invalid));
        assert_eq!(check_name(&"A".repeat(128)), Ok(()));
        assert_eq!(check_name(&"A".repeat(129)), Err(NameError::Invalid));
        for reserved in [
            "PERRY_CACHE_DIR",
            "PI_OFFLINE",
            "PATH",
            "HOME",
            "USER",
            "SHELL",
            "PWD",
        ] {
            assert_eq!(check_name(reserved), Err(NameError::Reserved), "{reserved}");
        }
        assert_eq!(check_name("PERRY"), Ok(()));
        assert_eq!(check_name("PIE"), Ok(()));
    }

    #[test]
    fn a_workspace_item_reads_without_unset() {
        let item: WorkspaceEnvItem = serde_json::from_str(r#"{"name":"A","value":"1"}"#).unwrap();
        assert!(!item.unset);
        let json = serde_json::to_string(&WorkspaceEnvItem {
            name: "A".into(),
            value: None,
            unset: true,
        })
        .unwrap();
        assert_eq!(json, r#"{"name":"A","unset":true}"#);
    }
}
