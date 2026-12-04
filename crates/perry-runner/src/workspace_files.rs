//! Read and search the files under a root (WI-154, design-v9 section 12.1).
//!
//! The server names the root (a session worktree or a project checkout) from its database. The
//! model gives only a relative path. This module never reads outside the root:
//!
//! - A path must be relative. It has no NUL, no `..` part and no prefix.
//! - The root and the target are resolved with `canonicalize`. The target must be inside the
//!   resolved root, so a link that points outside gives `invalid_input`.
//! - A search does not follow links at all. It skips each link.
//!
//! Known limit: a link that another process replaces between the check and the open can still
//! point outside. The root is a worktree that the agent of the same workspace controls, so the
//! agent of a workspace can only reach files that it can reach already. The check protects
//! against a link that is already there, and against a mistake of the model.
//!
//! The functions are blocking. The caller runs them in a blocking task. A search checks its
//! time budget at each entry and at each 256 lines, so it ends alone.

use std::fs::File;
use std::io::{BufRead, BufReader, Read};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::daemon::OpError;
use crate::thread_search::{Query, parse_query, snippet};

/// The most entries of a directory list.
pub const LIST_MAX: usize = 500;
/// The default and the largest number of lines of a file page.
pub const DEFAULT_LINES: usize = 400;
pub const MAX_LINES: usize = 2000;
/// The most bytes of text in a file page.
pub const PAGE_BYTES: usize = 256 * 1024;
/// A search skips a file that is larger than this.
pub const SEARCH_FILE_MAX: u64 = 1024 * 1024;
/// The default and the largest number of hits.
pub const DEFAULT_HITS: usize = 50;
pub const MAX_HITS: usize = 200;
/// The time that a search may use. The server stops after 5 seconds.
pub const SEARCH_BUDGET: Duration = Duration::from_millis(3500);
/// The number of bytes that a page reads to count the lines of a file. A larger file gives no
/// total.
const COUNT_BYTES: usize = 64 * 1024 * 1024;
/// A file is binary when its first bytes have a NUL.
const SNIFF_BYTES: usize = 8192;

fn invalid(message: impl Into<String>) -> OpError {
    OpError::new("invalid_input", message)
}

fn io_error(e: std::io::Error) -> OpError {
    match e.kind() {
        std::io::ErrorKind::NotFound => OpError::new("not_found", "no such file or directory"),
        _ => OpError::new("io_error", e.to_string()),
    }
}

/// Check a relative path. Returns its parts (empty for the root).
pub fn relative_parts(path: &str) -> Result<PathBuf, OpError> {
    if path.contains('\0') {
        return Err(invalid("the path has a NUL character"));
    }
    let mut out = PathBuf::new();
    for part in Path::new(path).components() {
        match part {
            Component::Normal(name) => out.push(name),
            Component::CurDir => {}
            Component::ParentDir => return Err(invalid("the path must not have a \"..\" part")),
            Component::RootDir | Component::Prefix(_) => {
                return Err(invalid("the path must be relative to the root"));
            }
        }
    }
    Ok(out)
}

/// The path of the answer: relative, with `/` as the separator, `""` for the root.
fn display(rel: &Path) -> String {
    rel.components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("/")
}

/// The resolved root and the resolved target. The target is inside the root.
fn resolve(root: &Path, rel: &Path) -> Result<(PathBuf, PathBuf), OpError> {
    let real_root = std::fs::canonicalize(root)
        .map_err(|_| OpError::new("not_found", "the root of the files does not exist"))?;
    let real = std::fs::canonicalize(real_root.join(rel)).map_err(io_error)?;
    if !real.starts_with(&real_root) {
        return Err(invalid("the path leads outside the root"));
    }
    Ok((real_root, real))
}

/// What one line read gave.
struct LineRead {
    /// The bytes that the line used in the file, with its newline.
    bytes: usize,
}

