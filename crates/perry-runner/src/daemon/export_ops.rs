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

/// Read the export of a session. A missing file gives `not_found`. A file over the limit gives
/// `too_large`.
pub async fn read(ws_root: &Path, session_id: SessionId) -> Result<String, OpError> {
    let path = path_of(ws_root, session_id);
    let meta = match tokio::fs::metadata(&path).await {
        Ok(m) if m.is_file() => m,
        Ok(_) => return Err(OpError::new("not_found", "the export is not a file")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(OpError::new("not_found", "the session has no export"));
        }
        Err(e) => return Err(OpError::new("io_error", e.to_string())),
    };
    if meta.len() > MAX_EXPORT_BYTES {
        return Err(OpError::new(
            "too_large",
            format!("the export is larger than {MAX_EXPORT_BYTES} bytes"),
        ));
    }
    let bytes = tokio::fs::read(&path)
        .await
        .map_err(|e| OpError::new("io_error", e.to_string()))?;
    String::from_utf8(bytes).map_err(|_| OpError::new("io_error", "the export is not UTF-8"))
}

/// Make the export directory. A failure is not an error: pi then reports it at the export.
pub async fn ensure_dir(ws_root: &Path) {
    let dir = ws_root.join(".perry").join("exports");
    if let Err(e) = tokio::fs::create_dir_all(&dir).await {
        tracing::warn!(error = %e, dir = %dir.display(), "cannot make the export directory");
    }
}
