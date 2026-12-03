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
        Self::try_acquire(root)?.ok_or_else(|| {
            Error::Config(format!(
                "another perry-executor uses {}. Stop it first.",
                root.display()
            ))
        })
    }

    /// Like [`RunLock::acquire`], but wait up to `wait` for the holder to let go. A new program
    /// after an upgrade uses it: the old process can hold the lock for a moment.
    pub fn acquire_wait(root: &Path, wait: std::time::Duration) -> Result<Self> {
        let end = std::time::Instant::now() + wait;
        loop {
            if let Some(lock) = Self::try_acquire(root)? {
                return Ok(lock);
            }
            if std::time::Instant::now() >= end {
                return Self::acquire(root);
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    }

    /// Like [`RunLock::acquire`], but `None` when another process holds the lock.
    pub fn try_acquire(root: &Path) -> Result<Option<Self>> {
        std::fs::create_dir_all(root)?;
        let file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(root.join("executor.lock"))?;
        match file.try_lock() {
            Ok(()) => Ok(Some(Self { _file: file })),
            Err(std::fs::TryLockError::WouldBlock) => Ok(None),
            Err(std::fs::TryLockError::Error(e)) => Err(e.into()),
        }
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
    // Wait a short time: a child process that another thread forks gets a copy of the lock
    // file until it calls exec, so a lock that this process just let go can look held.
    let _lock = RunLock::acquire_wait(root, Duration::from_secs(2))?;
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::checkouts::{USED_MARKER, touch};
    use crate::git::CONTROL_DIR;

    fn make(root: &Path, ws: &str, session: &str, age: Duration) -> PathBuf {
        let path = root.join("checkouts").join(ws).join(session);
        std::fs::create_dir_all(&path).unwrap();
        touch(&path);
        let marker = path.join(CONTROL_DIR).join(USED_MARKER);
        let file = std::fs::File::options().write(true).open(marker).unwrap();
        file.set_modified(SystemTime::now() - age).unwrap();
        path
    }

    #[test]
    fn removes_only_old_checkouts() {
        let dir = tempfile::tempdir().unwrap();
        let day = Duration::from_secs(24 * 3600);
        let old = make(dir.path(), "w1", "old", day * 30);
        let fresh = make(dir.path(), "w1", "fresh", Duration::from_secs(5));
        let lonely = make(dir.path(), "w2", "old", day * 30);
        let list = prune(dir.path(), day * 14, false, true).unwrap();
        assert_eq!(list.len(), 2);
        assert!(old.exists(), "a dry run removes nothing");
        let list = prune(dir.path(), day * 14, false, false).unwrap();
        assert!(list.iter().all(|p| p.removed));
        assert!(!old.exists() && !lonely.exists());
        assert!(
            !lonely.parent().unwrap().exists(),
            "an empty workspace directory goes"
        );
        assert!(fresh.exists());
        prune(dir.path(), day * 14, true, false).unwrap();
        assert!(!fresh.exists());
    }

    #[test]
    fn prune_fails_while_the_executor_runs() {
        let dir = tempfile::tempdir().unwrap();
        let _lock = RunLock::acquire(dir.path()).unwrap();
        assert!(prune(dir.path(), Duration::ZERO, true, false).is_err());
        assert!(RunLock::acquire(dir.path()).is_err());
    }
}