/// Read one line into `buf`. The buffer keeps at most `cap` bytes; the rest of the line is read
/// and dropped, so a huge line never uses much memory. `None` at the end of the file.
fn read_line(
    reader: &mut impl BufRead,
    buf: &mut Vec<u8>,
    cap: usize,
) -> std::io::Result<Option<LineRead>> {
    buf.clear();
    let mut total = 0usize;
    loop {
        let chunk = reader.fill_buf()?;
        if chunk.is_empty() {
            return Ok((total > 0).then_some(LineRead { bytes: total }));
        }
        let newline = chunk.iter().position(|&b| b == b'\n');
        let take = newline.map_or(chunk.len(), |i| i + 1);
        let copy = take.min(cap.saturating_sub(buf.len()));
        buf.extend_from_slice(&chunk[..copy]);
        reader.consume(take);
        total += take;
        if newline.is_some() {
            return Ok(Some(LineRead { bytes: total }));
        }
    }
}

/// The text of a line buffer: lossy UTF-8, without the line end.
fn line_text(buf: &[u8]) -> String {
    String::from_utf8_lossy(buf)
        .trim_end_matches(['\n', '\r'])
        .to_owned()
}

/// Whether the start of a file shows binary data (a NUL byte).
fn is_binary(file: &mut File) -> std::io::Result<bool> {
    let mut head = vec![0u8; SNIFF_BYTES];
    let mut filled = 0;
    while filled < head.len() {
        let n = file.read(&mut head[filled..])?;
        if n == 0 {
            break;
        }
        filled += n;
    }
    Ok(head[..filled].contains(&0))
}

/// Cut a string to at most `max` bytes at a character boundary.
fn cut_to(text: &mut String, max: usize) {
    if text.len() <= max {
        return;
    }
    let mut end = max;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text.truncate(end);
}

