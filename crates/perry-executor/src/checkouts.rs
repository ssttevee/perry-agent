//! The checkouts of an executor: `<root>/checkouts/<workspace id>/<session id>/`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use perry_protocol::{SessionId, WorkspaceId};
use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard};

use crate::git::CONTROL_DIR;

/// A file in the control directory that records the last use. `prune` reads its time.
pub const USED_MARKER: &str = "used";

type LockMap = HashMap<(WorkspaceId, SessionId), Arc<AsyncMutex<()>>>;

#[derive(Debug)]
pub struct Checkouts {
    dir: PathBuf,
    locks: Mutex<LockMap>,
}

impl Checkouts {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self {
            dir: dir.into(),
            locks: Mutex::new(HashMap::new()),
        }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// The path of a checkout. The ids are UUIDs, so the path stays inside the root.
    pub fn path(&self, ws: WorkspaceId, session: SessionId) -> PathBuf {
        self.dir.join(ws.to_string()).join(session.to_string())
    }

    /// Does the checkout exist (does it have a repository)?
    pub fn exists(&self, ws: WorkspaceId, session: SessionId) -> bool {
        self.path(ws, session).join(".git").join("HEAD").exists()
    }

    /// Wait for the lock of a checkout. One exec at a time runs in a checkout.
    pub async fn lock(&self, ws: WorkspaceId, session: SessionId) -> OwnedMutexGuard<()> {
        let lock = {
            let mut locks = self.locks.lock().expect("lock map");
            Arc::clone(locks.entry((ws, session)).or_default())
        };
        lock.lock_owned().await
    }

    /// Record a use of the checkout (for `prune`).
    pub fn touch(&self, ws: WorkspaceId, session: SessionId) {
        touch(&self.path(ws, session));
    }

    /// Remove the checkout. A missing checkout is a success. The caller holds the lock.
    pub fn remove(&self, ws: WorkspaceId, session: SessionId) -> std::io::Result<()> {
        let path = self.path(ws, session);
        match std::fs::remove_dir_all(&path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        // Remove the workspace directory when it is empty.
        if let Some(parent) = path.parent() {
            let _ = std::fs::remove_dir(parent);
        }
        self.locks.lock().expect("lock map").remove(&(ws, session));
        Ok(())
    }
}

/// Set the use marker of a checkout to now.
pub fn touch(checkout: &Path) {
    let dir = checkout.join(CONTROL_DIR);
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    if let Ok(file) = std::fs::File::create(dir.join(USED_MARKER)) {
        let _ = file.set_modified(std::time::SystemTime::now());
    }
}

/// The time of the last use: the marker, else the directory itself.
pub fn last_used(checkout: &Path) -> Option<std::time::SystemTime> {
    let marker = checkout.join(CONTROL_DIR).join(USED_MARKER);
    std::fs::metadata(marker)
        .or_else(|_| std::fs::metadata(checkout))
        .and_then(|m| m.modified())
        .ok()
}
