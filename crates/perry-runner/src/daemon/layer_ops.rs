//! `write_layers`: apply layer file changes and build the agent dir again.
//!
//! The message carries only the changed files. The current layer state is on
//! disk, in `<root>/.config/global` and `<root>/.config/workspace`. The runner
//! reads both trees, applies the changes in memory and builds a new plan.
//!
//! The message has no secrets. The runner keeps the provider keys that it owns and all other
//! `auth.json` entries as they are.
//!
//! `sync_config` replaces both layers and the secrets in one plan.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use perry_layers::{LayerFiles, Layout, Secrets, build_plan};
use perry_protocol::ConfigScope;
use perry_protocol::runner::{GitCredential, LayerFile, RunnerSecrets};
use serde_json::Value;

use super::OpError;
use super::secret_ops;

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

/// Read `auth.json` of the agent dir. A missing file gives an empty map.
/// A file that is not a JSON object is an error. Perry does not replace it.
fn read_auth(root: &Path) -> Result<serde_json::Map<String, Value>, OpError> {
    let path = root.join(Layout::AGENT_DIR).join("auth.json");
    let bytes = match std::fs::read(&path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Default::default()),
        Err(e) => return Err(layers_error(format!("cannot read auth.json: {e}"))),
    };
    match serde_json::from_slice::<Value>(&bytes) {
        Ok(Value::Object(map)) => Ok(map),
        _ => Err(layers_error(
            "auth.json is not a JSON object, refusing to replace it",
        )),
    }
}

/// Split the entries of `auth.json`.
///
/// Perry owns the entries with a provider name in `owned`. It keeps their API keys in
/// `secrets.workspace`. All other entries (for example OAuth logins) go to `secrets.preserved`.
fn secrets_from_auth(auth: serde_json::Map<String, Value>, owned: &BTreeSet<String>) -> Secrets {
    let mut secrets = Secrets::default();
    for (name, entry) in auth {
        let key = entry.get("key").and_then(Value::as_str).map(str::to_owned);
        match key {
            Some(key) if owned.contains(&name) => {
                secrets.workspace.insert(name, key);
            }
            _ => {
                secrets.preserved.insert(name, entry);
            }
        }
    }
    secrets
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

/// Reject a layer path that the runner does not accept.
fn check_layer_path(path: &str) -> Result<(), OpError> {
    if path.rsplit('/').next() == Some("auth.json") {
        return Err(OpError::new(
            "invalid_input",
            "auth.json is generated from the secrets and is not a layer file",
        ));
    }
    Ok(())
}

/// Write the changes and build the agent dir. Run it in a blocking thread.
pub fn write_layers(root: PathBuf, files: Vec<LayerFile>) -> Result<(), OpError> {
    for f in &files {
        check_layer_path(&f.path)?;
    }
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
    let owned = secret_ops::read_owned(&root)?;
    let secrets = secrets_from_auth(read_auth(&root)?, &owned);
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

/// Replace both layers and the secrets, and build the agent dir. Run it in a blocking thread.
///
/// - `layers` is the full state. Each file needs `content`.
/// - The provider keys replace the entries that Perry owned before. Other entries stay.
/// - The git credential file is written after the agent dir.
pub fn sync_config(
    root: PathBuf,
    layers: Vec<LayerFile>,
    secrets: RunnerSecrets,
) -> Result<(), OpError> {
    let mut global = Tree::new();
    let mut workspace = Tree::new();
    for f in layers {
        check_layer_path(&f.path)?;
        let Some(content) = f.content else {
            return Err(OpError::new(
                "invalid_input",
                "a sync_config layer file needs content",
            ));
        };
        let tree = match f.scope {
            ConfigScope::Global => &mut global,
            ConfigScope::Workspace => &mut workspace,
        };
        tree.insert(f.path, content.into_bytes());
    }
    for name in secrets.provider_keys.keys() {
        secret_ops::check_provider(name)?;
    }
    for value in secrets.provider_keys.values() {
        if value.is_empty() || value.contains('\0') {
            return Err(OpError::new("invalid_input", "a provider key is not valid"));
        }
    }
    let credentials: Vec<GitCredential> = secrets.git_credentials;
    for c in &credentials {
        secret_ops::check_credential(c)?;
    }

    let old_owned = secret_ops::read_owned(&root)?;
    let mut auth = read_auth(&root)?;
    // A new name with an entry in `auth.json` that Perry does not own (for example an OAuth
    // login) is not claimed before the apply succeeds. A failed apply must not make Perry
    // delete that entry at the next sync.
    let unclaimed: BTreeSet<String> = auth
        .keys()
        .filter(|name| !old_owned.contains(*name))
        .cloned()
        .collect();
    // Remove the entries that Perry wrote before. Keep all others.
    for name in &old_owned {
        auth.remove(name);
    }
    let mut new_secrets = secrets_from_auth(auth, &BTreeSet::new());
    new_secrets.workspace = secrets.provider_keys;
    let new_owned: BTreeSet<String> = new_secrets.workspace.keys().cloned().collect();

    let plan = build_plan(
        &root,
        &to_layer_files(global)?,
        &to_layer_files(workspace)?,
        &new_secrets,
    )
    .map_err(layers_error)?;
    // Record the old owners and the safe new ones first. A failed apply keeps the owner of an
    // old key. Claim the other new names after the apply.
    let union: BTreeSet<String> = old_owned
        .union(&new_owned)
        .filter(|name| old_owned.contains(*name) || !unclaimed.contains(*name))
        .cloned()
        .collect();
    secret_ops::write_owned(&root, &union)?;
    plan.apply().map_err(layers_error)?;
    secret_ops::write_owned(&root, &new_owned)?;
    secret_ops::write_file(
        &root,
        secret_ops::GIT_CREDENTIALS,
        secret_ops::render_git_credentials(&credentials).as_bytes(),
        0o600,
    )?;
    Ok(())
}

/// The agent dir files that pi reads only when it starts: `auth.json`, `models.json` and
/// `perry-providers.json` (the Perry extension reads it at start, WI-141). A
/// change of them makes a running pi process stale (see `SessionSupervisor::config_changed`).
/// A missing `auth.json` counts as the empty one that the generator writes, so the first push
/// with no key changes nothing. Run it in a blocking thread.
pub fn startup_files(root: &Path) -> Vec<Option<Vec<u8>>> {
    let read = |name: &str| std::fs::read(root.join(Layout::AGENT_DIR).join(name)).ok();
    vec![
        Some(read("auth.json").unwrap_or_else(|| b"{}\n".to_vec())),
        read("models.json"),
        read("perry-providers.json"),
    ]
}