fn list_directory(real: &Path, rel: &Path) -> Result<Value, OpError> {
    let mut entries: Vec<(String, &'static str, Option<u64>)> = Vec::new();
    for entry in std::fs::read_dir(real).map_err(io_error)? {
        let entry = entry.map_err(io_error)?;
        // The kind comes from the link itself. A link is not followed to classify it.
        let Ok(meta) = std::fs::symlink_metadata(entry.path()) else {
            continue;
        };
        let kind = if meta.file_type().is_symlink() {
            "link"
        } else if meta.is_dir() {
            "dir"
        } else {
            "file"
        };
        let size = (kind == "file").then(|| meta.len());
        entries.push((entry.file_name().to_string_lossy().into_owned(), kind, size));
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    let total = entries.len();
    entries.truncate(LIST_MAX);
    Ok(json!({
        "kind": "dir",
        "path": display(rel),
        "entries": entries.iter().map(|(name, kind, size)| {
            let mut e = json!({"name": name, "kind": kind});
            if let Some(size) = size {
                e["size"] = json!(size);
            }
            e
        }).collect::<Vec<_>>(),
        "total_entries": total,
        "truncated": total > LIST_MAX,
    }))
}

fn read_file_page(
    real: &Path,
    rel: &Path,
    offset: Option<usize>,
    limit: Option<usize>,
    count_limit: usize,
) -> Result<Value, OpError> {
    let offset = offset.unwrap_or(1);
    if offset == 0 {
        return Err(invalid("offset starts at 1"));
    }
    let limit = limit.unwrap_or(DEFAULT_LINES);
    if limit == 0 {
        return Err(invalid("limit must be at least 1"));
    }
    let limit = limit.min(MAX_LINES);
    // A FIFO or a device can block the open for ever: only a regular file is opened.
    let meta = std::fs::metadata(real).map_err(io_error)?;
    if !meta.is_file() {
        return Err(invalid("the path is not a regular file or a directory"));
    }
    let size = meta.len();
    let mut file = File::open(real).map_err(io_error)?;
    if is_binary(&mut file).map_err(io_error)? {
        return Ok(json!({
            "kind": "binary",
            "path": display(rel),
            "size": size,
        }));
    }
    let mut file = File::open(real).map_err(io_error)?;
    let mut reader = BufReader::new(&mut file);
    let mut buf = Vec::new();
    let mut lines: Vec<String> = Vec::new();
    let mut text_bytes = 0usize;
    let mut number = 0usize;
    let mut scanned = 0usize;
    let mut open = true;
    let mut next_offset: Option<usize> = None;
    let total: Option<usize> = loop {
        let Some(read) = read_line(&mut reader, &mut buf, PAGE_BYTES).map_err(io_error)? else {
            break Some(number);
        };
        number += 1;
        scanned += read.bytes;
        if open && number >= offset {
            let mut text = line_text(&buf);
            let too_long = read.bytes > PAGE_BYTES;
            if lines.len() >= limit || (!lines.is_empty() && text_bytes + text.len() > PAGE_BYTES) {
                // This line is the first that the page does not have.
                next_offset = Some(number);
                open = false;
            } else {
                if too_long || text.len() > PAGE_BYTES {
                    cut_to(&mut text, PAGE_BYTES);
                    text.push_str(" [line cut]");
                }
                text_bytes += text.len() + 1;
                lines.push(text);
            }
        }
        if scanned > count_limit {
            // The scan limit also holds before the page is full. The next call goes on from the
            // next line.
            if open {
                next_offset = Some(number + 1);
            }
            break None;
        }
    };
    Ok(json!({
        "kind": "file",
        "path": display(rel),
        "size": size,
        "offset": offset,
        "lines": lines,
        "total_lines": total,
        "next_offset": next_offset,
    }))
}

/// Search the files under `start` (inside `real_root`). Returns the hits and whether the search
/// stopped early because of its time budget.
fn search_files(
    real_root: &Path,
    start: &Path,
    query: &Query,
    limit: usize,
    deadline: Instant,
) -> Result<Value, OpError> {
    let mut hits: Vec<Value> = Vec::new();
    let mut incomplete = false;
    let mut limit_reached = false;
    let mut files_searched = 0usize;
    let mut skipped_large = 0usize;
    let keep = start.to_path_buf();
    // The walk starts at the root, so the `.gitignore` files above `start` apply. It enters
    // only the directories that lead to `start` and the ones below it.
    let walker = ignore::WalkBuilder::new(real_root)
        .hidden(false)
        .parents(false)
        .ignore(false)
        .git_global(false)
        .git_ignore(true)
        .git_exclude(true)
        .require_git(false)
        .follow_links(false)
        .sort_by_file_name(|a, b| a.cmp(b))
        .filter_entry(move |entry| {
            entry.file_name() != ".git"
                && (entry.path().starts_with(&keep) || keep.starts_with(entry.path()))
        })
        .build();
    let mut buf = Vec::new();
    'walk: for entry in walker {
        if Instant::now() >= deadline {
            incomplete = true;
            break;
        }
        let Ok(entry) = entry else { continue };
        let Some(kind) = entry.file_type() else {
            continue;
        };
        // A link and a special file are skipped. A search never follows a link.
        if !kind.is_file() || !entry.path().starts_with(start) {
            continue;
        }
        let Ok(meta) = entry.metadata() else { continue };
        if meta.len() > SEARCH_FILE_MAX {
            skipped_large += 1;
            continue;
        }
        let Ok(mut file) = File::open(entry.path()) else {
            continue;
        };
        if is_binary(&mut file).unwrap_or(true) {
            continue;
        }
        let Ok(mut file) = File::open(entry.path()) else {
            continue;
        };
        files_searched += 1;
        let rel = entry
            .path()
            .strip_prefix(real_root)
            .map(display)
            .unwrap_or_default();
        let mut reader = BufReader::new(&mut file);
        let mut number = 0usize;
        loop {
            let Ok(Some(_)) = read_line(&mut reader, &mut buf, SEARCH_FILE_MAX as usize) else {
                break;
            };
            number += 1;
            if number % 256 == 0 && Instant::now() >= deadline {
                incomplete = true;
                break 'walk;
            }
            let text = line_text(&buf);
            if let Some(at) = query.find(&text) {
                hits.push(json!({"path": rel, "line": number, "text": snippet(&text, at)}));
                if hits.len() >= limit {
                    limit_reached = true;
                    break 'walk;
                }
            }
        }
    }
    Ok(json!({
        "kind": "search",
        "path": display(start.strip_prefix(real_root).unwrap_or(Path::new(""))),
        "hits": hits,
        "incomplete": incomplete,
        "limit_reached": limit_reached,
        "files_searched": files_searched,
        "skipped_large": skipped_large,
    }))
}

/// Run one request: list a directory, read a file page, or search (when `query` is set).
/// Blocking.
pub fn run_blocking(
    root: &Path,
    path: &str,
    query: Option<&str>,
    offset: Option<usize>,
    limit: Option<usize>,
    budget: Duration,
) -> Result<Value, OpError> {
    let deadline = Instant::now() + budget;
    let rel = relative_parts(path)?;
    let parsed = match query {
        Some(q) => Some(parse_query(q).map_err(invalid)?),
        None => None,
    };
    let (real_root, real) = resolve(root, &rel)?;
    if let Some(query) = parsed {
        let limit = limit.unwrap_or(DEFAULT_HITS).clamp(1, MAX_HITS);
        return search_files(&real_root, &real, &query, limit, deadline);
    }
    if real.is_dir() {
        list_directory(&real, &rel)
    } else {
        read_file_page(&real, &rel, offset, limit, COUNT_BYTES)
    }
}

/// The async form: it runs [`run_blocking`] in a blocking task.
pub async fn run(
    root: &Path,
    path: &str,
    query: Option<&str>,
    offset: Option<usize>,
    limit: Option<usize>,
    budget: Duration,
) -> Result<Value, OpError> {
    let root = root.to_path_buf();
    let path = path.to_owned();
    let query = query.map(str::to_owned);
    tokio::task::spawn_blocking(move || {
        run_blocking(&root, &path, query.as_deref(), offset, limit, budget)
    })
    .await
    .map_err(|e| OpError::new("internal", e.to_string()))?
}

/// Like [`run`], and the root must be inside `ws_root` (the workspace container). The server
/// names the root, so this is a second check: a root outside the container is refused.
pub async fn run_in(
    ws_root: &Path,
    root: &str,
    path: &str,
    query: Option<&str>,
    offset: Option<usize>,
    limit: Option<usize>,
    budget: Duration,
) -> Result<Value, OpError> {
    let root = Path::new(root);
    let inside = match (
        tokio::fs::canonicalize(root).await,
        tokio::fs::canonicalize(ws_root).await,
    ) {
        (Ok(real), Ok(base)) => real.starts_with(base),
        (Err(e), _) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(OpError::new(
                "not_found",
                "the root of the files does not exist",
            ));
        }
        _ => false,
    };
    if !inside {
        return Err(invalid("the root is not inside the workspace"));
    }
    run(root, path, query, offset, limit, budget).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run_for(root: &Path, path: &str) -> Result<Value, OpError> {
        run_blocking(root, path, None, None, None, SEARCH_BUDGET)
    }

    fn find(root: &Path, path: &str, query: &str) -> Value {
        run_blocking(root, path, Some(query), None, None, SEARCH_BUDGET).unwrap()
    }

    fn write(root: &Path, name: &str, text: &str) {
        let path = root.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn numbered(count: usize) -> String {
        (1..=count).map(|n| format!("line {n}\n")).collect()
    }

    #[test]
    fn a_file_page_has_lines_and_a_next_offset() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "a.txt", &numbered(10));
        let page =
            run_blocking(dir.path(), "a.txt", None, Some(3), Some(4), SEARCH_BUDGET).unwrap();
        assert_eq!(page["kind"], "file");
        assert_eq!(
            page["lines"],
            json!(["line 3", "line 4", "line 5", "line 6"])
        );
        assert_eq!(page["total_lines"], 10);
        assert_eq!(page["next_offset"], 7);
        let page =
            run_blocking(dir.path(), "a.txt", None, Some(7), Some(4), SEARCH_BUDGET).unwrap();
        assert_eq!(page["lines"].as_array().unwrap().len(), 4);
        assert_eq!(page["next_offset"], Value::Null);
        // An offset after the end gives no line and the total.
        let page = run_blocking(dir.path(), "a.txt", None, Some(50), None, SEARCH_BUDGET).unwrap();
        assert_eq!(page["lines"], json!([]));
        assert_eq!(page["total_lines"], 10);
        // The default is 400 lines and the limit is 2000.
        write(dir.path(), "big.txt", &numbered(3000));
        let page = run_for(dir.path(), "big.txt").unwrap();
        assert_eq!(page["lines"].as_array().unwrap().len(), DEFAULT_LINES);
        assert_eq!(page["next_offset"], 401);
        let page =
            run_blocking(dir.path(), "big.txt", None, None, Some(9999), SEARCH_BUDGET).unwrap();
        assert_eq!(page["lines"].as_array().unwrap().len(), MAX_LINES);
        assert_eq!(page["next_offset"], 2001);
        assert_eq!(page["total_lines"], 3000);
        let err =
            run_blocking(dir.path(), "a.txt", None, Some(0), None, SEARCH_BUDGET).unwrap_err();
        assert_eq!(err.code, "invalid_input");
    }

    #[test]
    fn a_page_stops_at_the_byte_limit_and_a_long_line_advances() {
        let dir = tempfile::tempdir().unwrap();
        // 3 lines of 100 KiB: two fit in 256 KiB, the third does not.
        let long = "x".repeat(100 * 1024);
        write(
            dir.path(),
            "a.txt",
            &format!("{long}\n{long}\n{long}\nend\n"),
        );
        let page = run_for(dir.path(), "a.txt").unwrap();
        assert_eq!(page["lines"].as_array().unwrap().len(), 2);
        assert_eq!(page["next_offset"], 3);
        assert_eq!(page["total_lines"], 4);
        // One line over the limit is cut, and the next offset moves on.
        let huge = "y".repeat(PAGE_BYTES * 2);
        write(dir.path(), "b.txt", &format!("{huge}\nafter\n"));
        let page = run_for(dir.path(), "b.txt").unwrap();
        let lines = page["lines"].as_array().unwrap();
        assert_eq!(lines.len(), 1);
        assert!(lines[0].as_str().unwrap().ends_with("[line cut]"));
        assert!(lines[0].as_str().unwrap().len() <= PAGE_BYTES + 20);
        assert_eq!(page["next_offset"], 2);
    }

    #[test]
    fn the_scan_limit_holds_before_the_page_is_full() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "a.txt", &numbered(100));
        let path = dir.path().join("a.txt");
        // Each line has 7 or 8 bytes: a limit of 40 bytes stops the scan after 6 lines.
        let page = read_file_page(&path, Path::new("a.txt"), Some(1), Some(50), 40).unwrap();
        assert_eq!(page["lines"].as_array().unwrap().len(), 6);
        assert_eq!(page["total_lines"], Value::Null);
        assert_eq!(page["next_offset"], 7);
        // An offset behind the limit gives no line, and the next offset moves on.
        let page = read_file_page(&path, Path::new("a.txt"), Some(50), Some(5), 40).unwrap();
        assert_eq!(page["lines"], json!([]));
        assert_eq!(page["total_lines"], Value::Null);
        assert_eq!(page["next_offset"], 7);
    }

    #[cfg(unix)]
    #[test]
    fn a_fifo_is_refused_and_not_opened() {
        let dir = tempfile::tempdir().unwrap();
        let fifo = dir.path().join("pipe");
        let status = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap();
        assert!(status.success());
        assert_eq!(
            run_for(dir.path(), "pipe").unwrap_err().code,
            "invalid_input"
        );
        // A search skips it too.
        write(dir.path(), "a.txt", "needle\n");
        let found = find(dir.path(), "", "needle");
        assert_eq!(found["hits"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn a_directory_gives_a_list_with_a_limit() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "src/main.rs", "fn main() {}\n");
        write(dir.path(), "README.md", "hello\n");
        let list = run_for(dir.path(), "").unwrap();
        assert_eq!(list["kind"], "dir");
        assert_eq!(
            list["entries"][0],
            json!({"name": "README.md", "kind": "file", "size": 6})
        );
        assert_eq!(list["entries"][1], json!({"name": "src", "kind": "dir"}));
        assert_eq!(list["truncated"], false);
        assert_eq!(run_for(dir.path(), ".").unwrap()["kind"], "dir");
        assert_eq!(
            run_for(dir.path(), "src").unwrap()["entries"][0]["name"],
            "main.rs"
        );
        for n in 0..(LIST_MAX + 5) {
            write(dir.path(), &format!("many/f{n:04}"), "");
        }
        let list = run_for(dir.path(), "many").unwrap();
        assert_eq!(list["entries"].as_array().unwrap().len(), LIST_MAX);
        assert_eq!(list["total_entries"], LIST_MAX + 5);
        assert_eq!(list["truncated"], true);
    }

    #[test]
    fn a_binary_file_gives_a_note() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.bin"), [1u8, 2, 0, 3]).unwrap();
        let page = run_for(dir.path(), "a.bin").unwrap();
        assert_eq!(page["kind"], "binary");
        assert_eq!(page["size"], 4);
        assert!(page.get("lines").is_none());
        // Bad UTF-8 without a NUL is read as text with the replacement character.
        std::fs::write(dir.path().join("b.txt"), [b'a', 0xff, b'b', b'\n']).unwrap();
        let page = run_for(dir.path(), "b.txt").unwrap();
        assert_eq!(page["kind"], "file");
        assert_eq!(page["lines"][0], "a\u{fffd}b");
    }

    #[test]
    fn paths_that_leave_the_root_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        std::fs::create_dir(&root).unwrap();
        write(dir.path(), "secret.txt", "secret\n");
        write(&root, "ok.txt", "ok\n");
        for bad in ["../secret.txt", "a/../../secret.txt", "/etc/passwd", "a\0b"] {
            let err = run_for(&root, bad).unwrap_err();
            assert_eq!(err.code, "invalid_input", "{bad:?}");
        }
        assert_eq!(run_for(&root, "./ok.txt").unwrap()["kind"], "file");
        assert_eq!(run_for(&root, "nothing").unwrap_err().code, "not_found");
        let err = run_for(&dir.path().join("gone"), "").unwrap_err();
        assert_eq!(err.code, "not_found");
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            symlink(dir.path().join("secret.txt"), root.join("out.txt")).unwrap();
            symlink(dir.path(), root.join("outdir")).unwrap();
            symlink(root.join("ok.txt"), root.join("in.txt")).unwrap();
            assert_eq!(run_for(&root, "out.txt").unwrap_err().code, "invalid_input");
            assert_eq!(run_for(&root, "outdir").unwrap_err().code, "invalid_input");
            assert_eq!(
                run_for(&root, "outdir/secret.txt").unwrap_err().code,
                "invalid_input"
            );
            // A link that ends inside the root is fine, and the list shows it as a link.
            assert_eq!(run_for(&root, "in.txt").unwrap()["lines"][0], "ok");
            let list = run_for(&root, "").unwrap();
            let kinds: Vec<_> = list["entries"]
                .as_array()
                .unwrap()
                .iter()
                .map(|e| {
                    (
                        e["name"].as_str().unwrap().to_owned(),
                        e["kind"].as_str().unwrap().to_owned(),
                    )
                })
                .collect();
            assert!(kinds.contains(&("outdir".into(), "link".into())));
            assert!(kinds.contains(&("ok.txt".into(), "file".into())));
            // A search skips each link: no hit from the outside file.
            let found = find(&root, "", "secret");
            assert_eq!(found["hits"], json!([]));
        }
    }

    #[test]
    fn a_search_finds_words_and_phrases_by_line() {
        let dir = tempfile::tempdir().unwrap();
        write(
            dir.path(),
            "src/a.rs",
            "fn Café() {}\nlet other = 1;\nthe quick brown fox\n",
        );
        write(dir.path(), "src/b.rs", "quick\nbrown fox quick\n");
        write(dir.path(), "top.txt", "cafe latte\n");
        let found = find(dir.path(), "", "cafe");
        let hits = found["hits"].as_array().unwrap();
        assert_eq!(hits.len(), 2);
        assert_eq!(
            hits[0],
            json!({"path": "src/a.rs", "line": 1, "text": "fn Café() {}"})
        );
        assert_eq!(hits[1]["path"], "top.txt");
        // A phrase must be in order on one line.
        let found = find(dir.path(), "", "\"brown fox\"");
        assert_eq!(found["hits"].as_array().unwrap().len(), 2);
        let found = find(dir.path(), "", "\"fox brown\"");
        assert_eq!(found["hits"], json!([]));
        // Words may be in any order.
        let found = find(dir.path(), "src", "fox quick");
        assert_eq!(found["hits"].as_array().unwrap().len(), 2);
        assert_eq!(found["hits"][0]["path"], "src/a.rs");
        assert_eq!(found["hits"][0]["line"], 3);
        assert_eq!(found["hits"][1]["path"], "src/b.rs");
        assert_eq!(found["hits"][1]["line"], 2);
        // A path that names one file searches that file.
        let found = find(dir.path(), "top.txt", "latte");
        assert_eq!(found["hits"].as_array().unwrap().len(), 1);
        assert_eq!(found["path"], "top.txt");
        assert_eq!(found["incomplete"], false);
        // A bad query is invalid input.
        let err =
            run_blocking(dir.path(), "", Some("\"open"), None, None, SEARCH_BUDGET).unwrap_err();
        assert_eq!(err.code, "invalid_input");
    }

    #[test]
    fn a_search_skips_git_ignored_binary_and_large_files() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), ".gitignore", "target/\n*.log\n!keep.log\n");
        write(dir.path(), "target/out.txt", "needle\n");
        write(dir.path(), "a.log", "needle\n");
        write(dir.path(), "keep.log", "needle\n");
        write(dir.path(), "sub/.gitignore", "local.txt\n");
        write(dir.path(), "sub/local.txt", "needle\n");
        write(dir.path(), "sub/other.txt", "needle\n");
        write(dir.path(), ".git/config", "needle\n");
        write(dir.path(), ".hidden", "needle\n");
        std::fs::write(dir.path().join("bin.dat"), b"needle\0\n").unwrap();
        let big = format!("needle\n{}", "z".repeat(SEARCH_FILE_MAX as usize + 1));
        write(dir.path(), "big.txt", &big);
        let found = find(dir.path(), "", "needle");
        let mut paths: Vec<_> = found["hits"]
            .as_array()
            .unwrap()
            .iter()
            .map(|h| h["path"].as_str().unwrap().to_owned())
            .collect();
        paths.sort();
        assert_eq!(paths, [".hidden", "keep.log", "sub/other.txt"]);
        assert_eq!(found["skipped_large"], 1);
        // The ignore file of the root applies when the search starts in a subdirectory.
        write(dir.path(), "sub/a.log", "needle\n");
        let found = find(dir.path(), "sub", "needle");
        let paths: Vec<_> = found["hits"]
            .as_array()
            .unwrap()
            .iter()
            .map(|h| h["path"].as_str().unwrap().to_owned())
            .collect();
        assert_eq!(paths, ["sub/other.txt"]);
    }

    #[test]
    fn a_search_stops_at_the_limit_and_at_the_budget() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "a.txt", &"needle\n".repeat(10));
        let found =
            run_blocking(dir.path(), "", Some("needle"), None, Some(3), SEARCH_BUDGET).unwrap();
        assert_eq!(found["hits"].as_array().unwrap().len(), 3);
        assert_eq!(found["limit_reached"], true);
        // The limit is at most 200.
        write(dir.path(), "b.txt", &"needle\n".repeat(300));
        let found = run_blocking(
            dir.path(),
            "b.txt",
            Some("needle"),
            None,
            Some(1000),
            SEARCH_BUDGET,
        )
        .unwrap();
        assert_eq!(found["hits"].as_array().unwrap().len(), MAX_HITS);
        // No time: the answer is not complete.
        let found =
            run_blocking(dir.path(), "", Some("needle"), None, None, Duration::ZERO).unwrap();
        assert_eq!(found["incomplete"], true);
        assert_eq!(found["hits"], json!([]));
    }

    #[test]
    fn a_hit_line_has_at_most_300_characters() {
        let dir = tempfile::tempdir().unwrap();
        write(
            dir.path(),
            "a.txt",
            &format!("{} needle {}\n", "a".repeat(500), "b".repeat(500)),
        );
        let found = find(dir.path(), "", "needle");
        let text = found["hits"][0]["text"].as_str().unwrap();
        assert!(text.contains("needle"));
        assert!(text.chars().count() <= 306, "{}", text.chars().count());
    }
}
