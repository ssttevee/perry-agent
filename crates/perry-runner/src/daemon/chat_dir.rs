//! Chat directories (WI-046): `<ws_root>/chats/<slug>/`.
//!
//! A chat is a session without a project. Pi runs in an empty directory that is not a git
//! repository. The server sends only a slug, never a path, so it cannot reach another place.

use std::path::{Path, PathBuf};

use perry_protocol::runner::ChatDirOp;

use super::OpError;

const MAX_SLUG: usize = 64;

/// The directory that holds all chat directories.
pub fn chats_root(ws_root: &Path) -> PathBuf {
    ws_root.join("chats")
}

fn check_slug(slug: &str) -> Result<(), OpError> {
    let ok = !slug.is_empty()
        && slug.len() <= MAX_SLUG
        && !slug.starts_with('-')
        && slug
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    if ok {
        Ok(())
    } else {
        Err(OpError::new("invalid_slug", "the chat slug is not valid"))
    }
}

/// Run one operation. It is blocking: call it in `spawn_blocking`.
pub fn run(ws_root: &Path, op: ChatDirOp) -> Result<(), OpError> {
    let io = |e: std::io::Error| OpError::new("io_error", e.to_string());
    match op {
        ChatDirOp::Create { slug } => {
            check_slug(&slug)?;
            std::fs::create_dir_all(chats_root(ws_root).join(slug)).map_err(io)
        }
        ChatDirOp::Remove { slug } => {
            check_slug(&slug)?;
            match std::fs::remove_dir_all(chats_root(ws_root).join(slug)) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(io(e)),
                _ => Ok(()),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn create(slug: &str) -> ChatDirOp {
        ChatDirOp::Create { slug: slug.into() }
    }
    fn remove(slug: &str) -> ChatDirOp {
        ChatDirOp::Remove { slug: slug.into() }
    }

    #[test]
    fn create_and_remove_are_idempotent() {
        let root = tempfile::tempdir().unwrap();
        run(root.path(), create("s-1")).unwrap();
        run(root.path(), create("s-1")).unwrap();
        let dir = root.path().join("chats/s-1");
        assert!(dir.is_dir());
        std::fs::write(dir.join("a.txt"), "x").unwrap();
        run(root.path(), create("s-1")).unwrap();
        assert!(dir.join("a.txt").exists());
        run(root.path(), remove("s-1")).unwrap();
        assert!(!dir.exists());
        run(root.path(), remove("s-1")).unwrap();
        assert!(root.path().join("chats").is_dir());
    }

    #[test]
    fn a_bad_slug_is_refused_and_nothing_is_touched() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join("chats/keep")).unwrap();
        for bad in [
            "",
            "..",
            ".",
            "a/b",
            "../x",
            "A",
            "-a",
            "a.b",
            "a\0",
            &"a".repeat(65),
        ] {
            for op in [create(bad), remove(bad)] {
                assert_eq!(
                    run(root.path(), op).unwrap_err().code,
                    "invalid_slug",
                    "{bad}"
                );
            }
        }
        assert!(root.path().join("chats/keep").is_dir());
    }
}
