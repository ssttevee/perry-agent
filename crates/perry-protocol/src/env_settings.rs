//! Environment settings (`docs/design-v9.md`, section 11.5). Shared by WI-149 (server) and
//! WI-150 (clients). This file holds only the REST types of these routes:
//!
//! - `GET /config/global/env` answers [`GlobalEnv`]. `PUT` takes [`PutGlobalEnv`] and answers
//!   [`GlobalEnv`].
//! - `GET /workspaces/{ws}/env` answers [`WorkspaceEnv`]. `PUT` takes [`PutWorkspaceEnv`] and
//!   answers [`WorkspaceEnv`].
//!
//! A `PUT` with an old `revision` answers 409.

use serde::{Deserialize, Serialize};

/// `ApiError.code` (HTTP 400): the name does not match `^[A-Za-z_][A-Za-z0-9_]{0,127}$`.
pub const ENV_ERROR_INVALID_NAME: &str = "invalid_name";
/// `ApiError.code` (HTTP 400): Perry owns the name, or the name breaks the runner.
pub const ENV_ERROR_RESERVED_NAME: &str = "reserved_name";
/// `ApiError.code` (HTTP 400): a value has more than 4 KiB.
pub const ENV_ERROR_VALUE_TOO_LONG: &str = "value_too_long";
/// `ApiError.code` (HTTP 400): a level has more than 200 variables.
pub const ENV_ERROR_TOO_MANY: &str = "too_many";

/// One variable of the instance level.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnvVar {
    pub name: String,
    pub value: String,
}

/// One variable of a workspace level. `unset` removes the instance variable of the same name
/// for this workspace. Then `value` is absent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceEnvVar {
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

/// One variable of the effective environment of a workspace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EffectiveEnvVar {
    pub name: String,
    pub value: String,
    pub source: EnvSource,
}

/// Answer of `GET` and `PUT /config/global/env`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GlobalEnv {
    pub items: Vec<EnvVar>,
    pub revision: u64,
}

/// Body of `PUT /config/global/env`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PutGlobalEnv {
    pub items: Vec<EnvVar>,
    pub revision: u64,
}

/// Answer of `GET` and `PUT /workspaces/{ws}/env`. `inherited` is the instance list after
/// the replacement of `{WORKSPACE}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceEnv {
    pub items: Vec<WorkspaceEnvVar>,
    #[serde(default)]
    pub inherited: Vec<EnvVar>,
    #[serde(default)]
    pub effective: Vec<EffectiveEnvVar>,
    pub revision: u64,
}

/// Body of `PUT /workspaces/{ws}/env`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PutWorkspaceEnv {
    pub items: Vec<WorkspaceEnvVar>,
    pub revision: u64,
}
