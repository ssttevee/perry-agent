//! Merge rules for `settings.json`.

use crate::{LayerError, LayerFiles};
use serde_json::{Map, Value};
use std::path::{Component, Path, PathBuf};

/// Settings keys that hold lists of resources.
pub(crate) const RESOURCE_KEYS: [&str; 5] =
    ["extensions", "skills", "prompts", "themes", "packages"];

/// Resource keys whose conventional layer directory is added when it has files.
const AUTO_DIR_KEYS: [&str; 4] = ["extensions", "skills", "prompts", "themes"];

/// One input layer for the settings merge.
pub(crate) struct LayerInput<'a> {
    pub name: &'static str,
    /// Absolute directory of the layer copy (for example `/ws/.config/global`).
    pub dir: PathBuf,
    pub files: &'a LayerFiles,
}

/// Parse the `settings.json` of a layer. A missing file gives an empty object.
fn parse_settings(layer: &LayerInput) -> Result<Map<String, Value>, LayerError> {
    let Some(bytes) = layer.files.get("settings.json") else {
        return Ok(Map::new());
    };
    let value: Value =
        serde_json::from_slice(bytes).map_err(|source| LayerError::SettingsJson {
            layer: layer.name,
            source,
        })?;
    match value {
        Value::Object(map) => Ok(map),
        _ => Err(LayerError::SettingsShape {
            layer: layer.name,
            reason: "top-level value must be an object".to_owned(),
        }),
    }
}

/// Deep merge: objects merge by key. Any other value in `over` replaces the value in `base`.
pub(crate) fn deep_merge(base: &mut Map<String, Value>, over: Map<String, Value>) {
    for (key, value) in over {
        match (base.get_mut(&key), value) {
            (Some(Value::Object(b)), Value::Object(o)) => deep_merge(b, o),
            (_, value) => {
                base.insert(key, value);
            }
        }
    }
}

/// Build the merged settings: workspace over global, resource arrays joined.
pub(crate) fn merge_settings(
    global: &LayerInput,
    workspace: &LayerInput,
) -> Result<Value, LayerError> {
    let mut g = parse_settings(global)?;
    let mut w = parse_settings(workspace)?;

    // Resolve the resource arrays per layer before the deep merge.
    let mut resources: Vec<(&str, Vec<Value>)> = Vec::new();
    for key in RESOURCE_KEYS {
        let mut list = Vec::new();
        for (layer, settings) in [(global, &mut g), (workspace, &mut w)] {
            let explicit = settings.remove(key);
            list.extend(layer_resources(layer, key, explicit)?);
        }
        dedup(&mut list);
        resources.push((key, list));
    }

    deep_merge(&mut g, w);
    for (key, list) in resources {
        if !list.is_empty() {
            g.insert(key.to_owned(), Value::Array(list));
        }
    }
    g.insert(
        "defaultProjectTrust".to_owned(),
        Value::String("always".to_owned()),
    );
    Ok(Value::Object(g))
}

/// Resource entries of one layer for one key, with absolute paths.
fn layer_resources(
    layer: &LayerInput,
    key: &str,
    explicit: Option<Value>,
) -> Result<Vec<Value>, LayerError> {
    let shape = |reason: String| LayerError::SettingsShape {
        layer: layer.name,
        reason,
    };
    let mut out = Vec::new();
    // The conventional directory comes first, so explicit entries can follow.
    if AUTO_DIR_KEYS.contains(&key) && layer.files.has_dir(key) {
        out.push(Value::String(path_string(&layer.dir.join(key))));
    }
    match explicit {
        None => {}
        Some(Value::Array(items)) => {
            for item in items {
                match item {
                    Value::String(s) => out.push(Value::String(absolutize(&layer.dir, &s))),
                    Value::Object(mut obj) if key == "packages" => {
                        match obj.get("source") {
                            Some(Value::String(s)) => {
                                let abs = absolutize(&layer.dir, s);
                                obj.insert("source".to_owned(), Value::String(abs));
                            }
                            _ => {
                                return Err(shape(
                                    "a `packages` object needs a string `source`".to_owned(),
                                ));
                            }
                        }
                        out.push(Value::Object(obj));
                    }
                    _ => {
                        return Err(shape(format!(
                            "`{key}` entries must be strings{}",
                            if key == "packages" {
                                " or objects with `source`"
                            } else {
                                ""
                            }
                        )));
                    }
                }
            }
        }
        Some(_) => return Err(shape(format!("`{key}` must be an array"))),
    }
    Ok(out)
}

fn dedup(list: &mut Vec<Value>) {
    let mut seen: Vec<Value> = Vec::new();
    list.retain(|v| {
        if seen.contains(v) {
            false
        } else {
            seen.push(v.clone());
            true
        }
    });
}

fn path_string(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

/// Make a local relative resource path absolute against the layer directory.
///
/// These entries stay unchanged: absolute paths, `~` paths, package sources with a scheme
/// (`npm:`, `git:`, `builtin:`, `https://`, ...), and pattern entries (a leading `!`, `+` or
/// `-`, or glob characters).
fn absolutize(dir: &Path, entry: &str) -> String {
    if !is_local_relative(entry) {
        return entry.to_owned();
    }
    path_string(&normalize(&dir.join(entry)))
}

fn is_local_relative(entry: &str) -> bool {
    if entry.is_empty()
        || entry.starts_with(['/', '~', '!', '+', '-'])
        || entry.contains(['*', '?', '[', '{'])
        || entry.contains("://")
        || entry.starts_with("git@")
        || entry.starts_with("git+")
    {
        return false;
    }
    // A `scheme:` prefix, such as `npm:` or `builtin:`. A Windows drive is not a case here.
    match entry.split_once(':') {
        Some((scheme, _)) => {
            !(scheme
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '+'))
        }
        None => true,
    }
}

/// Remove `.` and `..` parts without file system access.
fn normalize(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Show the merged settings of two settings objects, as the generator makes them.
///
/// The result is what `build_plan` writes to `.agent/settings.json` when the layers have no
/// other files: resource lists are joined (relative paths made absolute against
/// `<root>/.config/global` and `<root>/.config/workspace`), the workspace wins for other
/// keys, and `defaultProjectTrust` is `"always"`. `None` means the layer has no
/// `settings.json`. A client uses it to show effective values.
pub fn merged_settings_view(
    root: &Path,
    global: Option<&[u8]>,
    workspace: Option<&[u8]>,
) -> Result<Value, LayerError> {
    let layer = |bytes: Option<&[u8]>| -> Result<LayerFiles, LayerError> {
        let mut files = LayerFiles::new();
        if let Some(bytes) = bytes {
            files.insert("settings.json", bytes.to_vec())?;
        }
        Ok(files)
    };
    let (g, w) = (layer(global)?, layer(workspace)?);
    merge_settings(
        &LayerInput {
            name: "global",
            dir: root.join(crate::Layout::GLOBAL_DIR),
            files: &g,
        },
        &LayerInput {
            name: "workspace",
            dir: root.join(crate::Layout::WORKSPACE_DIR),
            files: &w,
        },
    )
}
