//! Apply a plan to a directory.

use crate::plan::{Layout, Plan};
use crate::{LayerError, validate_rel_path};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

/// The result of [`Plan::apply`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ApplyReport {
    /// Paths written, relative to the root.
    pub written: Vec<String>,
    /// Stale paths that Perry removed, relative to the root.
    pub removed: Vec<String>,
}

fn io_err(path: &Path) -> impl FnOnce(std::io::Error) -> LayerError + '_ {
    move |source| LayerError::Io {
        path: path.to_owned(),
        source,
    }
}

impl Plan {
    /// Write the plan under the root.
    ///
    /// - Perry writes each file with a temporary file and a rename.
    /// - Perry removes the files that an earlier apply wrote and the plan no longer has.
    ///   A manifest (`.config/.perry-layers.json`) records these files.
    /// - Perry never removes a file that is not in the manifest (for example `trust.json`).
    /// - Perry refuses to follow a symbolic link in any path that it writes.
    ///
    /// The manifest first lists the old and new files together, so a failed apply that you
    /// repeat still cleans up. Apply again after an error.
    pub fn apply(&self) -> Result<ApplyReport, LayerError> {
        let root = self.root();
        let manifest_path = root.join(Layout::MANIFEST);
        let old = read_manifest(&manifest_path)?;
        let new: BTreeSet<String> = self.files().keys().cloned().collect();

        // Check every destination before the first write.
        for path in self.files().keys() {
            check_dest(root, path)?;
        }
        for path in old.difference(&new) {
            check_dest(root, path)?;
        }

        let union: BTreeSet<String> = old.union(&new).cloned().collect();
        write_manifest(root, &union)?;

        let mut report = ApplyReport::default();
        for (path, file) in self.files() {
            write_file(root, path, &file.bytes, file.private)?;
            report.written.push(path.clone());
        }
        for path in old.difference(&new) {
            let full = root.join(path);
            match fs::remove_file(&full) {
                Ok(()) => report.removed.push(path.clone()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(io_err(&full)(e)),
            }
            prune_empty_dirs(root, &full);
        }
        write_manifest(root, &new)?;
        Ok(report)
    }
}

fn read_manifest(path: &Path) -> Result<BTreeSet<String>, LayerError> {
    let bad = |reason: String| LayerError::Manifest {
        path: path.to_owned(),
        reason,
    };
    let bytes = match fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(BTreeSet::new()),
        Err(e) => return Err(io_err(path)(e)),
    };
    let value: Value = serde_json::from_slice(&bytes).map_err(|e| bad(e.to_string()))?;
    let list = value
        .get("files")
        .and_then(Value::as_array)
        .ok_or_else(|| bad("missing `files` array".to_owned()))?;
    let mut set = BTreeSet::new();
    for item in list {
        let s = item
            .as_str()
            .ok_or_else(|| bad("`files` entries must be strings".to_owned()))?;
        // A changed manifest must not make Perry remove files outside its area.
        validate_rel_path(s).map_err(|e| bad(e.to_string()))?;
        set.insert(s.to_owned());
    }
    Ok(set)
}

fn write_manifest(
    root: &Path,
    files: &BTreeSet<String>,
) -> Result<(), LayerError> {
    let value = json!({ "version": 1, "files": files });
    let mut bytes = serde_json::to_vec_pretty(&value).expect("a JSON value always serializes");
    bytes.push(b'\n');
    let rel = Layout::MANIFEST;
    check_dest(root, rel)?;
    write_file(root, rel, &bytes, false)
}

/// Check that no existing part of the path is a symbolic link, and that the target is
/// not a directory.
fn check_dest(root: &Path, rel: &str) -> Result<(), LayerError> {
    let mut cur = root.to_owned();
    let parts: Vec<&str> = rel.split('/').collect();
    for (i, part) in parts.iter().enumerate() {
        cur.push(part);
        match fs::symlink_metadata(&cur) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(LayerError::UnsafeDestination {
                        path: cur,
                        reason: "symbolic link",
                    });
                }
                let last = i + 1 == parts.len();
                if last && !meta.is_file() {
                    return Err(LayerError::UnsafeDestination {
                        path: cur,
                        reason: "not a regular file",
                    });
                }
                if !last && !meta.is_dir() {
                    return Err(LayerError::UnsafeDestination {
                        path: cur,
                        reason: "not a directory",
                    });
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(io_err(&cur)(e)),
        }
    }
    Ok(())
}

fn write_file(root: &Path, rel: &str, bytes: &[u8], private: bool) -> Result<(), LayerError> {
    let dest: PathBuf = root.join(rel);
    let parent = dest.parent().expect("a planned path has a parent");
    fs::create_dir_all(parent).map_err(io_err(parent))?;
    let name = dest
        .file_name()
        .expect("a planned path has a name")
        .to_string_lossy();
    let tmp = parent.join(format!(".{name}.perry-tmp"));
    let result = (|| {
        let mut opts = fs::OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(if private { 0o600 } else { 0o644 });
        }
        let mut f = opts.open(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        #[cfg(unix)]
        if private {
            use std::os::unix::fs::PermissionsExt;
            f.set_permissions(fs::Permissions::from_mode(0o600))?;
        }
        fs::rename(&tmp, &dest)
    })();
    if let Err(e) = result {
        let _ = fs::remove_file(&tmp);
        return Err(io_err(&dest)(e));
    }
    Ok(())
}

/// Remove empty parent directories of a removed file, up to but not including the root.
fn prune_empty_dirs(root: &Path, removed: &Path) {
    let mut dir = removed.parent();
    while let Some(d) = dir {
        if d == root || !d.starts_with(root) || fs::remove_dir(d).is_err() {
            break;
        }
        dir = d.parent();
    }
}
