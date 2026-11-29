//! Types of the extension discovery (design-v4 section 6, WI-059).
//!
//! The runner loads the pi extensions of a workspace with the pi SDK and describes them. The
//! same [`ExtensionsInfo`] is the content of the runner message `extensions_result` and the
//! body of `GET /workspaces/{ws}/extensions`.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The key in the layer `settings.json` that holds the flag values: a map from the flag name to
/// `true`, `false` or a text. pi ignores the key.
pub const EXTENSION_FLAGS_KEY: &str = "perryExtensionFlags";

/// The type of an extension flag.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FlagKind {
    Boolean,
    String,
}

/// One CLI flag that an extension registers (`pi.registerFlag`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExtensionFlag {
    pub name: String,
    #[serde(rename = "type")]
    pub kind: FlagKind,
    /// A boolean or a text, as the extension declares it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// A command or a tool of an extension.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExtensionItem {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// The Perry settings convention of an extension (`package.json` > `perry.settings`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExtensionSettings {
    /// The key in `settings.json` that holds the values of the extension.
    pub key: String,
    /// The JSON Schema from the file that the package names.
    pub schema: Value,
}

/// One loaded extension.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExtensionInfo {
    /// The path of the extension file, or `builtin:<name>`.
    pub path: String,
    /// The package source (`npm:`, `git:` or a path) or `local`, `builtin`, `perry`.
    #[serde(default)]
    pub source: String,
    /// `user`, `project` or `temporary`.
    #[serde(default)]
    pub scope: String,
    /// The extension is part of the runner image. It has no options.
    #[serde(default)]
    pub bundled: bool,
    #[serde(default)]
    pub flags: Vec<ExtensionFlag>,
    #[serde(default)]
    pub commands: Vec<ExtensionItem>,
    #[serde(default)]
    pub tools: Vec<ExtensionItem>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settings: Option<ExtensionSettings>,
}

/// A package from the `packages` setting.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackageInfo {
    pub source: String,
    #[serde(default)]
    pub scope: String,
    pub installed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
}

/// A load error or a warning of one extension.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExtensionIssue {
    pub path: String,
    pub message: String,
}

/// The result of the discovery.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ExtensionsInfo {
    pub extensions: Vec<ExtensionInfo>,
    pub packages: Vec<PackageInfo>,
    #[serde(default)]
    pub errors: Vec<ExtensionIssue>,
    #[serde(default)]
    pub warnings: Vec<ExtensionIssue>,
}
