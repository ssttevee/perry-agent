//! File operations of the dotfile writer, below `home`.
//!
//! Each function takes the home folder and a relative path that `perry_protocol::dotfiles`
//! accepted. On Unix, each function walks the parent folders with directory handles and
//! `O_NOFOLLOW` (`openat`), so a symbolic link that replaces a folder at any time cannot lead
//! the operation out of `home`. The last part is also never followed. On other systems the
//! functions use paths and check each part before the use (the race is not closed there).
//!
//! The temporary file of a write has a unique name (`.<name>.<pid>.<n>.perry-tmp`) and is made
//! with `create_new`. The writer never removes a file that it did not make.

use std::io;
use std::path::Path;

/// What a path is. It is never followed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Missing,
    File,
    Symlink,
    Dir,
    Other,
}

fn split(rel: &str) -> (Vec<&str>, &str) {
    let mut parts: Vec<&str> = rel.split('/').collect();
    let name = parts.pop().unwrap_or("");
    (parts, name)
}

fn blocked(part: &str, what: &str) -> io::Error {
    io::Error::other(format!("`{part}` is {what}"))
}

fn tmp_name(name: &str) -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    format!(
        ".{name}.{}.{}.perry-tmp",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    )
}

#[cfg(unix)]
mod imp {
    use std::io::Write;
    use std::os::fd::OwnedFd;

    use rustix::fs::{AtFlags, CWD, FileType, Mode, OFlags};

    use super::*;

    fn mode(bits: u32) -> Mode {
        Mode::from_raw_mode(bits as _)
    }

