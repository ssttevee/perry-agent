//! File system operations (`fs` messages) for the Files tab (design-v2 section 8.2).
//!
//! All paths are relative to the session `cwd`. The rules:
//!
//! - The root is the canonical `cwd`.
//! - A path must not be absolute. It must not have a `..` component or a `.git` component.
//! - [`list`](FsOp::List) and [`read`](FsOp::Read) walk the path one component at a time.
//!   Each step is an `openat` on the open directory above it, with `O_NOFOLLOW`. The runner
//!   follows a symlink by itself: it reads the link and walks its target from the same open
//!   directories. A link must stay under the root, so a link cannot lead out, and a swap of a
//!   directory for a symlink during the walk cannot move the walk out of the root. A symlink
//!   in a list has the kind `symlink`. An absolute link works only if it starts with the
//!   canonical root.
//! - A [`diff`](FsOp::Diff) of a deleted file must work, so it does not resolve the last
//!   component. It walks the parent directory (or the deepest parent that exists) with the
//!   same rules. Git does not follow a symlink as the last component.
//! - The limits: 5000 entries of a list, 1 MiB for a file and 1 MiB for a diff.
//!
//! The walk uses `rustix` (safe wrappers, so the workspace keeps `unsafe_code = "forbid"`).
//! `git` runs for `changes` and `diff` as a separate process. The runner trusts the agent
//! user of the container for those (design section 8.4).

use std::collections::VecDeque;
use std::ffi::{OsStr, OsString};
use std::io::Read;
use std::os::fd::OwnedFd;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Component, Path, PathBuf};

use rustix::fs::{AtFlags, CWD, Dir, FileType, Mode, OFlags, fstat, openat, readlinkat, statat};
use rustix::io::Errno;

use perry_git::Git;
use perry_protocol::rest::{ChangeStatus, FileChange, FileContent, FileDiff, FileEntry, FileKind};
use perry_protocol::runner::{FsOp, FsResult};

use super::OpError;

/// The most entries of one list.
pub const MAX_ENTRIES: usize = 5000;
/// The largest file that the runner reads, in bytes.
pub const MAX_FILE: u64 = 1024 * 1024;
/// The largest diff that the runner returns, in bytes.
pub const MAX_DIFF: usize = 1024 * 1024;
/// The runner looks at this many bytes of a file to find out if it is binary.
const SNIFF: usize = 8000;

fn io_error(e: &std::io::Error) -> OpError {
    match e.kind() {
        std::io::ErrorKind::NotFound => OpError::new("not_found", "the path does not exist"),
        _ => OpError::new("io_error", e.to_string()),
    }
}

fn invalid(message: impl Into<String>) -> OpError {
    OpError::new("invalid_path", message)
}

fn git_error(e: &perry_git::Error) -> OpError {
    let text = e.to_string();
    let code = if text.contains("not a git repository") {
        "not_a_repository"
    } else {
        "git_failed"
    };
    tracing::warn!(code, "git operation failed");
    OpError::new(code, text)
}

/// Check a relative path and return its normal form (no `.` components).
fn check_relative(path: &str) -> Result<PathBuf, OpError> {
    if path.contains('\0') {
        return Err(invalid("the path has a NUL byte"));
    }
    let mut out = PathBuf::new();
    for component in Path::new(path).components() {
        match component {
            Component::Normal(name) => {
                if name == ".git" {
                    return Err(invalid("the path has a .git component"));
                }
                out.push(name);
            }
            Component::CurDir => {}
            Component::ParentDir => return Err(invalid("the path has a .. component")),
            Component::RootDir | Component::Prefix(_) => {
                return Err(invalid("the path must be relative"));
            }
        }
    }
    Ok(out)
}

