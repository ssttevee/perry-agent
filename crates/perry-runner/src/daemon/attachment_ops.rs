//! Uploaded files of a workspace (WI-071): `<ws_root>/.perry/attachments/<id>/<name>`.
//!
//! The server sends an id (a UUID) and a name, never a path. The runner checks both, writes
//! the chunks to `<id>/.upload`, and moves the file to `<name>` when the last chunk is in.
//! The directory is outside all worktrees, so a worktree never holds an uploaded file, and
//! pi (which reads any path) can read it.

use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use base64::Engine;
use perry_protocol::runner::AttachmentOp;

use super::OpError;

/// The longest file name in bytes.
pub const MAX_NAME: usize = 200;

/// The name of the temporary file in the directory of an upload. A file cannot have this
/// name, so an upload never writes over it.
const TEMP: &str = ".upload";

/// The directory that holds all uploads of the workspace.
#[cfg(test)]
pub fn root(ws_root: &Path) -> PathBuf {
    ws_root.join(".perry").join("attachments")
}

pub(super) fn check_id(id: &str) -> Result<(), OpError> {
    match uuid::Uuid::parse_str(id) {
        // The canonical text only: no braces, no `urn:` prefix.
        Ok(u) if u.hyphenated().to_string() == id => Ok(()),
        _ => Err(OpError::new("invalid_id", "the attachment id is not valid")),
    }
}

/// Check a file name: one path component, no control character, no leading dot.
pub fn check_name(name: &str) -> Result<(), OpError> {
    let bad = name.is_empty()
        || name.len() > MAX_NAME
        || name.starts_with('.')
        || name
            .chars()
            .any(|c| c.is_control() || c == '/' || c == '\\');
    if bad {
        Err(OpError::new("invalid_name", "the file name is not valid"))
    } else {
        Ok(())
    }
}

/// Make sure that `dir` is a real directory (not a symbolic link): make it if it is missing.
/// A process of the workspace could replace a directory with a link and so point a write at
/// another place.
pub(super) fn ensure_dir(dir: &Path, create: bool) -> Result<bool, OpError> {
    let io = |e: std::io::Error| OpError::new("io_error", e.to_string());
    match std::fs::symlink_metadata(dir) {
        Ok(meta) if meta.is_dir() => Ok(true),
        Ok(_) => Err(OpError::new(
            "unsafe_path",
            "the attachment path has a link or a file where a directory belongs",
        )),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            if create {
                std::fs::create_dir(dir).map_err(io)?;
            }
            Ok(create)
        }
        Err(e) => Err(io(e)),
    }
}

/// Check (and make) the directories above `<id>`, then `<id>` itself when `create` is set.
/// Returns `false` when the directory of the upload does not exist and `create` is not set.
pub(super) fn upload_dir(
    ws_root: &Path,
    id: &str,
    create: bool,
) -> Result<Option<PathBuf>, OpError> {
    let perry = ws_root.join(".perry");
    let base = perry.join("attachments");
    let dir = base.join(id);
    for d in [&perry, &base, &dir] {
        if !ensure_dir(d, create)? {
            return Ok(None);
        }
    }
    Ok(Some(dir))
}