    fn open_dir(dir: &OwnedFd, part: &str) -> io::Result<OwnedFd> {
        rustix::fs::openat(
            dir,
            part,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(io::Error::from)
    }

    /// Open the parent folder of `rel`. `create` makes missing folders (`.ssh` gets 0700, and an
    /// existing top-level `.ssh` gets 0700 too). A part that is a link or not a folder is an error
    /// that names the part. `Ok(None)` when a folder is missing and `create` is false.
    fn open_parent(home: &Path, rel: &str, create: bool) -> io::Result<Option<(OwnedFd, String)>> {
        let (folders, name) = split(rel);
        let mut dir = rustix::fs::openat(
            CWD,
            home,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(io::Error::from)?;
        for (i, part) in folders.iter().enumerate() {
            let private = i == 0 && part.eq_ignore_ascii_case(".ssh");
            let next = match open_dir(&dir, part) {
                Ok(fd) => fd,
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    if !create {
                        return Ok(None);
                    }
                    let bits = if private { 0o700 } else { 0o755 };
                    rustix::fs::mkdirat(&dir, *part, mode(bits)).map_err(io::Error::from)?;
                    open_dir(&dir, part)?
                }
                Err(_) => {
                    // ELOOP (a link), ENOTDIR (a file) or another error: say which part.
                    let kind = rustix::fs::statat(&dir, *part, AtFlags::SYMLINK_NOFOLLOW)
                        .map(|s| FileType::from_raw_mode(s.st_mode));
                    return Err(match kind {
                        Ok(FileType::Symlink) => blocked(part, "a symbolic link"),
                        Ok(_) => blocked(part, "not a folder"),
                        Err(e) => io::Error::from(e),
                    });
                }
            };
            if private && create {
                // A folder that exists with a wider mode gets 0700 when Perry writes into it.
                if let Err(e) = rustix::fs::fchmod(&next, mode(0o700)) {
                    tracing::warn!(error = %e, "cannot set the mode of .ssh");
                }
            }
            dir = next;
        }
        Ok(Some((dir, name.to_owned())))
    }

    pub fn stat(home: &Path, rel: &str) -> io::Result<Kind> {
        let Some((dir, name)) = open_parent(home, rel, false)? else {
            return Ok(Kind::Missing);
        };
        match rustix::fs::statat(&dir, name.as_str(), AtFlags::SYMLINK_NOFOLLOW) {
            Ok(st) => Ok(match FileType::from_raw_mode(st.st_mode) {
                FileType::RegularFile => Kind::File,
                FileType::Symlink => Kind::Symlink,
                FileType::Directory => Kind::Dir,
                _ => Kind::Other,
            }),
            Err(e) if io::Error::from(e).kind() == io::ErrorKind::NotFound => Ok(Kind::Missing),
            Err(e) => Err(e.into()),
        }
    }

    pub fn read(home: &Path, rel: &str) -> io::Result<Vec<u8>> {
        let (dir, name) = open_parent(home, rel, false)?
            .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
        let fd = rustix::fs::openat(
            &dir,
            name.as_str(),
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(io::Error::from)?;
        let mut bytes = Vec::new();
        io::Read::read_to_end(&mut std::fs::File::from(fd), &mut bytes)?;
        Ok(bytes)
    }

    pub fn write(home: &Path, rel: &str, bytes: &[u8], bits: u32) -> io::Result<()> {
        let (dir, name) = open_parent(home, rel, true)?.expect("create makes the folders");
        // The target must be a regular file or missing. The rename replaces the entry itself
        // and never follows a link, so the check is for a clear error only.
        match rustix::fs::statat(&dir, name.as_str(), AtFlags::SYMLINK_NOFOLLOW) {
            Ok(st) if FileType::from_raw_mode(st.st_mode) != FileType::RegularFile => {
                return Err(io::Error::other("the file is not a regular file"));
            }
            _ => {}
        }
        let mut last = None;
        for _ in 0..8 {
            let tmp = tmp_name(&name);
            match rustix::fs::openat(
                &dir,
                tmp.as_str(),
                OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                mode(bits),
            ) {
                Ok(fd) => {
                    let result = (|| {
                        // The umask can remove bits at the open. Set the mode itself.
                        rustix::fs::fchmod(&fd, mode(bits)).map_err(io::Error::from)?;
                        let mut file = std::fs::File::from(fd);
                        file.write_all(bytes)?;
                        file.sync_all()?;
                        rustix::fs::renameat(&dir, tmp.as_str(), &dir, name.as_str())
                            .map_err(io::Error::from)
                    })();
                    if result.is_err() {
                        // The temporary file is ours: it was made with create_new just now.
                        let _ = rustix::fs::unlinkat(&dir, tmp.as_str(), AtFlags::empty());
                    }
                    return result;
                }
                Err(e) if io::Error::from(e).kind() == io::ErrorKind::AlreadyExists => {
                    last = Some(io::Error::from(e));
                }
                Err(e) => return Err(e.into()),
            }
        }
        Err(last.unwrap_or_else(|| io::Error::other("cannot make a temporary file")))
    }

    pub fn remove(home: &Path, rel: &str) -> io::Result<()> {
        let (dir, name) = open_parent(home, rel, false)?
            .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
        rustix::fs::unlinkat(&dir, name.as_str(), AtFlags::empty()).map_err(io::Error::from)
    }
}

#[cfg(not(unix))]
mod imp {
    use std::io::Write;
    use std::path::PathBuf;

    use super::*;

    /// Walk the folders with a check of each part. `create` makes missing folders.
    fn walk(home: &Path, rel: &str, create: bool) -> io::Result<Option<PathBuf>> {
        let (folders, name) = split(rel);
        let mut cur = home.to_path_buf();
        for part in folders {
            cur.push(part);
            match std::fs::symlink_metadata(&cur) {
                Ok(m) if m.is_dir() => {}
                Ok(m) if m.file_type().is_symlink() => {
                    return Err(blocked(part, "a symbolic link"));
                }
                Ok(_) => return Err(blocked(part, "not a folder")),
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    if !create {
                        return Ok(None);
                    }
                    std::fs::create_dir(&cur)?;
                }
                Err(e) => return Err(e),
            }
        }
        cur.push(name);
        Ok(Some(cur))
    }

    pub fn stat(home: &Path, rel: &str) -> io::Result<Kind> {
        let Some(path) = walk(home, rel, false)? else {
            return Ok(Kind::Missing);
        };
        match std::fs::symlink_metadata(path) {
            Ok(m) if m.file_type().is_symlink() => Ok(Kind::Symlink),
            Ok(m) if m.is_dir() => Ok(Kind::Dir),
            Ok(m) if m.is_file() => Ok(Kind::File),
            Ok(_) => Ok(Kind::Other),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Kind::Missing),
            Err(e) => Err(e),
        }
    }

    pub fn read(home: &Path, rel: &str) -> io::Result<Vec<u8>> {
        let path =
            walk(home, rel, false)?.ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
        std::fs::read(path)
    }

    pub fn write(home: &Path, rel: &str, bytes: &[u8], _bits: u32) -> io::Result<()> {
        let path = walk(home, rel, true)?.expect("create makes the folders");
        if let Ok(m) = std::fs::symlink_metadata(&path)
            && (m.file_type().is_symlink() || !m.is_file())
        {
            return Err(io::Error::other("the file is not a regular file"));
        }
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let tmp = path.with_file_name(tmp_name(&name));
        let result = (|| {
            let mut f = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&tmp)?;
            f.write_all(bytes)?;
            f.sync_all()?;
            drop(f);
            std::fs::rename(&tmp, &path)
        })();
        if result.is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
        result
    }

    pub fn remove(home: &Path, rel: &str) -> io::Result<()> {
        let path =
            walk(home, rel, false)?.ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
        std::fs::remove_file(path)
    }
}

pub use imp::{read, remove, stat, write};
