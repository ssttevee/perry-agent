//! Write forced files into a checkout without following symbolic links.
//!
//! A forced file is an ignored file (such as `.env`) that the home runner sends outside the
//! snapshot. A command in the checkout can make symbolic links. So the executor must not follow
//! one, neither at a parent directory nor at the file itself, or a link could send the write
//! outside the checkout.
//!
//! On Unix the code walks the path with `openat` and `O_NOFOLLOW` for each component, so no
//! race between a check and the write can follow a link. On Windows the code checks each
//! component with `symlink_metadata` before it uses it. This leaves a small window between the
//! check and the write. The window is a known gap of the Windows build.

use std::path::Path;

use perry_protocol::executor::forced_path_is_valid;

use crate::error::{Error, Result};

/// Write one file with mode `0600` (a plain file on Windows). `rel` must pass
/// [`forced_path_is_valid`]. It replaces an existing regular file. It fails with
/// [`Error::InvalidForcedFile`] when a parent or the file itself is a symbolic link, or when the
/// file exists and is not a regular file.
pub fn write_forced_file(root: &Path, rel: &str, data: &[u8]) -> Result<()> {
    if !forced_path_is_valid(rel) {
        return Err(Error::InvalidForcedFile(format!("bad path {rel:?}")));
    }
    imp::write(root, rel, data)
}

fn link_error(rel: &str) -> Error {
    Error::InvalidForcedFile(format!("{rel}: a parent or the file is a symbolic link"))
}

#[cfg(unix)]
mod imp {
    use std::io::Write;
    use std::path::Path;

    use rustix::fs::{
        AtFlags, CWD, FileType, Mode, OFlags, fchmod, mkdirat, openat, statat, unlinkat,
    };
    use rustix::io::Errno;

    use super::link_error;
    use crate::error::{Error, Result};

    pub(super) fn write(root: &Path, rel: &str, data: &[u8]) -> Result<()> {
        let io = |e: Errno| Error::from(std::io::Error::from(e));
        let dir_flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW;
        let mut dir = openat(
            CWD,
            root,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(io)?;
        let parts: Vec<&str> = rel.split('/').collect();
        let (name, parents) = parts.split_last().expect("a valid path has a part");
        for part in parents {
            let next = match openat(&dir, *part, dir_flags, Mode::empty()) {
                Ok(fd) => fd,
                Err(Errno::NOENT) => {
                    mkdirat(&dir, *part, Mode::RWXU).map_err(io)?;
                    openat(&dir, *part, dir_flags, Mode::empty()).map_err(io)?
                }
                Err(Errno::LOOP | Errno::NOTDIR) => return Err(link_error(rel)),
                Err(e) => return Err(io(e)),
            };
            dir = next;
        }
        let file_flags =
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let mode = Mode::RUSR | Mode::WUSR;
        let fd = match openat(&dir, *name, file_flags, mode) {
            Ok(fd) => fd,
            Err(Errno::EXIST) => {
                let st = statat(&dir, *name, AtFlags::SYMLINK_NOFOLLOW).map_err(io)?;
                if FileType::from_raw_mode(st.st_mode) != FileType::RegularFile {
                    return Err(link_error(rel));
                }
                unlinkat(&dir, *name, AtFlags::empty()).map_err(io)?;
                openat(&dir, *name, file_flags, mode).map_err(io)?
            }
            Err(Errno::LOOP) => return Err(link_error(rel)),
            Err(e) => return Err(io(e)),
        };
        let mut file = std::fs::File::from(fd);
        file.write_all(data)?;
        fchmod(&file, mode).map_err(io)?;
        Ok(())
    }
}

#[cfg(not(unix))]
mod imp {
    use std::path::Path;

    use super::link_error;
    use crate::error::Result;

    pub(super) fn write(root: &Path, rel: &str, data: &[u8]) -> Result<()> {
        use std::io::Write;
        let mut path = root.to_path_buf();
        let parts: Vec<&str> = rel.split('/').collect();
        let (name, parents) = parts.split_last().expect("a valid path has a part");
        for part in parents {
            path.push(part);
            match std::fs::symlink_metadata(&path) {
                Ok(meta) if meta.file_type().is_symlink() || !meta.is_dir() => {
                    return Err(link_error(rel));
                }
                Ok(_) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => std::fs::create_dir(&path)?,
                Err(e) => return Err(e.into()),
            }
        }
        path.push(name);
        match std::fs::symlink_metadata(&path) {
            Ok(meta) if meta.file_type().is_file() => std::fs::remove_file(&path)?,
            Ok(_) => return Err(link_error(rel)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)?;
        file.write_all(data)?;
        Ok(())
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};

    #[test]
    fn writes_with_mode_0600_and_makes_parents() {
        let dir = tempfile::tempdir().unwrap();
        write_forced_file(dir.path(), "a/b/.env", b"K=1\n").unwrap();
        let path = dir.path().join("a/b/.env");
        assert_eq!(std::fs::read(&path).unwrap(), b"K=1\n");
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        // A second write replaces the file.
        write_forced_file(dir.path(), "a/b/.env", b"K=2\n").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"K=2\n");
    }

    #[test]
    fn rejects_a_bad_path() {
        let dir = tempfile::tempdir().unwrap();
        for bad in ["../x", "/abs", ".git/config", "a//b", ""] {
            let err = write_forced_file(dir.path(), bad, b"x").unwrap_err();
            assert!(matches!(err, Error::InvalidForcedFile(_)), "{bad}");
        }
    }

    #[test]
    fn does_not_follow_a_parent_link() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let root = dir.path().join("co");
        std::fs::create_dir(&root).unwrap();
        symlink(outside.path(), root.join("link")).unwrap();
        let err = write_forced_file(&root, "link/x.env", b"secret").unwrap_err();
        assert!(matches!(err, Error::InvalidForcedFile(_)), "{err}");
        assert!(!outside.path().join("x.env").exists());
    }

    #[test]
    fn does_not_follow_a_final_link() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let target = outside.path().join("target");
        std::fs::write(&target, "keep").unwrap();
        symlink(&target, dir.path().join(".env")).unwrap();
        let err = write_forced_file(dir.path(), ".env", b"secret").unwrap_err();
        assert!(matches!(err, Error::InvalidForcedFile(_)), "{err}");
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "keep");
    }

    #[test]
    fn does_not_follow_a_dangling_final_link() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let target = outside.path().join("new");
        symlink(&target, dir.path().join(".env")).unwrap();
        assert!(write_forced_file(dir.path(), ".env", b"secret").is_err());
        assert!(!target.exists());
    }

    #[test]
    fn rejects_a_directory_in_place_of_the_file() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join(".env")).unwrap();
        assert!(write_forced_file(dir.path(), ".env", b"x").is_err());
    }
}
