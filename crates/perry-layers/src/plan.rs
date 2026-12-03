//! The plan: the files that Perry owns and their content.

use crate::merge::{LayerInput, merge_settings};
use crate::{LayerError, LayerFiles, Secrets};
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Locations of the generated paths, relative to the root.
#[derive(Debug, Clone, Copy)]
pub struct Layout;

impl Layout {
    pub const AGENT_DIR: &'static str = ".agent";
    pub const GLOBAL_DIR: &'static str = ".config/global";
    pub const WORKSPACE_DIR: &'static str = ".config/workspace";
    pub const WORKSPACE_AGENTS: &'static str = "AGENTS.md";
    pub const MANIFEST: &'static str = ".config/.perry-layers.json";
}

/// Files that the workspace layer overrides over the global layer.
const SINGLE_FILES: [&str; 2] = ["SYSTEM.md", "APPEND_SYSTEM.md"];

/// One file to write.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedFile {
    pub bytes: Vec<u8>,
    /// True for a file with secrets. Perry writes it with mode `0600`.
    pub private: bool,
}

/// The files to write. Paths are relative to [`Plan::root`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    root: PathBuf,
    files: BTreeMap<String, PlannedFile>,
}

impl Plan {
    /// The absolute root directory (`/ws` in a runner).
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The planned files, keyed by path relative to the root, with `/` separators.
    pub fn files(&self) -> &BTreeMap<String, PlannedFile> {
        &self.files
    }

    /// Get the bytes of one planned file.
    pub fn get(&self, path: &str) -> Option<&[u8]> {
        self.files.get(path).map(|f| f.bytes.as_slice())
    }
}

/// Build the plan from the two layers and the secrets.
///
/// `root` must be an absolute path. The merged `settings.json` has absolute resource paths
/// under `root`. The function validates all inputs and does not touch the file system.
pub fn build_plan(
    root: &Path,
    global: &LayerFiles,
    workspace: &LayerFiles,
    secrets: &Secrets,
) -> Result<Plan, LayerError> {
    if !root.is_absolute() {
        return Err(LayerError::RootNotAbsolute(root.to_owned()));
    }
    let mut files: BTreeMap<String, PlannedFile> = BTreeMap::new();
    let mut put = |path: String, bytes: Vec<u8>, private: bool| {
        files.insert(path, PlannedFile { bytes, private });
    };

    // Copies of the layer files.
    for (dir, layer) in [
        (Layout::GLOBAL_DIR, global),
        (Layout::WORKSPACE_DIR, workspace),
    ] {
        for (path, bytes) in layer.iter() {
            put(format!("{dir}/{path}"), bytes.to_vec(), false);
        }
    }

    // Generated settings.
    let settings = merge_settings(
        &LayerInput {
            name: "global",
            dir: root.join(Layout::GLOBAL_DIR),
            files: global,
        },
        &LayerInput {
            name: "workspace",
            dir: root.join(Layout::WORKSPACE_DIR),
            files: workspace,
        },
    )?;
    put(
        format!("{}/settings.json", Layout::AGENT_DIR),
        to_json_bytes(&settings),
        false,
    );

    // mcp.json: the two files merged by server name.
    if let Some(mcp) = crate::mcp::merge_mcp(global.get("mcp.json"), workspace.get("mcp.json"))? {
        put(
            format!("{}/mcp.json", Layout::AGENT_DIR),
            to_json_bytes(&mcp),
            false,
        );
    }

    // Context files.
    if let Some(bytes) = global.get("AGENTS.md") {
        put(
            format!("{}/AGENTS.md", Layout::AGENT_DIR),
            bytes.to_vec(),
            false,
        );
    }
    if let Some(bytes) = workspace.get("AGENTS.md") {
        put(Layout::WORKSPACE_AGENTS.to_owned(), bytes.to_vec(), false);
    }

    // models.json: the `providers` of both files joined by id (WI-140).
    if let Some(bytes) =
        crate::models::merge_models(global.get("models.json"), workspace.get("models.json"))
    {
        put(format!("{}/models.json", Layout::AGENT_DIR), bytes, false);
    }

    // perry-providers.json (WI-141): the providers that discover their models. The same join as
    // for models.json. The Perry pi extension reads it.
    if let Some(bytes) = crate::models::merge_models(
        global.get("perry-providers.json"),
        workspace.get("perry-providers.json"),
    ) {
        put(
            format!("{}/perry-providers.json", Layout::AGENT_DIR),
            bytes,
            false,
        );
    }

    // Single-file items: the workspace wins.
    for name in SINGLE_FILES {
        if let Some(bytes) = workspace.get(name).or_else(|| global.get(name)) {
            put(
                format!("{}/{name}", Layout::AGENT_DIR),
                bytes.to_vec(),
                false,
            );
        }
    }

    // auth.json: preserved entries first, then global secrets, then workspace secrets.
    let mut auth = Map::new();
    for (name, value) in &secrets.preserved {
        if name.is_empty() {
            return Err(LayerError::EmptySecretName);
        }
        auth.insert(name.clone(), value.clone());
    }
    for set in [&secrets.global, &secrets.workspace] {
        for (name, key) in set {
            if name.is_empty() {
                return Err(LayerError::EmptySecretName);
            }
            auth.insert(
                name.clone(),
                serde_json::json!({ "type": "api_key", "key": key }),
            );
        }
    }
    put(
        format!("{}/auth.json", Layout::AGENT_DIR),
        to_json_bytes(&Value::Object(auth)),
        true,
    );

    Ok(Plan {
        root: root.to_owned(),
        files,
    })
}

fn to_json_bytes(value: &Value) -> Vec<u8> {
    let mut bytes = serde_json::to_vec_pretty(value).expect("a JSON value always serializes");
    bytes.push(b'\n');
    bytes
}
