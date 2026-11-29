//! Read the HTML export of a session (design-v4 section 7.1).
//!
//! Pi writes the file (`export_html` with the path that the server gives). The runner only
//! reads `<ws_root>/.perry/exports/<session id>.html`. The name has no user input: it is a
//! session id.

use std::path::{Path, PathBuf};

use perry_protocol::SessionId;

use super::OpError;

/// The largest export that the runner sends over the WebSocket.
pub const MAX_EXPORT_BYTES: u64 = 8 * 1024 * 1024;

/// The path of the export file of a session.
pub fn path_of(ws_root: &Path, session_id: SessionId) -> PathBuf {
    ws_root
        .join(".perry")
        .join("exports")
        .join(format!("{session_id}.html"))
}

/// Is `path` a symbolic link? A missing path is not.
fn is_symlink(path: &Path) -> std::io::Result<bool> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) => Ok(meta.file_type().is_symlink()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

/// Read the file in a blocking task. The path, its two directories and the file must not be
/// symbolic links: a user of the workspace could point them at another file (for example the
/// pi `auth.json`), and a reader of the session would then get it. The size limit holds for
/// the bytes that the open file gives.
fn read_checked(ws_root: &Path, session_id: SessionId) -> Result<String, OpError> {
    use std::io::Read;

    let path = path_of(ws_root, session_id);
    let io = |e: std::io::Error| match e.kind() {
        std::io::ErrorKind::NotFound => OpError::new("not_found", "the session has no export"),
        _ => OpError::new("io_error", e.to_string()),
    };
    let exports = path.parent().expect("an export path has a parent");
    let perry = exports.parent().expect("an export path has a grandparent");
    for part in [perry, exports, path.as_path()] {
        if is_symlink(part).map_err(io)? {
            return Err(OpError::new(
                "not_found",
                "the export is not a regular file",
            ));
        }
    }
    let file = std::fs::File::open(&path).map_err(io)?;
    let meta = file.metadata().map_err(io)?;
    if !meta.is_file() {
        return Err(OpError::new(
            "not_found",
            "the export is not a regular file",
        ));
    }
    if meta.len() > MAX_EXPORT_BYTES {
        return Err(OpError::new(
            "too_large",
            format!("the export is larger than {MAX_EXPORT_BYTES} bytes"),
        ));
    }
    let mut bytes = Vec::new();
    file.take(MAX_EXPORT_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(io)?;
    if bytes.len() as u64 > MAX_EXPORT_BYTES {
        return Err(OpError::new(
            "too_large",
            format!("the export is larger than {MAX_EXPORT_BYTES} bytes"),
        ));
    }
    String::from_utf8(bytes).map_err(|_| OpError::new("io_error", "the export is not UTF-8"))
}

/// Read the export of a session. A missing file, or a path with a symbolic link, gives
/// `not_found`. A file over the limit gives `too_large`.
pub async fn read(ws_root: &Path, session_id: SessionId) -> Result<String, OpError> {
    let ws_root = ws_root.to_path_buf();
    tokio::task::spawn_blocking(move || read_checked(&ws_root, session_id))
        .await
        .unwrap_or_else(|e| Err(OpError::new("internal", e.to_string())))
}

/// Make the export directory. A failure is not an error: pi then reports it at the export.
pub async fn ensure_dir(ws_root: &Path) {
    let dir = ws_root.join(".perry").join("exports");
    if let Err(e) = tokio::fs::create_dir_all(&dir).await {
        tracing::warn!(error = %e, dir = %dir.display(), "cannot make the export directory");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session() -> SessionId {
        "018f6b2e-7c3c-7000-8000-000000000001".parse().unwrap()
    }

    fn write_export(root: &Path, content: &str) -> PathBuf {
        let path = path_of(root, session());
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, content).unwrap();
        path
    }

    #[tokio::test]
    async fn reads_a_regular_file() {
        let dir = tempfile::tempdir().unwrap();
        write_export(dir.path(), "<html></html>");
        assert_eq!(read(dir.path(), session()).await.unwrap(), "<html></html>");
    }

    #[tokio::test]
    async fn a_missing_export_is_not_found() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            read(dir.path(), session()).await.unwrap_err().code,
            "not_found"
        );
    }

    #[tokio::test]
    async fn a_symbolic_link_is_not_followed() {
        let dir = tempfile::tempdir().unwrap();
        let secret = dir.path().join("secret.txt");
        std::fs::write(&secret, "secret").unwrap();
        let path = write_export(dir.path(), "x");
        std::fs::remove_file(&path).unwrap();
        std::os::unix::fs::symlink(&secret, &path).unwrap();
        assert_eq!(
            read(dir.path(), session()).await.unwrap_err().code,
            "not_found"
        );
    }

    #[tokio::test]
    async fn a_linked_directory_is_not_followed() {
        let dir = tempfile::tempdir().unwrap();
        let other = dir.path().join("other");
        std::fs::create_dir_all(&other).unwrap();
        std::fs::write(other.join(format!("{}.html", session())), "secret").unwrap();
        std::fs::create_dir_all(dir.path().join(".perry")).unwrap();
        std::os::unix::fs::symlink(&other, dir.path().join(".perry/exports")).unwrap();
        assert_eq!(
            read(dir.path(), session()).await.unwrap_err().code,
            "not_found"
        );
    }

    #[tokio::test]
    async fn a_file_over_the_limit_is_too_large() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_export(dir.path(), "");
        let file = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
        file.set_len(MAX_EXPORT_BYTES + 1).unwrap();
        assert_eq!(
            read(dir.path(), session()).await.unwrap_err().code,
            "too_large"
        );
    }
}