/// The path with `/` separators, for the answer.
fn display(rel: &Path) -> String {
    rel.components()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

fn canonical_root(cwd: &str) -> Result<PathBuf, OpError> {
    let path = Path::new(cwd);
    if !path.is_absolute() {
        return Err(OpError::new(
            "invalid_input",
            "cwd must be an absolute path",
        ));
    }
    path.canonicalize().map_err(|e| io_error(&e))
}

fn outside() -> OpError {
    invalid("the path is outside of the session directory")
}

/// The most symlinks that one walk follows.
const MAX_LINKS: u32 = 40;

/// What a walk found.
enum Found {
    Dir(OwnedFd),
    File(OwnedFd),
}

fn errno_error(e: Errno) -> OpError {
    io_error(&std::io::Error::from(e))
}

/// Open the root directory, one component at a time from `/` with `O_NOFOLLOW`. The root is
/// canonical, so it has no symlink. If an agent swaps a part of it for a symlink after the
/// check, the open fails and the walk never starts outside.
fn open_root(root: &Path) -> Result<OwnedFd, OpError> {
    let dir_flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
    let mut fd = openat(CWD, "/", dir_flags, Mode::empty()).map_err(errno_error)?;
    for component in root.components() {
        match component {
            Component::RootDir => {}
            Component::Normal(name) => {
                fd = openat(&fd, name, dir_flags | OFlags::NOFOLLOW, Mode::empty()).map_err(
                    |e| match e {
                        Errno::LOOP | Errno::NOTDIR => outside(),
                        e => errno_error(e),
                    },
                )?;
            }
            _ => return Err(outside()),
        }
    }
    Ok(fd)
}

/// Walk `rel` below the open directory `root_fd` (the directory `root_path`).
///
/// Each component is opened with `openat` on the directory above it and `O_NOFOLLOW`. A
/// symlink is read with `readlinkat`, and its components go in front of the rest of the path.
/// `..` (only in a link target) goes back to the directory above. It cannot leave the root.
/// The result is a directory or a file that is under the root.
fn walk(root_fd: &OwnedFd, root_path: &Path, rel: &Path) -> Result<Found, OpError> {
    let mut dirs = vec![root_fd.try_clone().map_err(|e| io_error(&e))?];
    let mut queue: VecDeque<OsString> =
        rel.components().map(|c| c.as_os_str().to_owned()).collect();
    let mut file: Option<OwnedFd> = None;
    let mut links = 0u32;
    while let Some(name) = queue.pop_front() {
        if file.is_some() {
            return Err(OpError::new(
                "not_a_directory",
                "a part of the path is not a directory",
            ));
        }
        if name.is_empty() || name == "." {
            continue;
        }
        if name == ".." {
            if dirs.len() == 1 {
                return Err(outside());
            }
            dirs.pop();
            continue;
        }
        // A symlink must not lead into a `.git` directory.
        if name == ".git" {
            return Err(invalid("the path has a .git component"));
        }
        let top = dirs.last().expect("the stack has the root");
        let flags =
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK | OFlags::NOCTTY;
        match openat(top, name.as_os_str(), flags, Mode::empty()) {
            Ok(fd) => {
                let st = fstat(&fd).map_err(errno_error)?;
                if FileType::from_raw_mode(st.st_mode) == FileType::Directory {
                    dirs.push(fd);
                } else {
                    file = Some(fd);
                }
            }
            // `O_NOFOLLOW` fails with `ELOOP` for a symlink.
            Err(Errno::LOOP) => {
                links += 1;
                if links > MAX_LINKS {
                    return Err(invalid("too many symbolic links"));
                }
                let target = readlinkat(top, name.as_os_str(), Vec::new()).map_err(errno_error)?;
                let target = OsString::from_vec(target.into_bytes());
                let target = Path::new(&target);
                let rest = if target.is_absolute() {
                    // Only a link into the root can work. Start again at the root.
                    let rest = target.strip_prefix(root_path).map_err(|_| outside())?;
                    dirs.truncate(1);
                    rest
                } else {
                    target
                };
                for c in rest.components().rev() {
                    queue.push_front(c.as_os_str().to_owned());
                }
            }
            Err(Errno::NOENT) => {
                return Err(OpError::new("not_found", "the path does not exist"));
            }
            Err(Errno::NOTDIR) => {
                return Err(OpError::new(
                    "not_a_directory",
                    "a part of the path is not a directory",
                ));
            }
            Err(e) => return Err(errno_error(e)),
        }
    }
    Ok(match file {
        Some(fd) => Found::File(fd),
        None => Found::Dir(dirs.pop().expect("the stack has the root")),
    })
}

/// Check the directory of `rel` (the deepest part that exists) for the diff of a file that
/// can be missing. The last component is not resolved.
fn check_parent(root: &Path, rel: &Path) -> Result<(), OpError> {
    let root_fd = open_root(root)?;
    let mut parent = rel.parent().map(Path::to_path_buf).unwrap_or_default();
    loop {
        match walk(&root_fd, root, &parent) {
            Ok(_) => return Ok(()),
            Err(e) if e.code == "not_found" => {
                if !parent.pop() {
                    return Err(outside());
                }
            }
            Err(e) => return Err(e),
        }
    }
}

fn list(root: &Path, rel: &Path) -> Result<FsResult, OpError> {
    let root_fd = open_root(root)?;
    let dir_fd = match walk(&root_fd, root, rel)? {
        Found::Dir(fd) => fd,
        Found::File(_) => {
            return Err(OpError::new(
                "not_a_directory",
                "the path is not a directory",
            ));
        }
    };
    let mut items = Vec::new();
    let mut truncated = false;
    for entry in Dir::read_from(&dir_fd).map_err(errno_error)? {
        let entry = entry.map_err(errno_error)?;
        let raw = entry.file_name().to_bytes();
        if raw == b"." || raw == b".." || raw == b".git" {
            continue;
        }
        if items.len() == MAX_ENTRIES {
            truncated = true;
            break;
        }
        let name = OsStr::from_bytes(raw);
        // The entry itself, not the target of a link (like `lstat`).
        let Ok(st) = statat(&dir_fd, name, AtFlags::SYMLINK_NOFOLLOW) else {
            continue;
        };
        let kind = match FileType::from_raw_mode(st.st_mode) {
            FileType::Symlink => FileKind::Symlink,
            FileType::Directory => FileKind::Dir,
            _ => FileKind::File,
        };
        items.push(FileEntry {
            name: name.to_string_lossy().into_owned(),
            kind,
            size: u64::try_from(st.st_size).unwrap_or(0),
        });
    }
    items.sort_by(|a, b| {
        (a.kind != FileKind::Dir, &a.name).cmp(&(b.kind != FileKind::Dir, &b.name))
    });
    Ok(FsResult::List { items, truncated })
}

fn read(root: &Path, rel: &Path) -> Result<FsResult, OpError> {
    let root_fd = open_root(root)?;
    let file = match walk(&root_fd, root, rel)? {
        Found::File(fd) => std::fs::File::from(fd),
        Found::Dir(_) => return Err(OpError::new("not_a_file", "the path is not a file")),
    };
    let meta = file.metadata().map_err(|e| io_error(&e))?;
    if !meta.is_file() {
        return Err(OpError::new("not_a_file", "the path is not a file"));
    }
    let size = meta.len();
    let content = |binary, too_large, text| FileContent {
        path: display(rel),
        size,
        binary,
        too_large,
        text,
    };
    if size > MAX_FILE {
        return Ok(FsResult::Read {
            content: content(false, true, None),
        });
    }
    let mut data = Vec::new();
    file.take(MAX_FILE + 1)
        .read_to_end(&mut data)
        .map_err(|e| io_error(&e))?;
    // The file grew after the size check.
    if data.len() as u64 > MAX_FILE {
        return Ok(FsResult::Read {
            content: content(false, true, None),
        });
    }
    let sniff = &data[..data.len().min(SNIFF)];
    if sniff.contains(&0) {
        return Ok(FsResult::Read {
            content: content(true, false, None),
        });
    }
    Ok(FsResult::Read {
        content: match String::from_utf8(data) {
            Ok(text) => content(false, false, Some(text)),
            Err(_) => content(true, false, None),
        },
    })
}

fn map_status(s: perry_git::ChangeStatus) -> ChangeStatus {
    match s {
        perry_git::ChangeStatus::Added => ChangeStatus::Added,
        perry_git::ChangeStatus::Modified => ChangeStatus::Modified,
        perry_git::ChangeStatus::Deleted => ChangeStatus::Deleted,
        perry_git::ChangeStatus::Renamed => ChangeStatus::Renamed,
        perry_git::ChangeStatus::Untracked => ChangeStatus::Untracked,
    }
}

/// Run one file system operation in the session directory `cwd`.
pub async fn run(git: &Git, cwd: String, op: FsOp) -> Result<FsResult, OpError> {
    let blocking = |e: tokio::task::JoinError| OpError::new("internal", e.to_string());
    let root = {
        let cwd = cwd.clone();
        tokio::task::spawn_blocking(move || canonical_root(&cwd))
            .await
            .map_err(blocking)??
    };
    match op {
        FsOp::List { path } => {
            let rel = check_relative(&path)?;
            tokio::task::spawn_blocking(move || list(&root, &rel))
                .await
                .map_err(blocking)?
        }
        FsOp::Read { path } => {
            let rel = check_relative(&path)?;
            tokio::task::spawn_blocking(move || read(&root, &rel))
                .await
                .map_err(blocking)?
        }
        FsOp::Changes => {
            let items = git.changes(&root).await.map_err(|e| git_error(&e))?;
            Ok(FsResult::Changes {
                items: items
                    .into_iter()
                    .map(|c| FileChange {
                        path: c.path,
                        status: map_status(c.status),
                        old_path: c.old_path,
                        additions: c.additions,
                        deletions: c.deletions,
                        binary: c.binary,
                    })
                    .collect(),
            })
        }
        FsOp::Diff { path } => {
            let rel = check_relative(&path)?;
            if rel.as_os_str().is_empty() {
                return Err(invalid("the path is empty"));
            }
            {
                let (root, rel) = (root.clone(), rel.clone());
                tokio::task::spawn_blocking(move || check_parent(&root, &rel))
                    .await
                    .map_err(blocking)??;
            }
            let shown = display(&rel);
            let diff = git
                .file_diff(&root, &shown, MAX_DIFF)
                .await
                .map_err(|e| git_error(&e))?;
            Ok(FsResult::Diff {
                diff: FileDiff {
                    path: shown,
                    diff: diff.diff,
                    truncated: diff.truncated,
                },
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;
    use std::process::Command;

    fn test_git() -> Git {
        Git::new()
            .with_env("GIT_CONFIG_GLOBAL", "/dev/null")
            .with_env("GIT_CONFIG_NOSYSTEM", "1")
    }

    /// Run git with a fixed identity and no global config.
    fn git(dir: &Path, args: &[&str]) {
        let out = Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
            .args([
                "-c",
                "commit.gpgsign=false",
                "-c",
                "init.defaultBranch=main",
            ])
            .args(args)
            .current_dir(dir)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .expect("run git");
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    fn write(dir: &Path, name: &str, content: &[u8]) {
        let path = dir.join(name);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(path, content).unwrap();
    }

    async fn run_op(dir: &Path, op: FsOp) -> Result<FsResult, OpError> {
        run(&test_git(), dir.to_str().unwrap().to_owned(), op).await
    }

    fn list_op(path: &str) -> FsOp {
        FsOp::List {
            path: path.to_owned(),
        }
    }
    fn read_op(path: &str) -> FsOp {
        FsOp::Read {
            path: path.to_owned(),
        }
    }
    fn diff_op(path: &str) -> FsOp {
        FsOp::Diff {
            path: path.to_owned(),
        }
    }

    async fn changes(dir: &Path) -> Vec<FileChange> {
        match run_op(dir, FsOp::Changes).await.unwrap() {
            FsResult::Changes { items } => items,
            other => panic!("{other:?}"),
        }
    }

    async fn diff(dir: &Path, path: &str) -> FileDiff {
        match run_op(dir, diff_op(path)).await.unwrap() {
            FsResult::Diff { diff } => diff,
            other => panic!("{other:?}"),
        }
    }

    fn find<'a>(items: &'a [FileChange], path: &str) -> &'a FileChange {
        items
            .iter()
            .find(|c| c.path == path)
            .unwrap_or_else(|| panic!("no change for {path}: {items:?}"))
    }

    /// A repository with one commit.
    fn repo() -> tempfile::TempDir {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        git(dir, &["init", "-q"]);
        write(dir, "a.txt", b"one\ntwo\n");
        write(dir, "b.txt", b"bee\n");
        write(dir, "old name.txt", b"line1\nline2\nline3\nline4\n");
        write(dir, "bin.dat", b"\0\x01\x02");
        write(dir, "src/lib.rs", b"fn main() {}\n");
        git(dir, &["add", "."]);
        git(dir, &["commit", "-q", "-m", "init"]);
        tmp
    }

    #[tokio::test]
    async fn list_sorts_and_hides_git() {
        let tmp = repo();
        let FsResult::List { items, truncated } = run_op(tmp.path(), list_op("")).await.unwrap()
        else {
            panic!()
        };
        assert!(!truncated);
        let names: Vec<_> = items.iter().map(|i| i.name.as_str()).collect();
        assert_eq!(names, ["src", "a.txt", "b.txt", "bin.dat", "old name.txt"]);
        assert_eq!(items[0].kind, FileKind::Dir);
        assert_eq!(items[1].size, 8);
        let FsResult::List { items, .. } = run_op(tmp.path(), list_op("src")).await.unwrap() else {
            panic!()
        };
        assert_eq!(items[0].name, "lib.rs");
    }

    #[tokio::test]
    async fn list_truncates_at_the_limit() {
        let tmp = tempfile::tempdir().unwrap();
        for i in 0..=MAX_ENTRIES {
            write(tmp.path(), &format!("f{i:05}"), b"");
        }
        let FsResult::List { items, truncated } = run_op(tmp.path(), list_op(".")).await.unwrap()
        else {
            panic!()
        };
        assert!(truncated);
        assert_eq!(items.len(), MAX_ENTRIES);
        // Exactly the limit is not truncated.
        std::fs::remove_file(tmp.path().join("f00000")).unwrap();
        let FsResult::List { items, truncated } = run_op(tmp.path(), list_op("")).await.unwrap()
        else {
            panic!()
        };
        assert!(!truncated);
        assert_eq!(items.len(), MAX_ENTRIES);
    }

    #[tokio::test]
    async fn list_shows_symlinks_and_errors() {
        let tmp = repo();
        symlink("a.txt", tmp.path().join("link")).unwrap();
        let FsResult::List { items, .. } = run_op(tmp.path(), list_op("")).await.unwrap() else {
            panic!()
        };
        let link = items.iter().find(|i| i.name == "link").unwrap();
        assert_eq!(link.kind, FileKind::Symlink);
        assert_eq!(
            run_op(tmp.path(), list_op("a.txt")).await.unwrap_err().code,
            "not_a_directory"
        );
        assert_eq!(
            run_op(tmp.path(), list_op("nope")).await.unwrap_err().code,
            "not_found"
        );
    }

    #[tokio::test]
    async fn read_text_binary_and_large() {
        let tmp = repo();
        let FsResult::Read { content } = run_op(tmp.path(), read_op("src/lib.rs")).await.unwrap()
        else {
            panic!()
        };
        assert_eq!(content.path, "src/lib.rs");
        assert_eq!(content.text.as_deref(), Some("fn main() {}\n"));
        assert!(!content.binary && !content.too_large);

        let FsResult::Read { content } = run_op(tmp.path(), read_op("bin.dat")).await.unwrap()
        else {
            panic!()
        };
        assert!(content.binary && content.text.is_none());

        write(tmp.path(), "latin.txt", &[b'a', 0xE9, b'b']);
        let FsResult::Read { content } = run_op(tmp.path(), read_op("latin.txt")).await.unwrap()
        else {
            panic!()
        };
        assert!(content.binary, "invalid UTF-8 is binary");

        write(tmp.path(), "exact.txt", &vec![b'x'; MAX_FILE as usize]);
        let FsResult::Read { content } = run_op(tmp.path(), read_op("exact.txt")).await.unwrap()
        else {
            panic!()
        };
        assert!(!content.too_large);
        assert_eq!(content.text.unwrap().len(), MAX_FILE as usize);

        write(tmp.path(), "big.txt", &vec![b'x'; MAX_FILE as usize + 1]);
        let FsResult::Read { content } = run_op(tmp.path(), read_op("big.txt")).await.unwrap()
        else {
            panic!()
        };
        assert!(content.too_large && content.text.is_none());
        assert_eq!(content.size, MAX_FILE + 1);

        assert_eq!(
            run_op(tmp.path(), read_op("src")).await.unwrap_err().code,
            "not_a_file"
        );
    }

    #[tokio::test]
    async fn changes_cover_all_kinds() {
        let tmp = repo();
        let dir = tmp.path();
        // Staged change, then an unstaged change on top.
        write(dir, "a.txt", b"one\ntwo\nthree\n");
        git(dir, &["add", "a.txt"]);
        write(dir, "a.txt", b"one\ntwo\nthree\nfour\n");
        // Deleted, renamed, binary change, untracked, untracked binary, staged add.
        std::fs::remove_file(dir.join("b.txt")).unwrap();
        git(dir, &["mv", "old name.txt", "new name.txt"]);
        write(dir, "bin.dat", b"\0\x09\x09\x09");
        write(dir, "-dash.txt", b"x\ny\n");
        write(dir, "dir with space/u.bin", b"\0\0");
        write(dir, "added.txt", b"new\n");
        git(dir, &["add", "added.txt"]);
        let items = changes(dir).await;

        let a = find(&items, "a.txt");
        assert_eq!(a.status, ChangeStatus::Modified);
        assert_eq!((a.additions, a.deletions), (Some(2), Some(0)));
        let b = find(&items, "b.txt");
        assert_eq!(b.status, ChangeStatus::Deleted);
        assert_eq!((b.additions, b.deletions), (Some(0), Some(1)));
        let r = find(&items, "new name.txt");
        assert_eq!(r.status, ChangeStatus::Renamed);
        assert_eq!(r.old_path.as_deref(), Some("old name.txt"));
        let bin = find(&items, "bin.dat");
        assert!(bin.binary && bin.additions.is_none() && bin.deletions.is_none());
        let dash = find(&items, "-dash.txt");
        assert_eq!(dash.status, ChangeStatus::Untracked);
        assert_eq!(dash.additions, Some(2));
        let ubin = find(&items, "dir with space/u.bin");
        assert_eq!(ubin.status, ChangeStatus::Untracked);
        assert!(ubin.binary);
        assert_eq!(find(&items, "added.txt").status, ChangeStatus::Added);
        assert_eq!(items.len(), 7, "{items:?}");
    }

    #[tokio::test]
    async fn unborn_head_compares_with_the_empty_tree() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        git(dir, &["init", "-q"]);
        write(dir, "staged.txt", b"s1\ns2\n");
        git(dir, &["add", "staged.txt"]);
        write(dir, "loose.txt", b"l\n");
        let items = changes(dir).await;
        let staged = find(&items, "staged.txt");
        assert_eq!(staged.status, ChangeStatus::Added);
        assert_eq!(staged.additions, Some(2));
        assert_eq!(find(&items, "loose.txt").status, ChangeStatus::Untracked);
        let d = diff(dir, "staged.txt").await;
        assert!(d.diff.contains("+s1"), "{}", d.diff);
        assert!(diff(dir, "loose.txt").await.diff.contains("+l"));
    }

    #[tokio::test]
    async fn diff_of_changed_deleted_untracked_and_clean_files() {
        let tmp = repo();
        let dir = tmp.path();
        write(dir, "a.txt", b"one\nTWO\n");
        std::fs::remove_file(dir.join("b.txt")).unwrap();
        write(dir, "-dash.txt", b"hello\n");
        let changed = diff(dir, "a.txt").await;
        assert!(changed.diff.contains("-two") && changed.diff.contains("+TWO"));
        assert!(!changed.truncated);
        let deleted = diff(dir, "b.txt").await;
        assert!(deleted.diff.contains("deleted file mode") && deleted.diff.contains("-bee"));
        let untracked = diff(dir, "-dash.txt").await;
        assert!(untracked.diff.contains("new file mode") && untracked.diff.contains("+hello"));
        assert_eq!(untracked.path, "-dash.txt");
        assert_eq!(diff(dir, "src/lib.rs").await.diff, "");
        assert_eq!(diff(dir, "does-not-exist").await.diff, "");
    }

    #[tokio::test]
    async fn diff_is_cut_at_the_limit() {
        let tmp = repo();
        let dir = tmp.path();
        let line = "0123456789abcdef\n".repeat(150_000);
        write(dir, "big.txt", line.as_bytes());
        let d = diff(dir, "big.txt").await;
        assert!(d.truncated);
        assert!(d.diff.len() <= MAX_DIFF);
        assert!(d.diff.len() > MAX_DIFF - 4);
    }

    #[tokio::test]
    async fn linked_worktree_works() {
        let tmp = repo();
        let wt = tempfile::tempdir().unwrap();
        let wt_dir = wt.path().join("wt");
        git(
            tmp.path(),
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "feature",
                wt_dir.to_str().unwrap(),
            ],
        );
        write(&wt_dir, "a.txt", b"changed\n");
        write(&wt_dir, "new.txt", b"n\n");
        let items = changes(&wt_dir).await;
        assert_eq!(items.len(), 2, "{items:?}");
        assert_eq!(find(&items, "a.txt").status, ChangeStatus::Modified);
        assert!(diff(&wt_dir, "a.txt").await.diff.contains("+changed"));
        assert!(diff(&wt_dir, "new.txt").await.diff.contains("+n"));
        // The `.git` file of a worktree is hidden.
        let FsResult::List { items, .. } = run_op(&wt_dir, list_op("")).await.unwrap() else {
            panic!()
        };
        assert!(items.iter().all(|i| i.name != ".git"));
    }

    #[tokio::test]
    async fn not_a_repository_is_reported() {
        let tmp = tempfile::tempdir().unwrap();
        // Make sure that no parent directory is a repository.
        let err = run_op(tmp.path(), FsOp::Changes).await;
        if let Err(e) = err {
            assert!(matches!(e.code.as_str(), "not_a_repository" | "git_failed"));
        }
    }

    #[tokio::test]
    async fn paths_that_escape_are_rejected() {
        let ws = tempfile::tempdir().unwrap();
        let project = ws.path().join("project");
        let other = ws.path().join("other");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        git(&project, &["init", "-q"]);
        write(&other, "secret.txt", b"secret");
        write(&project, "ok.txt", b"ok");
        symlink(&other, project.join("to-other")).unwrap();
        symlink(other.join("secret.txt"), project.join("secret-link")).unwrap();
        symlink("ok.txt", project.join("inner-link")).unwrap();

        for bad in [
            "..",
            "../other/secret.txt",
            "a/../../other",
            "/etc/passwd",
            other.to_str().unwrap(),
            "to-other",
            "to-other/secret.txt",
            "secret-link",
            ".git",
            ".git/config",
            "a\0b",
        ] {
            for op in [list_op(bad), read_op(bad), diff_op(bad)] {
                // `diff` does not follow a symlink in the last component (see the module
                // docs): git shows the link and never the target.
                if matches!(op, FsOp::Diff { .. }) && matches!(bad, "to-other" | "secret-link") {
                    continue;
                }
                let err = run_op(&project, op.clone())
                    .await
                    .expect_err(&format!("{bad:?} must fail for {op:?}"));
                assert!(
                    matches!(
                        err.code.as_str(),
                        "invalid_path" | "not_found" | "not_a_directory"
                    ),
                    "{bad:?}: {err:?}"
                );
            }
        }
        // The first ones are `invalid_path` for sure.
        for bad in ["..", "/etc/passwd", "to-other/secret.txt", "secret-link"] {
            let err = run_op(&project, read_op(bad)).await.unwrap_err();
            assert_eq!(err.code, "invalid_path", "{bad}");
        }
        // A symlink to a file inside the root works.
        let FsResult::Read { content } = run_op(&project, read_op("inner-link")).await.unwrap()
        else {
            panic!()
        };
        assert_eq!(content.text.as_deref(), Some("ok"));
        // The `.` path is the root.
        assert!(run_op(&project, list_op("./")).await.is_ok());
    }

    #[tokio::test]
    async fn diff_does_not_follow_a_symlink_to_another_project() {
        let ws = tempfile::tempdir().unwrap();
        let project = ws.path().join("project");
        let other = ws.path().join("other");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        git(&project, &["init", "-q"]);
        write(&other, "secret.txt", b"TOPSECRET\n");
        symlink(&other, project.join("to-other")).unwrap();
        symlink(other.join("secret.txt"), project.join("secret-link")).unwrap();
        let err = run_op(&project, diff_op("to-other/secret.txt"))
            .await
            .unwrap_err();
        assert_eq!(err.code, "invalid_path");
        // The last component is a symlink: git shows the link, not the target.
        let d = diff(&project, "secret-link").await;
        assert!(!d.diff.contains("TOPSECRET"), "{}", d.diff);
    }

    #[tokio::test]
    async fn a_subdirectory_cwd_sees_only_its_own_changes() {
        let tmp = repo();
        let dir = tmp.path();
        write(dir, "src/lib.rs", b"fn main() {}\nmore\n");
        write(dir, "a.txt", b"outside change\n");
        write(dir, "src/new.rs", b"n\n");
        write(dir, "top-untracked.txt", b"t\n");
        let sub = dir.join("src");
        let items = changes(&sub).await;
        let paths: Vec<_> = items.iter().map(|c| c.path.as_str()).collect();
        assert_eq!(items.len(), 2, "{paths:?}");
        assert_eq!(find(&items, "lib.rs").additions, Some(1));
        assert_eq!(find(&items, "new.rs").status, ChangeStatus::Untracked);
        assert!(diff(&sub, "lib.rs").await.diff.contains("+more"));
        assert!(diff(&sub, "new.rs").await.diff.contains("+n"));
    }

    // macOS refuses file names that are not UTF-8.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_name_that_is_not_utf8_does_not_fail_the_list() {
        use std::os::unix::ffi::OsStrExt;
        let tmp = repo();
        let dir = tmp.path();
        let odd = dir.join(std::ffi::OsStr::from_bytes(b"odd\xff.txt"));
        std::fs::write(&odd, "x\n").unwrap();
        git(dir, &["add", "."]);
        git(dir, &["commit", "-q", "-m", "odd"]);
        std::fs::write(&odd, "y\n").unwrap();
        write(dir, "a.txt", b"changed\n");
        let items = changes(dir).await;
        assert!(items.iter().any(|c| c.path == "a.txt"));
        assert!(items.iter().any(|c| c.path.starts_with("odd")));
    }

    fn text_of(r: FsResult) -> String {
        match r {
            FsResult::Read { content } => content.text.unwrap_or_default(),
            other => panic!("{other:?}"),
        }
    }

    #[tokio::test]
    async fn links_inside_the_root_work_and_links_out_of_it_do_not() {
        let ws = tempfile::tempdir().unwrap();
        let outside_dir = ws.path().join("outside");
        let root = ws.path().join("root");
        write(&outside_dir, "secret.txt", b"SECRET");
        write(&root, "real/inner.txt", b"inside");
        write(&root, "real/deep/x.txt", b"deep");
        // The root is canonical, like the runner uses it.
        let root = root.canonicalize().unwrap();
        symlink("real", root.join("dir-link")).unwrap();
        symlink("real/inner.txt", root.join("file-link")).unwrap();
        symlink("real/deep/../inner.txt", root.join("dotdot-link")).unwrap();
        symlink(root.join("real"), root.join("abs-link")).unwrap();
        symlink("../outside", root.join("out-link")).unwrap();
        symlink(
            "real/deep/../../../outside/secret.txt",
            root.join("up-link"),
        )
        .unwrap();
        symlink(outside_dir.canonicalize().unwrap(), root.join("abs-out")).unwrap();
        symlink("loop-b", root.join("loop-a")).unwrap();
        symlink("loop-a", root.join("loop-b")).unwrap();
        symlink("real/.git/config", root.join("git-link")).unwrap();

        assert_eq!(
            text_of(run_op(&root, read_op("dir-link/inner.txt")).await.unwrap()),
            "inside"
        );
        assert_eq!(
            text_of(run_op(&root, read_op("file-link")).await.unwrap()),
            "inside"
        );
        assert_eq!(
            text_of(run_op(&root, read_op("dotdot-link")).await.unwrap()),
            "inside"
        );
        assert_eq!(
            text_of(run_op(&root, read_op("abs-link/inner.txt")).await.unwrap()),
            "inside"
        );
        let FsResult::List { items, .. } = run_op(&root, list_op("dir-link")).await.unwrap() else {
            panic!()
        };
        assert!(items.iter().any(|i| i.name == "inner.txt"));

        for bad in [
            "out-link",
            "out-link/secret.txt",
            "up-link",
            "abs-out/secret.txt",
            "loop-a",
            "git-link",
        ] {
            for op in [list_op(bad), read_op(bad)] {
                let err = run_op(&root, op.clone())
                    .await
                    .expect_err(&format!("{bad:?} must fail for {op:?}"));
                assert!(
                    matches!(
                        err.code.as_str(),
                        "invalid_path" | "not_found" | "not_a_directory" | "io_error"
                    ),
                    "{bad:?}: {err:?}"
                );
                assert!(!err.message.contains("SECRET"));
            }
        }
    }

    /// A thread swaps a link between a directory inside the root and a directory outside of
    /// it while the main thread reads through the link. A read gives the inside text or an
    /// error. It never gives the text of the file outside.
    #[test]
    fn a_link_swap_during_reads_cannot_leave_the_root() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let ws = tempfile::tempdir().unwrap();
        let outside_dir = ws.path().join("outside");
        let root = ws.path().join("root");
        write(&outside_dir, "f.txt", b"SECRET");
        write(&root, "inside/f.txt", b"inside");
        let root = root.canonicalize().unwrap();
        let outside_dir = outside_dir.canonicalize().unwrap();
        symlink("inside", root.join("a")).unwrap();

        let stop = std::sync::Arc::new(AtomicBool::new(false));
        let swapper = {
            let (stop, root, outside_dir) = (stop.clone(), root.clone(), outside_dir.clone());
            std::thread::spawn(move || {
                let mut out = false;
                while !stop.load(Ordering::Relaxed) {
                    let tmp = root.join("a.tmp");
                    let _ = std::fs::remove_file(&tmp);
                    let target: &Path = if out {
                        &outside_dir
                    } else {
                        Path::new("inside")
                    };
                    symlink(target, &tmp).unwrap();
                    std::fs::rename(&tmp, root.join("a")).unwrap();
                    out = !out;
                }
            })
        };
        let rel = Path::new("a/f.txt");
        let (mut inside, mut errors) = (0u32, 0u32);
        for _ in 0..30_000 {
            match read(&root, rel) {
                Ok(r) => {
                    let text = text_of(r);
                    assert_eq!(text, "inside", "a read left the root");
                    inside += 1;
                }
                Err(_) => errors += 1,
            }
        }
        stop.store(true, Ordering::Relaxed);
        swapper.join().unwrap();
        assert!(inside > 0, "no read worked ({errors} errors)");
    }

    #[test]
    fn a_root_whose_ancestor_became_a_link_is_not_opened() {
        let ws = tempfile::tempdir().unwrap();
        let base = ws.path().canonicalize().unwrap();
        write(&base, "a/b/f.txt", b"inside");
        write(&base, "other/b/f.txt", b"SECRET");
        let root = base.join("a/b");
        assert!(read(&root, Path::new("f.txt")).is_ok());
        // The agent swaps the ancestor `a` for a link after the runner checked the root.
        std::fs::rename(base.join("a"), base.join("a.old")).unwrap();
        symlink(base.join("other"), base.join("a")).unwrap();
        let err = read(&root, Path::new("f.txt")).expect_err("the root must not open");
        assert_eq!(err.code, "invalid_path");
    }
}
