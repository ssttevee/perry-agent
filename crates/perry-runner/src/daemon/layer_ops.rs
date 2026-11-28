//! `write_layers`: apply layer file changes and build the agent dir again.
//!
//! The message carries only the changed files. The current layer state is on
//! disk, in `<root>/.config/global` and `<root>/.config/workspace`. The runner
//! reads both trees, applies the changes in memory and builds a new plan.
//!
//! The message has no secrets. The runner reads the existing `auth.json` back
//! into the secrets, so a layer update does not remove the provider keys.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use perry_layers::{LayerFiles, Layout, Secrets, build_plan};
use perry_protocol::ConfigScope;
use perry_protocol::runner::LayerFile;

use super::OpError;

type Tree = BTreeMap<String, Vec<u8>>;

fn layers_error(e: impl std::fmt::Display) -> OpError {
    OpError::new("layers_failed", e.to_string())
}

/// Read all regular files under `dir`. Skip symbolic links.
fn read_tree(dir: &Path) -> std::io::Result<Tree> {
    let mut tree = Tree::new();
    if !dir.exists() {
        return Ok(tree);
    }
    let mut stack = vec![(dir.to_owned(), String::new())];
    while let Some((path, prefix)) = stack.pop() {
        for entry in std::fs::read_dir(&path)? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            let rel = if prefix.is_empty() {
                name
            } else {
                format!("{prefix}/{name}")
            };
            let meta = std::fs::symlink_metadata(entry.path())?;
            if meta.is_dir() {
                stack.push((entry.path(), rel));
            } else if meta.is_file() {
                tree.insert(rel, std::fs::read(entry.path())?);
            } else {
                tracing::warn!(path = %rel, "skipping a layer entry that is not a regular file");
            }
        }
    }
    Ok(tree)
}

/// Read `auth.json` of the agent dir into secrets. A missing file gives no secrets.
fn read_auth(root: &Path) -> Result<Secrets, OpError> {
    let path = root.join(Layout::AGENT_DIR).join("auth.json");
    let bytes = match std::fs::read(&path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Secrets::default()),
        Err(e) => return Err(layers_error(format!("cannot read auth.json: {e}"))),
    };
    let value: serde_json::Value = serde_json::from_slice(&bytes)
        .map_err(|_| layers_error("auth.json is not valid JSON, refusing to replace it"))?;
    let mut secrets = Secrets::default();
    if let Some(map) = value.as_object() {
        for (name, entry) in map {
            if let Some(key) = entry.get("key").and_then(|k| k.as_str()) {
                secrets.workspace.insert(name.clone(), key.to_owned());
            }
        }
    }
    Ok(secrets)
}

fn to_layer_files(tree: Tree) -> Result<LayerFiles, OpError> {
    let mut files = LayerFiles::new();
    for (path, bytes) in tree {
        files.insert(path, bytes).map_err(layers_error)?;
    }
    Ok(files)
}

fn apply_changes(tree: &mut Tree, changes: &[&LayerFile]) {
    // Deletes first, so that a file can turn into a directory in one message.
    for f in changes.iter().filter(|f| f.content.is_none()) {
        let dir_prefix = format!("{}/", f.path);
        tree.retain(|k, _| k != &f.path && !k.starts_with(&dir_prefix));
    }
    for f in changes {
        if let Some(content) = &f.content {
            tree.insert(f.path.clone(), content.clone().into_bytes());
        }
    }
}

/// Write the changes and build the agent dir. Run it in a blocking thread.
pub fn write_layers(root: PathBuf, files: Vec<LayerFile>) -> Result<(), OpError> {
    let global_dir = root.join(Layout::GLOBAL_DIR);
    let workspace_dir = root.join(Layout::WORKSPACE_DIR);
    let mut global = read_tree(&global_dir).map_err(layers_error)?;
    let mut workspace = read_tree(&workspace_dir).map_err(layers_error)?;
    for (scope, tree) in [
        (ConfigScope::Global, &mut global),
        (ConfigScope::Workspace, &mut workspace),
    ] {
        let changes: Vec<&LayerFile> = files.iter().filter(|f| f.scope == scope).collect();
        apply_changes(tree, &changes);
    }
    let secrets = read_auth(&root)?;
    let plan = build_plan(
        &root,
        &to_layer_files(global)?,
        &to_layer_files(workspace)?,
        &secrets,
    )
    .map_err(layers_error)?;
    plan.apply().map_err(layers_error)?;
    Ok(())
}
