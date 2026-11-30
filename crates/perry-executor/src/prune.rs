//! `perry-executor prune` and the run lock.

use std::fs::File;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use crate::checkouts::last_used;
use crate::error::{Error, Result};

/// The lock of a root directory. `run` holds it. `prune` fails while it is held.
#[derive(Debug)]
pub struct RunLock {
    _file: File,
}

impl RunLock {
    pub fn acquire(root: &Path) -> Result<Self> {
        std::fs::create_dir_all(root)?;
        let file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(root.join("executor.lock"))?;
        file.try_lock().map_err(|_| {
            Error::Config(format!(
                "another perry-executor uses {}. Stop it first.",
                root.display()
            ))
        })?;
        Ok(Self { _file: file })
    }
}

/// What `prune` did to one checkout.
#[derive(Debug, PartialEq, Eq)]
pub struct Pruned {
    pub path: PathBuf,
    pub removed: bool,
}

/// Remove the checkouts that nobody used for `older_than` (all of them when `all`). Also
/// remove old files in transit. With `dry_run`, remove nothing.
pub fn prune(root: &Path, older_than: Duration, all: bool, dry_run: bool) -> Result<Vec<Pruned>> {
    let _lock = RunLock::acquire(root)?;
    let now = SystemTime::now();
    let mut result = Vec::new();
    let checkouts = root.join("checkouts");
    if let Ok(workspaces) = std::fs::read_dir(&checkouts) {
        for ws in workspaces.flatten().filter(|e| e.path().is_dir()) {
            for session in std::fs::read_dir(ws.path())?.flatten() {
                let path = session.path();
                if !path.is_dir() {
                    continue;
                }
                let old = last_used(&path)
                    .and_then(|t| now.duration_since(t).ok())
                    .is_none_or(|age| age >= older_than);
                if all || old {
                    if !dry_run {
                        std::fs::remove_dir_all(&path)?;
                    }
                    result.push(Pruned {
                        path,
                        removed: !dry_run,
                    });
                }
            }
            if !dry_run {
                // Fails when the directory is not empty. That is fine.
                let _ = std::fs::remove_dir(ws.path());
            }
        }
    }
    let tmp = root.join("tmp");
    if !dry_run && tmp.is_dir() {
        let _ = std::fs::remove_dir_all(&tmp);
    }
    Ok(result)
}
