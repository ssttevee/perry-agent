//! The log of the desktop app. A release app has no console (on Windows) or no terminal
//! (when the user opens it from the Dock or a menu). So the app writes its log to
//! `desktop.log` in the data directory. When stderr is a terminal, the app also writes there.

use std::fs::{File, OpenOptions};
use std::io::{IsTerminal as _, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tracing_subscriber::fmt::MakeWriter;

/// The name of the log file in the data directory.
pub const LOG_FILE: &str = "desktop.log";

/// The size at which the app moves the log to `desktop.log.1` at start.
const MAX_LOG_BYTES: u64 = 5 * 1024 * 1024;

/// The path of the log file in `dir`.
pub fn log_path(dir: &Path) -> PathBuf {
    dir.join(LOG_FILE)
}

/// Move a log that is too big to `desktop.log.1` (it replaces an older copy). A failure
/// is not an error: the app then appends to the big file.
fn rotate(path: &Path, max_bytes: u64) {
    let too_big = std::fs::metadata(path).is_ok_and(|m| m.len() > max_bytes);
    if too_big {
        let mut old = path.as_os_str().to_owned();
        old.push(".1");
        let _ = std::fs::rename(path, old);
    }
}

/// A writer that sends each write to the log file, and to stderr when it is a terminal.
#[derive(Clone)]
struct Tee {
    file: Arc<Mutex<File>>,
    terminal: bool,
}

impl Write for Tee {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if self.terminal {
            let _ = std::io::stderr().write_all(buf);
        }
        match self.file.lock() {
            Ok(mut file) => file.write_all(buf).map(|()| buf.len()),
            Err(_) => Ok(buf.len()),
        }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        match self.file.lock() {
            Ok(mut file) => file.flush(),
            Err(_) => Ok(()),
        }
    }
}

impl<'a> MakeWriter<'a> for Tee {
    type Writer = Tee;

    fn make_writer(&'a self) -> Tee {
        self.clone()
    }
}

/// Start the log. `RUST_LOG` sets the filter. The default is `info`. If the log file cannot
/// open, the app logs to stderr only.
pub fn init(dir: &Path) {
    let filter =
        tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into());
    let path = log_path(dir);
    rotate(&path, MAX_LOG_BYTES);
    match OpenOptions::new().create(true).append(true).open(&path) {
        Ok(file) => {
            let tee = Tee {
                file: Arc::new(Mutex::new(file)),
                terminal: std::io::stderr().is_terminal(),
            };
            tracing_subscriber::fmt()
                .with_env_filter(filter)
                .with_ansi(false)
                .with_writer(tee)
                .init();
        }
        Err(e) => {
            tracing_subscriber::fmt().with_env_filter(filter).init();
            tracing::warn!("cannot open the log file {}: {e}", path.display());
        }
    }
    // A release build aborts on a panic. Write the panic to the log first.
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        tracing::error!("panic: {info}");
        previous(info);
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotate_moves_a_big_log_and_keeps_a_small_one() {
        let dir = tempdir();
        let path = log_path(&dir);
        std::fs::write(&path, vec![b'x'; 100]).unwrap();
        rotate(&path, 1000);
        assert!(path.exists(), "a small log stays");
        rotate(&path, 50);
        assert!(!path.exists(), "a big log moves");
        assert_eq!(std::fs::read(dir.join("desktop.log.1")).unwrap().len(), 100);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn tempdir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("perry-log-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }
}