/// Run one operation. It is blocking: call it in `spawn_blocking`.
pub fn run(ws_root: &Path, op: AttachmentOp) -> Result<(), OpError> {
    let io = |e: std::io::Error| OpError::new("io_error", e.to_string());
    match op {
        AttachmentOp::Put {
            attachment_id,
            name,
            offset,
            data,
            last,
        } => {
            check_id(&attachment_id)?;
            check_name(&name)?;
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(data)
                .map_err(|_| OpError::new("invalid_data", "the chunk is not base64"))?;
            let dir = upload_dir(ws_root, &attachment_id, true)?.expect("made above");
            let temp = dir.join(TEMP);
            let mut options = std::fs::OpenOptions::new();
            // Never follow a link at the temporary file.
            options
                .write(true)
                .create(true)
                .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32);
            if offset == 0 {
                options.truncate(true);
            }
            let mut file = options.open(&temp).map_err(io)?;
            let len = file.metadata().map_err(io)?.len();
            if len != offset {
                return Err(OpError::new(
                    "bad_offset",
                    format!("the upload has {len} bytes, the chunk starts at {offset}"),
                ));
            }
            use std::io::Seek;
            file.seek(std::io::SeekFrom::End(0)).map_err(io)?;
            file.write_all(&bytes).map_err(io)?;
            file.flush().map_err(io)?;
            drop(file);
            if last {
                std::fs::rename(&temp, dir.join(&name)).map_err(io)?;
            }
            Ok(())
        }
        AttachmentOp::Remove { attachment_id } => {
            check_id(&attachment_id)?;
            let Some(dir) = upload_dir(ws_root, &attachment_id, false)? else {
                return Ok(());
            };
            match std::fs::remove_dir_all(dir) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(io(e)),
                _ => Ok(()),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "0190f4c0-7a6b-7c3d-8e2f-123456789abc";

    fn put(name: &str, offset: u64, data: &[u8], last: bool) -> AttachmentOp {
        AttachmentOp::Put {
            attachment_id: ID.to_owned(),
            name: name.to_owned(),
            offset,
            data: base64::engine::general_purpose::STANDARD.encode(data),
            last,
        }
    }

    #[test]
    fn chunks_make_one_file_outside_the_worktrees() {
        let ws = tempfile::tempdir().unwrap();
        run(ws.path(), put("a b.txt", 0, b"hel", false)).unwrap();
        let dir = root(ws.path()).join(ID);
        assert!(!dir.join("a b.txt").exists(), "not complete yet");
        run(ws.path(), put("a b.txt", 3, b"lo", true)).unwrap();
        assert_eq!(std::fs::read(dir.join("a b.txt")).unwrap(), b"hello");
        assert!(!dir.join(TEMP).exists());
        run(
            ws.path(),
            AttachmentOp::Remove {
                attachment_id: ID.into(),
            },
        )
        .unwrap();
        assert!(!dir.exists());
        run(
            ws.path(),
            AttachmentOp::Remove {
                attachment_id: ID.into(),
            },
        )
        .unwrap();
    }

    #[test]
    fn a_chunk_at_the_wrong_offset_is_refused_and_a_new_upload_starts_again() {
        let ws = tempfile::tempdir().unwrap();
        run(ws.path(), put("f.bin", 0, b"abc", false)).unwrap();
        let e = run(ws.path(), put("f.bin", 5, b"x", true)).unwrap_err();
        assert_eq!(e.code, "bad_offset");
        // A new upload with offset 0 replaces the partial file.
        run(ws.path(), put("f.bin", 0, b"z", true)).unwrap();
        assert_eq!(
            std::fs::read(root(ws.path()).join(ID).join("f.bin")).unwrap(),
            b"z"
        );
    }

    #[test]
    fn a_link_in_the_store_is_never_followed() {
        let ws = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        // The directory of the store is a link.
        std::fs::create_dir(ws.path().join(".perry")).unwrap();
        std::os::unix::fs::symlink(outside.path(), ws.path().join(".perry/attachments")).unwrap();
        let e = run(ws.path(), put("a.txt", 0, b"x", true)).unwrap_err();
        assert_eq!(e.code, "unsafe_path");
        let remove = AttachmentOp::Remove {
            attachment_id: ID.into(),
        };
        assert_eq!(run(ws.path(), remove).unwrap_err().code, "unsafe_path");
        assert_eq!(std::fs::read_dir(outside.path()).unwrap().count(), 0);
        // The directory of an upload is a link.
        std::fs::remove_file(ws.path().join(".perry/attachments")).unwrap();
        std::fs::create_dir(ws.path().join(".perry/attachments")).unwrap();
        std::os::unix::fs::symlink(outside.path(), root(ws.path()).join(ID)).unwrap();
        let e = run(ws.path(), put("a.txt", 0, b"x", true)).unwrap_err();
        assert_eq!(e.code, "unsafe_path");
        // The temporary file is a link to a file outside.
        std::fs::remove_file(root(ws.path()).join(ID)).unwrap();
        std::fs::create_dir(root(ws.path()).join(ID)).unwrap();
        let target = outside.path().join("victim");
        std::fs::write(&target, "keep").unwrap();
        std::os::unix::fs::symlink(&target, root(ws.path()).join(ID).join(TEMP)).unwrap();
        assert!(run(ws.path(), put("a.txt", 0, b"x", true)).is_err());
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "keep");
    }

    #[test]
    fn bad_names_ids_and_data_touch_nothing() {
        let ws = tempfile::tempdir().unwrap();
        for name in [
            "",
            "../x",
            "a/b",
            "a\\b",
            ".upload",
            ".hidden",
            "a\nb",
            &"x".repeat(201),
        ] {
            let e = run(ws.path(), put(name, 0, b"x", true)).unwrap_err();
            assert_eq!(e.code, "invalid_name", "{name:?}");
        }
        let bad_id = AttachmentOp::Put {
            attachment_id: "../etc".into(),
            name: "a".into(),
            offset: 0,
            data: String::new(),
            last: true,
        };
        assert_eq!(run(ws.path(), bad_id).unwrap_err().code, "invalid_id");
        let bad_remove = AttachmentOp::Remove {
            attachment_id: "..".into(),
        };
        assert_eq!(run(ws.path(), bad_remove).unwrap_err().code, "invalid_id");
        let bad_data = AttachmentOp::Put {
            attachment_id: ID.into(),
            name: "a".into(),
            offset: 0,
            data: "***".into(),
            last: true,
        };
        assert_eq!(run(ws.path(), bad_data).unwrap_err().code, "invalid_data");
        assert!(!root(ws.path()).exists());
    }
}
