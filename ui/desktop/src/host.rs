//! The native parts of the host: the system browser and the sign-in flow.

use futures::FutureExt as _;
use futures::future::LocalBoxFuture;
use perry_client_core::auth::{BrowserOpener, SystemBrowser};
use perry_client_core::{ClientStore, ServerId, SqliteCache};
use perry_ui::model::local_settings::LocalSettingsBackend;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

/// How long the app waits for the user to finish the sign-in in the browser.
const SIGN_IN_TIMEOUT: Duration = Duration::from_secs(300);

pub struct DesktopHost {
    /// The client cache. The local settings are a table in it.
    pub cache: Arc<SqliteCache>,
}

impl perry_ui::Host for DesktopHost {
    fn sign_in(
        &self,
        store: ClientStore,
        server: ServerId,
    ) -> LocalBoxFuture<'static, perry_client_core::Result<()>> {
        async move { store.sign_in(server, &SystemBrowser, SIGN_IN_TIMEOUT).await }.boxed_local()
    }

    fn local_settings(&self) -> Rc<dyn LocalSettingsBackend> {
        Rc::new(crate::settings::CacheSettings(self.cache.clone()))
    }

    fn utc_offset_minutes(&self, at_ms: f64) -> i32 {
        use chrono::TimeZone;
        chrono::Local
            .timestamp_millis_opt(at_ms as i64)
            .single()
            .map_or(0, |t| t.offset().local_minus_utc() / 60)
    }

    fn save_file(&self, file_name: &str, _mime: &str, bytes: Vec<u8>) -> Result<String, String> {
        let dir = downloads_dir();
        std::fs::create_dir_all(&dir).map_err(|e| format!("cannot make {}: {e}", dir.display()))?;
        let path = free_path(&dir, file_name);
        std::fs::write(&path, bytes)
            .map_err(|e| format!("cannot write {}: {e}", path.display()))?;
        Ok(format!("Saved to {}", path.display()))
    }

    fn open_url(&self, url: &str) {
        if let Err(e) = SystemBrowser.open(url) {
            tracing::warn!("cannot open the browser: {e}");
        }
    }
}

/// The Downloads folder of the user. Without a home folder it is the temp folder.
fn downloads_dir() -> std::path::PathBuf {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map_or_else(std::env::temp_dir, |home| {
            std::path::PathBuf::from(home).join("Downloads")
        })
}

/// A path in `dir` for `file_name` that does not exist yet: `name.html`, `name (1).html`, ...
fn free_path(dir: &std::path::Path, file_name: &str) -> std::path::PathBuf {
    let path = dir.join(file_name);
    if !path.exists() {
        return path;
    }
    let (stem, ext) = match file_name.rsplit_once('.') {
        Some((stem, ext)) => (stem, format!(".{ext}")),
        None => (file_name, String::new()),
    };
    (1..)
        .map(|n| dir.join(format!("{stem} ({n}){ext}")))
        .find(|p| !p.exists())
        .expect("an endless range has a free name")
}

#[cfg(test)]
mod tests {
    use super::free_path;

    #[test]
    fn a_taken_name_gets_a_number() {
        let dir = std::env::temp_dir().join(format!("perry-free-path-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(free_path(&dir, "a.html"), dir.join("a.html"));
        std::fs::write(dir.join("a.html"), b"x").unwrap();
        assert_eq!(free_path(&dir, "a.html"), dir.join("a (1).html"));
        std::fs::write(dir.join("a (1).html"), b"x").unwrap();
        assert_eq!(free_path(&dir, "a.html"), dir.join("a (2).html"));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
