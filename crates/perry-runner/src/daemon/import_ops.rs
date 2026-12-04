//! Install an imported session (WI-129, `docs/import-format.md`).
//!
//! The server sends the files of one thread in chunks (`put`). The runner keeps them in
//! `<ws_root>/.perry/imports/<import_id>/`. The server then sends `commit`. The runner
//! rewrites the session file (the working directory in the header, the references to
//! attachments), moves the attachments to `<ws_root>/.perry/attachments/<import_id>/` and
//! publishes the session file in the session directory.
//!
//! The server sends an id (a UUID) and file names, never a path. The runner checks both and
//! treats the content as untrusted. It never overwrites a file and never follows a link.

use std::io::{BufRead, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use base64::Engine;
use perry_protocol::import::{is_valid_attachment_name, is_valid_pi_session_id};
use perry_protocol::runner::{ImportFile, ImportOp};
use serde_json::Value;
use std::collections::BTreeMap;

use super::OpError;
use super::attachment_ops::{check_id, ensure_dir, upload_dir};

/// The largest session file when the server sends no limit (the default limit of the bundle).
const MAX_SESSION_BYTES: u64 = perry_protocol::import::DEFAULT_MAX_BUNDLE_BYTES;
/// The largest attachment (the limit of the bundle).
const MAX_ATTACHMENT_BYTES: u64 = 25 * 1024 * 1024;
/// The longest line of a session file (the limit of the bundle, with room for the end).
const MAX_LINE_BYTES: usize = 8 * 1024 * 1024 + 2;
/// The most attachments of one thread (the file limit of the bundle).
const MAX_ATTACHMENTS: usize = 10_000;

const SESSION_FILE: &str = "session.jsonl";
const ATTACHMENT_DIR: &str = "att";
/// The file in the staging directory of a committed import. It holds the installed path.
const INSTALLED_MARK: &str = "installed";
/// The file in the staging directory of a replace. It exists from the moment before the new
/// file takes its place. An abort then keeps the installed attachments, because the answer
/// of the replace can be lost while the new file names them (WI-153).
const REPLACED_MARK: &str = "replaced";
/// The partial file of a session. A name of an attachment never starts with a dot.
const PART_SESSION: &str = ".part-session";
const PART_ATTACHMENT: &str = ".part";

/// The commit of two imports does not run at the same time, so the check for a free id and
/// the publish of the file are one step.
static COMMIT_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// What an operation gives back.
#[derive(Debug, PartialEq, Eq)]
pub enum Output {
    Ack,
    Imported {
        pi_session_id: String,
        pi_session_file: String,
    },
}

fn io(e: std::io::Error) -> OpError {
    OpError::new("io_error", e.to_string())
}

/// The directory that holds the staged files of all imports.
fn staging_root(ws_root: &Path) -> PathBuf {
    ws_root.join(".perry").join("imports")
}

/// Check (and make) the directories above the staging directory of `id`.
fn staging_dir(ws_root: &Path, id: &str, create: bool) -> Result<Option<PathBuf>, OpError> {
    let perry = ws_root.join(".perry");
    let root = staging_root(ws_root);
    let dir = root.join(id);
    for d in [&perry, &root, &dir] {
        if !ensure_dir(d, create)? {
            return Ok(None);
        }
    }
    Ok(Some(dir))
}

/// The path of the temporary file of a commit, in the session directory. It does not end with
/// `.jsonl`, so no session lookup finds it.
fn commit_temp(session_dir: &Path, id: &str) -> PathBuf {
    session_dir.join(format!(".import-{id}.tmp"))
}

/// Run one operation. It is blocking: call it in `spawn_blocking`.
pub fn run(ws_root: &Path, session_dir: &Path, op: ImportOp) -> Result<Output, OpError> {
    match op {
        ImportOp::Put {
            import_id,
            file,
            offset,
            data,
            last,
            max_session_bytes,
        } => {
            let session_limit = max_session_bytes.unwrap_or(MAX_SESSION_BYTES);
            put(
                ws_root,
                &import_id,
                &file,
                offset,
                &data,
                last,
                session_limit,
            )?;
            Ok(Output::Ack)
        }
        ImportOp::Commit {
            import_id,
            cwd,
            parent_session_file,
        } => commit(
            ws_root,
            session_dir,
            &import_id,
            &cwd,
            parent_session_file.as_deref(),
            &BTreeMap::new(),
            Mode::New,
        ),
        ImportOp::CommitLinked {
            import_id,
            cwd,
            parent_session_file,
            linked,
        } => commit(
            ws_root,
            session_dir,
            &import_id,
            &cwd,
            parent_session_file.as_deref(),
            &linked,
            Mode::New,
        ),
        ImportOp::CheckUnchanged {
            import_id,
            pi_session_file,
        } => {
            check_unchanged(ws_root, session_dir, &import_id, &pi_session_file)?;
            Ok(Output::Ack)
        }
        ImportOp::Replace {
            import_id,
            cwd,
            pi_session_file,
            parent_session_file,
            linked,
        } => {
            check_session_file(session_dir, &pi_session_file)?;
            commit(
                ws_root,
                session_dir,
                &import_id,
                &cwd,
                parent_session_file.as_deref(),
                &linked,
                Mode::Replace {
                    file: Path::new(&pi_session_file),
                },
            )
        }
        ImportOp::Abort {
            import_id,
            pi_session_file,
        } => {
            abort(ws_root, session_dir, &import_id, pi_session_file.as_deref())?;
            Ok(Output::Ack)
        }
    }
}

fn put(
    ws_root: &Path,
    id: &str,
    file: &ImportFile,
    offset: u64,
    data: &str,
    last: bool,
    session_limit: u64,
) -> Result<(), OpError> {
    check_id(id)?;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data)
        .map_err(|_| OpError::new("invalid_data", "the chunk is not base64"))?;
    let dir = staging_dir(ws_root, id, true)?.expect("made above");
    let (part, target, limit) = match file {
        ImportFile::Session => (
            dir.join(PART_SESSION),
            dir.join(SESSION_FILE),
            session_limit,
        ),
        ImportFile::Attachment { name } => {
            if !is_valid_attachment_name(name) {
                return Err(OpError::new("invalid_name", "the file name is not valid"));
            }
            let att = dir.join(ATTACHMENT_DIR);
            ensure_dir(&att, true)?;
            (
                att.join(PART_ATTACHMENT),
                att.join(name),
                MAX_ATTACHMENT_BYTES,
            )
        }
    };
    if std::fs::symlink_metadata(&target).is_ok() {
        return Err(OpError::new("exists", "the file was sent before"));
    }
    if offset.saturating_add(bytes.len() as u64) > limit {
        return Err(OpError::new("too_large", "the file is too large"));
    }
    let mut options = std::fs::OpenOptions::new();
    // Never follow a link at the partial file.
    options
        .write(true)
        .create(true)
        .mode(0o600)
        .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32);
    if offset == 0 {
        options.truncate(true);
    }
    let mut out = options.open(&part).map_err(io)?;
    let len = out.metadata().map_err(io)?.len();
    if len != offset {
        return Err(OpError::new(
            "bad_offset",
            format!("the file has {len} bytes, the chunk starts at {offset}"),
        ));
    }
    use std::io::Seek;
    out.seek(std::io::SeekFrom::End(0)).map_err(io)?;
    out.write_all(&bytes).map_err(io)?;
    out.flush().map_err(io)?;
    drop(out);
    if last {
        std::fs::rename(&part, &target).map_err(io)?;
    }
    Ok(())
}

/// The names of the staged attachments.
fn staged_attachments(dir: &Path) -> Result<Vec<String>, OpError> {
    let att = dir.join(ATTACHMENT_DIR);
    let mut names = Vec::new();
    let entries = match std::fs::read_dir(&att) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(names),
        Err(e) => return Err(io(e)),
    };
    for entry in entries {
        let entry = entry.map_err(io)?;
        let name = entry.file_name().to_string_lossy().into_owned();
        // A partial file stays when a chunk was missing: it is not an attachment.
        if name == PART_ATTACHMENT {
            continue;
        }
        let meta = std::fs::symlink_metadata(entry.path()).map_err(io)?;
        if !meta.is_file() || !is_valid_attachment_name(&name) {
            return Err(OpError::new("unsafe_path", "a staged file is not valid"));
        }
        names.push(name);
        if names.len() > MAX_ATTACHMENTS {
            return Err(OpError::new("too_large", "too many attachments"));
        }
    }
    Ok(names)
}

/// True when a session file of the directory has the pi session id `id`.
fn id_is_taken(session_dir: &Path, id: &str) -> Result<bool, OpError> {
    let suffix = format!("_{id}.jsonl");
    let entries = match std::fs::read_dir(session_dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(io(e)),
    };
    for entry in entries {
        if entry
            .map_err(io)?
            .file_name()
            .to_string_lossy()
            .ends_with(&suffix)
        {
            return Ok(true);
        }
    }
    Ok(false)
}

fn fresh_id() -> Result<String, OpError> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|e| OpError::new("internal", e.to_string()))?;
    Ok(uuid::Uuid::from_bytes(bytes).hyphenated().to_string())
}

/// The part of a file name that comes from the time in the header: letters, digits and `-`.
fn name_time(header: &serde_json::Map<String, Value>) -> String {
    let text = header
        .get("timestamp")
        .and_then(Value::as_str)
        .unwrap_or("imported");
    let clean: String = text
        .chars()
        .take(40)
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    if clean.is_empty() {
        "imported".to_owned()
    } else {
        clean
    }
}

/// Read one line (with its `\n`, if there is one). `None` at the end. A line that is too long
/// is an error, so a bad file cannot use all memory.
fn read_line(reader: &mut impl BufRead, buf: &mut Vec<u8>) -> Result<bool, OpError> {
    buf.clear();
    let n = reader
        .by_ref()
        .take(MAX_LINE_BYTES as u64 + 1)
        .read_until(b'\n', buf)
        .map_err(io)?;
    if buf.len() > MAX_LINE_BYTES {
        return Err(OpError::new("invalid_session", "a line is too long"));
    }
    Ok(n > 0)
}

/// Replace the references to attachments in all strings of a value. True when it changed one.
fn rewrite_refs(value: &mut Value, new_path: &dyn Fn(&str, &str) -> Option<String>) -> bool {
    match value {
        Value::String(text) => {
            let mut changed = false;
            let new = perry_protocol::import::replace_attachment_refs(text, |key, name| {
                let path = new_path(key, name);
                changed |= path.is_some();
                path
            });
            if changed {
                *text = new;
            }
            changed
        }
        Value::Array(items) => items
            .iter_mut()
            .fold(false, |c, item| rewrite_refs(item, new_path) | c),
        Value::Object(map) => map
            .values_mut()
            .fold(false, |c, item| rewrite_refs(item, new_path) | c),
        _ => false,
    }
}

/// The attachments of earlier imports that the references of a file can name (WI-133).
struct Linked<'a> {
    ws_root: &'a Path,
    /// Thread key to import id.
    map: &'a BTreeMap<String, String>,
}

/// The installed path of the attachment `name` of the import `import_id`. The file must be a
/// regular file. No part of the path can be a link, so the path stays inside the attachment
/// directory of the runner.
fn linked_path(ws_root: &Path, import_id: &str, name: &str) -> Result<PathBuf, OpError> {
    check_id(import_id)?;
    if !is_valid_attachment_name(name) {
        return Err(OpError::new(
            "invalid_input",
            "the attachment name is not valid",
        ));
    }
    let missing = || {
        OpError::new(
            "not_found",
            "an attachment that the session file names does not exist",
        )
    };
    let perry = ws_root.join(".perry");
    let root = perry.join("attachments");
    let dir = root.join(import_id);
    for part in [&perry, &root, &dir] {
        match std::fs::symlink_metadata(part) {
            Ok(meta) if meta.is_dir() => {}
            _ => return Err(missing()),
        }
    }
    let path = dir.join(name);
    match std::fs::symlink_metadata(&path) {
        Ok(meta) if meta.is_file() => Ok(path),
        _ => Err(missing()),
    }
}

/// What `write_session` found in the header.
struct Written {
    pi_session_id: String,
    file_name: String,
}

/// Write the session file for the session directory: new header, new references.
#[allow(clippy::too_many_arguments)]
fn write_session(
    source: &Path,
    temp: &Path,
    session_dir: &Path,
    cwd: &str,
    parent_session_file: Option<&str>,
    attachments_dir: &Path,
    attachments: &[String],
    linked: &Linked,
    fixed_id: Option<&str>,
) -> Result<Written, OpError> {
    let input = std::fs::File::open(source).map_err(io)?;
    let mut reader = std::io::BufReader::new(input);
    let mut line = Vec::new();
    if !read_line(&mut reader, &mut line)? {
        return Err(OpError::new("invalid_session", "the session file is empty"));
    }
    let bad_header = || OpError::new("invalid_session", "the header is not valid");
    let Value::Object(mut header) = serde_json::from_slice(&line).map_err(|_| bad_header())? else {
        return Err(bad_header());
    };
    if header.get("type").and_then(Value::as_str) != Some("session") {
        return Err(bad_header());
    }
    let id = header
        .get("id")
        .and_then(Value::as_str)
        .filter(|id| is_valid_pi_session_id(id))
        .ok_or_else(bad_header)?
        .to_owned();
    // An id that another file has gets a new id: the runner finds a file by its id.
    // A replace keeps the id of the file that it replaces.
    let id = match fixed_id {
        Some(fixed) => fixed.to_owned(),
        None if id_is_taken(session_dir, &id)? => fresh_id()?,
        None => id,
    };
    header.insert("id".to_owned(), Value::String(id.clone()));
    header.insert("cwd".to_owned(), Value::String(cwd.to_owned()));
    // The parent of a side chat or a fork is a file that the server installed before. Any
    // other value of the bundle is dropped.
    match parent_session_file {
        Some(parent) => {
            header.insert("parentSession".to_owned(), Value::String(parent.to_owned()));
        }
        None => {
            header.remove("parentSession");
        }
    }
    let file_name = format!("{}_{id}.jsonl", name_time(&header));

    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true).mode(0o600);
    let mut out = std::io::BufWriter::new(options.open(temp).map_err(io)?);
    serde_json::to_writer(&mut out, &header)
        .map_err(|e| OpError::new("internal", e.to_string()))?;
    out.write_all(b"\n").map_err(io)?;
    // A reference with a key of `linked` names the attachment of an earlier import. Any other
    // reference names an attachment of this import. The first error of a linked file stops
    // the commit after the line.
    let link_error: std::cell::RefCell<Option<OpError>> = std::cell::RefCell::new(None);
    let new_path = |key: &str, name: &str| {
        if let Some(import_id) = linked.map.get(key) {
            return match linked_path(linked.ws_root, import_id, name) {
                Ok(path) => Some(path.display().to_string()),
                Err(err) => {
                    link_error.borrow_mut().get_or_insert(err);
                    None
                }
            };
        }
        attachments
            .iter()
            .any(|a| a == name)
            .then(|| attachments_dir.join(name).display().to_string())
    };
    while read_line(&mut reader, &mut line)? {
        let body = line.strip_suffix(b"\n").unwrap_or(&line);
        let mut value: Value = serde_json::from_slice(body)
            .map_err(|_| OpError::new("invalid_session", "a line is not JSON"))?;
        let changed = rewrite_refs(&mut value, &new_path);
        if let Some(err) = link_error.borrow_mut().take() {
            return Err(err);
        }
        if changed {
            serde_json::to_writer(&mut out, &value)
                .map_err(|e| OpError::new("internal", e.to_string()))?;
        } else {
            out.write_all(body).map_err(io)?;
        }
        out.write_all(b"\n").map_err(io)?;
    }
    let file = out.into_inner().map_err(|e| io(e.into_error()))?;
    file.sync_all().map_err(io)?;
    Ok(Written {
        pi_session_id: id,
        file_name,
    })
}

fn commit(
    ws_root: &Path,
    session_dir: &Path,
    id: &str,
    cwd: &str,
    parent_session_file: Option<&str>,
    linked: &BTreeMap<String, String>,
    mode: Mode,
) -> Result<Output, OpError> {
    check_id(id)?;
    for import_id in linked.values() {
        check_id(import_id)?;
        if import_id == id {
            return Err(OpError::new(
                "invalid_input",
                "an import cannot link to itself",
            ));
        }
    }
    if !Path::new(cwd).is_absolute() || cwd.chars().any(char::is_control) {
        return Err(OpError::new("invalid_input", "cwd is not an absolute path"));
    }
    if let Some(parent) = parent_session_file {
        check_parent_file(session_dir, parent)?;
    }
    let dir = staging_dir(ws_root, id, false)?
        .ok_or_else(|| OpError::new("not_found", "nothing was sent for this import"))?;
    let source = dir.join(SESSION_FILE);
    match std::fs::symlink_metadata(&source) {
        Ok(meta) if meta.is_file() => {}
        _ => {
            return Err(OpError::new(
                "not_found",
                "the session file of this import is not complete",
            ));
        }
    }
    let attachments = staged_attachments(&dir)?;
    std::fs::create_dir_all(session_dir).map_err(io)?;
    let temp = commit_temp(session_dir, id);
    let installed = upload_dir_path(ws_root, id);
    // The cleanup after a failure removes this directory, so it must be new.
    if std::fs::symlink_metadata(&installed).is_ok() {
        return Err(OpError::new(
            "exists",
            "the attachments of this import exist",
        ));
    }
    let _lock = COMMIT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    // The check and the replace are one step: no other commit runs between them.
    if let Mode::Replace { file } = mode
        && !is_unchanged(file, &source)?
    {
        return Err(changed());
    }
    if matches!(mode, Mode::Replace { .. }) {
        std::fs::write(dir.join(REPLACED_MARK), b"").map_err(io)?;
    }

    let places = Places {
        session_dir,
        staging: &dir,
        source: &source,
        temp: &temp,
        installed: &installed,
    };
    let result = install(
        ws_root,
        &places,
        cwd,
        parent_session_file,
        &attachments,
        linked,
        mode,
    );
    // The temporary file is not needed after the publish or after a failure.
    let _ = std::fs::remove_file(&temp);
    match result {
        Ok(output) => {
            // Keep the name of the installed file, so that an abort after a lost answer can
            // still remove it. The other staged files are not needed.
            if let Output::Imported {
                pi_session_file, ..
            } = &output
            {
                let _ = std::fs::remove_file(&source);
                let _ = std::fs::remove_dir_all(dir.join(ATTACHMENT_DIR));
                // A replace writes no mark: an abort must never remove the replaced file.
                if matches!(mode, Mode::New) {
                    let _ = std::fs::write(dir.join(INSTALLED_MARK), pi_session_file);
                }
            }
            Ok(output)
        }
        Err(err) => {
            // Nothing stays: not the attachments, not the file. The staged files stay, so
            // that the server can abort (and remove them) or try again.
            let _ = std::fs::remove_dir_all(&installed);
            // The replace did not happen, so an abort may remove the attachments again.
            let _ = std::fs::remove_file(dir.join(REPLACED_MARK));
            Err(err)
        }
    }
}

/// How a commit treats the session file.
#[derive(Clone, Copy)]
enum Mode<'a> {
    /// Install a new file. It never overwrites a file.
    New,
    /// The new file takes the place of `file` (WI-153).
    Replace { file: &'a Path },
}

fn changed() -> OpError {
    OpError::new(
        "changed",
        "the session has entries that the new file does not have",
    )
}

/// The id in the header of a session file.
fn header_id(file: &Path) -> Result<String, OpError> {
    let input = std::fs::File::open(file).map_err(io)?;
    let mut reader = std::io::BufReader::new(input);
    let mut line = Vec::new();
    if !read_line(&mut reader, &mut line)? {
        return Err(OpError::new("invalid_session", "the session file is empty"));
    }
    serde_json::from_slice::<Value>(&line)
        .ok()
        .and_then(|h| h.get("id").and_then(Value::as_str).map(str::to_owned))
        .filter(|id| is_valid_pi_session_id(id))
        .ok_or_else(|| OpError::new("invalid_session", "the header is not valid"))
}

/// The entry types of an installed file that a replace does not need to keep.
///
/// - `compaction`: a digest of the writer. The new file has its own digests.
/// - `model_change` and `thinking_level_change`: pi writes them when it opens the session and
///   sets the model of the Perry row. They are no part of the conversation, and Perry sets
///   the model again at the next start of pi.
const REPLACEABLE_TYPES: &[&str] = &["compaction", "model_change", "thinking_level_change"];

/// The `type` of each entry of a session file, by `id`. The header is not an entry. With
/// `skip_replaceable`, an entry of a type in `REPLACEABLE_TYPES` is left out. A line that is
/// not an entry with an `id` and a `type` gives `None`.
fn entry_types(
    file: &Path,
    skip_replaceable: bool,
) -> Result<Option<std::collections::HashMap<String, String>>, OpError> {
    let input = std::fs::File::open(file).map_err(io)?;
    let mut reader = std::io::BufReader::new(input);
    let mut line = Vec::new();
    let mut map = std::collections::HashMap::new();
    // The header.
    if !read_line(&mut reader, &mut line)? {
        return Ok(None);
    }
    while read_line(&mut reader, &mut line)? {
        let body = line.strip_suffix(b"\n").unwrap_or(&line);
        let Ok(Value::Object(entry)) = serde_json::from_slice::<Value>(body) else {
            return Ok(None);
        };
        let (Some(id), Some(kind)) = (
            entry.get("id").and_then(Value::as_str),
            entry.get("type").and_then(Value::as_str),
        ) else {
            return Ok(None);
        };
        if skip_replaceable && REPLACEABLE_TYPES.contains(&kind) {
            continue;
        }
        map.insert(id.to_owned(), kind.to_owned());
    }
    Ok(Some(map))
}

/// True when each entry of `current`, except an entry of a type in `REPLACEABLE_TYPES`, has an
/// entry with the same `id` and `type` in `staged`. A current file that is not readable as entries is changed.
fn is_unchanged(current: &Path, staged: &Path) -> Result<bool, OpError> {
    let Some(old) = entry_types(current, true)? else {
        return Ok(false);
    };
    let Some(new) = entry_types(staged, false)? else {
        return Err(OpError::new(
            "invalid_session",
            "the staged session file is not valid",
        ));
    };
    Ok(old.iter().all(|(id, kind)| new.get(id) == Some(kind)))
}

fn check_unchanged(
    ws_root: &Path,
    session_dir: &Path,
    id: &str,
    pi_session_file: &str,
) -> Result<(), OpError> {
    check_id(id)?;
    check_session_file(session_dir, pi_session_file)?;
    let dir = staging_dir(ws_root, id, false)?
        .ok_or_else(|| OpError::new("not_found", "nothing was sent for this import"))?;
    let source = dir.join(SESSION_FILE);
    match std::fs::symlink_metadata(&source) {
        Ok(meta) if meta.is_file() => {}
        _ => {
            return Err(OpError::new(
                "not_found",
                "the session file of this import is not complete",
            ));
        }
    }
    if is_unchanged(Path::new(pi_session_file), &source)? {
        Ok(())
    } else {
        Err(changed())
    }
}

/// The installed file of a replace must be a regular file that is directly in the session
/// directory.
fn check_session_file(session_dir: &Path, file: &str) -> Result<(), OpError> {
    check_parent_file(session_dir, file).map_err(|e| {
        if e.code == "not_found" {
            OpError::new("not_found", "the session file does not exist")
        } else {
            e
        }
    })
}

/// The parent file of a commit must be a regular file that is directly in the session
/// directory. The server only sends the path that an earlier commit returned.
fn check_parent_file(session_dir: &Path, parent: &str) -> Result<(), OpError> {
    let bad = |text: &str| OpError::new("invalid_input", text);
    let path = Path::new(parent);
    if parent.chars().any(char::is_control) || path.parent() != Some(session_dir) {
        return Err(bad("the parent file is not in the session directory"));
    }
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    if !name.ends_with(".jsonl") {
        return Err(bad("the parent file is not a session file"));
    }
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() => Ok(()),
        _ => Err(OpError::new("not_found", "the parent file does not exist")),
    }
}

/// `<ws_root>/.perry/attachments/<id>`
fn upload_dir_path(ws_root: &Path, id: &str) -> PathBuf {
    ws_root.join(".perry").join("attachments").join(id)
}

#[derive(Clone, Copy)]
struct Places<'a> {
    session_dir: &'a Path,
    staging: &'a Path,
    source: &'a Path,
    temp: &'a Path,
    installed: &'a Path,
}

fn install(
    ws_root: &Path,
    places: &Places,
    cwd: &str,
    parent_session_file: Option<&str>,
    attachments: &[String],
    linked: &BTreeMap<String, String>,
    mode: Mode,
) -> Result<Output, OpError> {
    let Places {
        session_dir,
        staging,
        source,
        temp,
        installed,
    } = *places;
    // The attachments first: the session file holds their final paths.
    if !attachments.is_empty() {
        let perry = ws_root.join(".perry");
        ensure_dir(&perry, true)?;
        ensure_dir(&perry.join("attachments"), true)?;
        std::fs::create_dir(installed).map_err(|e| {
            if e.kind() == std::io::ErrorKind::AlreadyExists {
                OpError::new("exists", "the attachments of this import exist")
            } else {
                io(e)
            }
        })?;
    }
    let fixed_id = match mode {
        Mode::New => None,
        Mode::Replace { file } => Some(header_id(file)?),
    };
    let written = write_session(
        source,
        temp,
        session_dir,
        cwd,
        parent_session_file,
        installed,
        attachments,
        &Linked {
            ws_root,
            map: linked,
        },
        fixed_id.as_deref(),
    )?;
    for name in attachments {
        std::fs::rename(
            staging.join(ATTACHMENT_DIR).join(name),
            installed.join(name),
        )
        .map_err(io)?;
    }
    let dest = match mode {
        Mode::New => {
            let dest = session_dir.join(&written.file_name);
            publish(temp, &dest)?;
            dest
        }
        Mode::Replace { file } => {
            // One atomic step: the file has the old content or the new content, never a
            // part of one.
            std::fs::rename(temp, file).map_err(io)?;
            file.to_path_buf()
        }
    };
    Ok(Output::Imported {
        pi_session_id: written.pi_session_id,
        pi_session_file: dest.display().to_string(),
    })
}

/// Move `temp` to `dest` and never replace a file that exists.
fn publish(temp: &Path, dest: &Path) -> Result<(), OpError> {
    match std::fs::hard_link(temp, dest) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            Err(OpError::new("exists", "the session file exists"))
        }
        Err(_) => {
            // No hard links here (for example on some mounts). Make the destination with
            // `create_new`, which fails when the name exists, and copy the bytes.
            let mut out = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(dest)
                .map_err(|e| {
                    if e.kind() == std::io::ErrorKind::AlreadyExists {
                        OpError::new("exists", "the session file exists")
                    } else {
                        io(e)
                    }
                })?;
            let copied = std::fs::File::open(temp)
                .and_then(|mut src| std::io::copy(&mut src, &mut out))
                .and_then(|_| out.sync_all());
            if let Err(e) = copied {
                // We made `dest`, so we may remove it.
                let _ = std::fs::remove_file(dest);
                return Err(io(e));
            }
            std::fs::remove_file(temp).map_err(io)
        }
    }
}

fn abort(
    ws_root: &Path,
    session_dir: &Path,
    id: &str,
    pi_session_file: Option<&str>,
) -> Result<(), OpError> {
    check_id(id)?;
    let ignore_missing = |r: std::io::Result<()>| match r {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(io(e)),
        _ => Ok(()),
    };
    let direct = |file: &Path| {
        // Only a session file that is directly in the session directory.
        file.parent() == Some(session_dir)
            && file
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.ends_with(".jsonl") && !n.starts_with('.'))
    };
    let mut replaced = false;
    if let Some(dir) = staging_dir(ws_root, id, false)? {
        replaced = dir.join(REPLACED_MARK).exists();
        // A commit whose answer was lost: the staging directory names the installed file.
        if let Ok(text) = std::fs::read_to_string(dir.join(INSTALLED_MARK)) {
            let file = Path::new(text.trim());
            if direct(file) {
                ignore_missing(std::fs::remove_file(file))?;
            }
        }
        if replaced {
            // The new file of a replace can name the attachments. Keep them and the mark, so
            // that a repeated abort keeps them too. The sweep removes the directory later.
            ignore_missing(std::fs::remove_file(dir.join(SESSION_FILE)))?;
            ignore_missing(std::fs::remove_file(dir.join(PART_SESSION)))?;
            ignore_missing(std::fs::remove_dir_all(dir.join(ATTACHMENT_DIR)))?;
        } else {
            ignore_missing(std::fs::remove_dir_all(dir))?;
        }
    }
    if !replaced && let Some(dir) = upload_dir(ws_root, id, false)? {
        ignore_missing(std::fs::remove_dir_all(dir))?;
    }
    ignore_missing(std::fs::remove_file(commit_temp(session_dir, id)))?;
    if let Some(file) = pi_session_file {
        let file = Path::new(file);
        if !direct(file) {
            return Err(OpError::new(
                "invalid_input",
                "the file is not in the session directory",
            ));
        }
        ignore_missing(std::fs::remove_file(file))?;
    }
    Ok(())
}

/// Remove the staged files and the temporary files that are older than `max_age`. A runner
/// does this at start: a server that died between two steps never sends an abort.
pub fn sweep(ws_root: &Path, session_dir: &Path, max_age: std::time::Duration) {
    let old = |path: &Path| {
        std::fs::symlink_metadata(path)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|age| age >= max_age)
    };
    if let Ok(entries) = std::fs::read_dir(staging_root(ws_root)) {
        for entry in entries.flatten() {
            let path = entry.path();
            if old(&path) && std::fs::symlink_metadata(&path).is_ok_and(|m| m.is_dir()) {
                let _ = std::fs::remove_dir_all(&path);
            }
        }
    }
    if let Ok(entries) = std::fs::read_dir(session_dir) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with(".import-") && name.ends_with(".tmp") && old(&entry.path()) {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "0190f4c0-7a6b-7c3d-8e2f-123456789abc";
    const ID2: &str = "0190f4c0-7a6b-7c3d-8e2f-123456789abd";

    struct Fx {
        _dir: tempfile::TempDir,
        ws: PathBuf,
        sessions: PathBuf,
    }

    fn fx() -> Fx {
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path().join("ws");
        let sessions = ws.join("sessions");
        std::fs::create_dir_all(&sessions).unwrap();
        Fx {
            ws,
            sessions,
            _dir: dir,
        }
    }

    fn put(id: &str, file: ImportFile, offset: u64, data: &[u8], last: bool) -> ImportOp {
        ImportOp::Put {
            import_id: id.to_owned(),
            file,
            offset,
            data: base64::engine::general_purpose::STANDARD.encode(data),
            last,
            max_session_bytes: None,
        }
    }

    fn att(name: &str) -> ImportFile {
        ImportFile::Attachment {
            name: name.to_owned(),
        }
    }

    fn send(fx: &Fx, id: &str, file: ImportFile, data: &[u8]) {
        // Two chunks, to test the offsets.
        let mid = data.len() / 2;
        run(
            &fx.ws,
            &fx.sessions,
            put(id, file.clone(), 0, &data[..mid], false),
        )
        .unwrap();
        run(
            &fx.ws,
            &fx.sessions,
            put(id, file, mid as u64, &data[mid..], true),
        )
        .unwrap();
    }

    fn commit_op(id: &str) -> ImportOp {
        ImportOp::Commit {
            import_id: id.to_owned(),
            cwd: "/ws/worktrees/app/w1".to_owned(),
            parent_session_file: None,
        }
    }

    fn session_text(header_id: &str) -> String {
        let ref_text = "see <perry-import://attachments/root/a.txt> and <perry-import://attachments/root/none.txt>";
        [
            format!(
                r#"{{"type":"session","version":3,"id":"{header_id}","timestamp":"2026-11-01T10:00:00.000Z","cwd":"/old/path","parentSession":"/old/parent.jsonl"}}"#
            ),
            r#"{"type":"session_info","id":"00000001","parentId":null,"timestamp":"2026-11-01T10:00:00.000Z","name":"T"}"#.to_owned(),
            format!(
                r#"{{"type":"message","id":"00000002","parentId":"00000001","timestamp":"2026-11-01T10:00:01.000Z","message":{{"role":"user","content":[{{"type":"text","text":"{ref_text}"}}],"timestamp":1}}}}"#
            ),
        ]
        .join("\n")
            + "\n"
    }

    fn jsonl_files(dir: &Path) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        v.sort();
        v
    }

    /// A session file with one user line that holds `text`.
    fn text_session(header_id: &str, text: &str) -> String {
        [
            format!(
                r#"{{"type":"session","version":3,"id":"{header_id}","timestamp":"2026-11-01T10:00:00.000Z","cwd":"/old/path"}}"#
            ),
            r#"{"type":"session_info","id":"00000001","parentId":null,"timestamp":"2026-11-01T10:00:00.000Z","name":"T"}"#.to_owned(),
            format!(
                r#"{{"type":"message","id":"00000002","parentId":"00000001","timestamp":"2026-11-01T10:00:01.000Z","message":{{"role":"user","content":"{text}","timestamp":1}}}}"#
            ),
        ]
        .join("\n")
            + "\n"
    }

    fn linked_op(id: &str, key: &str, parent_id: &str) -> ImportOp {
        ImportOp::CommitLinked {
            import_id: id.to_owned(),
            cwd: "/ws/worktrees/app/w1".to_owned(),
            parent_session_file: None,
            linked: BTreeMap::from([(key.to_owned(), parent_id.to_owned())]),
        }
    }

    fn installed_text(output: Output) -> String {
        let Output::Imported {
            pi_session_file, ..
        } = output
        else {
            panic!("no import answer");
        };
        std::fs::read_to_string(pi_session_file).unwrap()
    }

    const REF: &str = "see <perry-import://attachments/root/a.txt> now";

    #[test]
    fn a_linked_commit_uses_the_installed_file_of_the_parent() {
        let fx = fx();
        send(
            &fx,
            ID,
            ImportFile::Session,
            text_session("sess-1", REF).as_bytes(),
        );
        send(&fx, ID, att("a.txt"), b"hello");
        let parent = installed_text(run(&fx.ws, &fx.sessions, commit_op(ID)).unwrap());
        // The child has an attachment with the same name. It has its own key, so the copied
        // reference still names the file of the parent.
        let child_text = format!("{REF} and <perry-import://attachments/forked/a.txt>");
        send(
            &fx,
            ID2,
            ImportFile::Session,
            text_session("sess-2", &child_text).as_bytes(),
        );
        send(&fx, ID2, att("a.txt"), b"other");
        let child = installed_text(run(&fx.ws, &fx.sessions, linked_op(ID2, "root", ID)).unwrap());
        let shared = fx.ws.join(".perry/attachments").join(ID).join("a.txt");
        let own = fx.ws.join(".perry/attachments").join(ID2).join("a.txt");
        let last = |text: &str| -> String {
            let line: Value = serde_json::from_str(text.lines().last().unwrap()).unwrap();
            line["message"]["content"].as_str().unwrap().to_owned()
        };
        assert_eq!(last(&parent), format!("see {} now", shared.display()));
        assert_eq!(
            last(&child),
            format!("see {} now and {}", shared.display(), own.display())
        );
        // The file is stored one time for the parent.
        assert_eq!(std::fs::read(&shared).unwrap(), b"hello");
        assert_eq!(std::fs::read(&own).unwrap(), b"other");
    }

    #[test]
    fn a_linked_file_that_does_not_exist_installs_nothing() {
        let fx = fx();
        send(
            &fx,
            ID2,
            ImportFile::Session,
            text_session("sess-2", REF).as_bytes(),
        );
        send(&fx, ID2, att("b.txt"), b"x");
        let err = run(&fx.ws, &fx.sessions, linked_op(ID2, "root", ID)).unwrap_err();
        assert_eq!(err.code, "not_found");
        assert!(jsonl_files(&fx.sessions).is_empty());
        assert!(!fx.ws.join(".perry/attachments").join(ID2).exists());
        // The import id of the other import must be a valid id, and not the same id.
        assert!(run(&fx.ws, &fx.sessions, linked_op(ID2, "root", "../x")).is_err());
        assert!(run(&fx.ws, &fx.sessions, linked_op(ID2, "root", ID2)).is_err());
    }

    #[test]
    fn a_linked_file_that_is_a_link_is_refused() {
        let fx = fx();
        let dir = fx.ws.join(".perry/attachments").join(ID);
        std::fs::create_dir_all(&dir).unwrap();
        let outside = fx.ws.join("outside.txt");
        std::fs::write(&outside, b"secret").unwrap();
        std::os::unix::fs::symlink(&outside, dir.join("a.txt")).unwrap();
        send(
            &fx,
            ID2,
            ImportFile::Session,
            text_session("sess-2", REF).as_bytes(),
        );
        let err = run(&fx.ws, &fx.sessions, linked_op(ID2, "root", ID)).unwrap_err();
        assert_eq!(err.code, "not_found");
        assert!(jsonl_files(&fx.sessions).is_empty());
    }

    #[test]
    fn the_wire_form_of_a_commit_is_unchanged_and_a_linked_commit_is_new() {
        let plain = serde_json::to_value(commit_op(ID)).unwrap();
        assert_eq!(plain["op"], "commit");
        assert!(plain.get("linked").is_none());
        let linked = serde_json::to_value(linked_op(ID2, "root", ID)).unwrap();
        assert_eq!(linked["op"], "commit_linked");
        assert_eq!(linked["linked"]["root"], ID);
        let back: ImportOp = serde_json::from_value(linked.clone()).unwrap();
        assert_eq!(serde_json::to_value(back).unwrap(), linked);
    }

    #[test]
    fn commit_installs_the_file_and_rewrites_header_and_references() {
        let fx = fx();
        send(
            &fx,
            ID,
            ImportFile::Session,
            session_text("sess-1").as_bytes(),
        );
        send(&fx, ID, att("a.txt"), b"hello");
        let out = run(&fx.ws, &fx.sessions, commit_op(ID)).unwrap();
        let Output::Imported {
            pi_session_id,
            pi_session_file,
        } = out
        else {
            panic!("no import answer");
        };
        assert_eq!(pi_session_id, "sess-1");
        let file = PathBuf::from(&pi_session_file);
        assert_eq!(file.parent(), Some(fx.sessions.as_path()));
        assert_eq!(
            file.file_name().unwrap().to_str().unwrap(),
            "2026-11-01T10-00-00-000Z_sess-1.jsonl"
        );
        let text = std::fs::read_to_string(&file).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 3);
        let header: Value = serde_json::from_str(lines[0]).unwrap();
        assert_eq!(header["cwd"], "/ws/worktrees/app/w1");
        assert!(header.get("parentSession").is_none());
        // A line without a reference is copied byte for byte.
        assert_eq!(lines[1], session_text("sess-1").lines().nth(1).unwrap());
        let installed = fx.ws.join(".perry/attachments").join(ID).join("a.txt");
        assert_eq!(std::fs::read(&installed).unwrap(), b"hello");
        let msg: Value = serde_json::from_str(lines[2]).unwrap();
        assert_eq!(
            msg["message"]["content"][0]["text"],
            format!(
                "see {} and <perry-import://attachments/root/none.txt>",
                installed.display()
            )
        );
        // The staged files and the temporary file are gone.
        // Only the mark of the installed file stays in the staging directory.
        let staged = fx.ws.join(".perry/imports").join(ID);
        assert_eq!(
            std::fs::read_to_string(staged.join(INSTALLED_MARK)).unwrap(),
            pi_session_file
        );
        assert!(!staged.join(SESSION_FILE).exists());
        assert!(!staged.join(ATTACHMENT_DIR).exists());
        assert_eq!(jsonl_files(&fx.sessions).len(), 1);
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&file).unwrap().permissions().mode();
        assert_eq!(mode & 0o077, 0, "private file");
    }

    #[test]
    fn a_taken_session_id_gets_a_new_id_and_no_file_changes() {
        let fx = fx();
        std::fs::write(
            fx.sessions.join("2020-01-01T00-00-00-000Z_sess-1.jsonl"),
            "old",
        )
        .unwrap();
        send(
            &fx,
            ID,
            ImportFile::Session,
            session_text("sess-1").as_bytes(),
        );
        let Output::Imported {
            pi_session_id,
            pi_session_file,
        } = run(&fx.ws, &fx.sessions, commit_op(ID)).unwrap()
        else {
            panic!("no import answer");
        };
        assert_ne!(pi_session_id, "sess-1");
        assert!(pi_session_file.ends_with(&format!("_{pi_session_id}.jsonl")));
        let header: Value = serde_json::from_str(
            std::fs::read_to_string(&pi_session_file)
                .unwrap()
                .lines()
                .next()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(header["id"], pi_session_id.as_str());
        assert_eq!(
            std::fs::read_to_string(fx.sessions.join("2020-01-01T00-00-00-000Z_sess-1.jsonl"))
                .unwrap(),
            "old"
        );
        // A second import of the same file gets yet another id.
        send(
            &fx,
            ID2,
            ImportFile::Session,
            session_text("sess-1").as_bytes(),
        );
        let Output::Imported {
            pi_session_id: second,
            ..
        } = run(&fx.ws, &fx.sessions, commit_op(ID2)).unwrap()
        else {
            panic!("no import answer");
        };
        assert!(second != pi_session_id && second != "sess-1");
    }

    #[test]
    fn publish_never_replaces_a_file() {
        let dir = tempfile::tempdir().unwrap();
        let temp = dir.path().join("t");
        let dest = dir.path().join("d.jsonl");
        std::fs::write(&temp, "new").unwrap();
        std::fs::write(&dest, "old").unwrap();
        assert_eq!(publish(&temp, &dest).unwrap_err().code, "exists");
        assert_eq!(std::fs::read_to_string(&dest).unwrap(), "old");
        std::fs::remove_file(&dest).unwrap();
        publish(&temp, &dest).unwrap();
        assert_eq!(std::fs::read_to_string(&dest).unwrap(), "new");
    }

    /// A session chunk with the limit that the server sends (WI-135).
    fn limited(id: &str, offset: u64, data: &[u8], last: bool, limit: u64) -> ImportOp {
        match put(id, ImportFile::Session, offset, data, last) {
            ImportOp::Put {
                import_id,
                file,
                offset,
                data,
                last,
                ..
            } => ImportOp::Put {
                import_id,
                file,
                offset,
                data,
                last,
                max_session_bytes: Some(limit),
            },
            _ => unreachable!(),
        }
    }

    #[test]
    fn the_limit_of_the_session_file_follows_the_server() {
        let fx = fx();
        // A file of exactly the limit goes in; one byte more does not.
        run(&fx.ws, &fx.sessions, limited(ID, 0, b"abcd", false, 6)).unwrap();
        run(&fx.ws, &fx.sessions, limited(ID, 4, b"ef", true, 6)).unwrap();
        let e = run(&fx.ws, &fx.sessions, limited(ID2, 0, b"abcdefg", true, 6)).unwrap_err();
        assert_eq!(e.code, "too_large");
        let e = run(&fx.ws, &fx.sessions, limited(ID2, 0, b"abcd", false, 6)).unwrap();
        assert!(matches!(e, Output::Ack));
        let e = run(&fx.ws, &fx.sessions, limited(ID2, 4, b"efg", true, 6)).unwrap_err();
        assert_eq!(e.code, "too_large");
        // The limit does not apply to an attachment.
        run(
            &fx.ws,
            &fx.sessions,
            put(ID2, att("a.txt"), 0, b"0123456789", true),
        )
        .unwrap();
    }

    #[test]
    fn chunks_are_checked() {
        let fx = fx();
        run(
            &fx.ws,
            &fx.sessions,
            put(ID, ImportFile::Session, 0, b"abc", false),
        )
        .unwrap();
        let e = run(
            &fx.ws,
            &fx.sessions,
            put(ID, ImportFile::Session, 9, b"x", true),
        )
        .unwrap_err();
        assert_eq!(e.code, "bad_offset");
        run(
            &fx.ws,
            &fx.sessions,
            put(ID, ImportFile::Session, 3, b"d", true),
        )
        .unwrap();
        // A file that is complete cannot be sent again.
        let e = run(
            &fx.ws,
            &fx.sessions,
            put(ID, ImportFile::Session, 0, b"z", true),
        )
        .unwrap_err();
        assert_eq!(e.code, "exists");
        for name in [
            "",
            "../x",
            "a/b",
            "a\\b",
            ".hidden",
            "a b",
            "é",
            &"x".repeat(129),
        ] {
            let e = run(&fx.ws, &fx.sessions, put(ID, att(name), 0, b"x", true)).unwrap_err();
            assert_eq!(e.code, "invalid_name", "{name:?}");
        }
        for bad in ["../etc", "..", "", "not-a-uuid"] {
            let e = run(
                &fx.ws,
                &fx.sessions,
                put(bad, ImportFile::Session, 0, b"x", true),
            )
            .unwrap_err();
            assert_eq!(e.code, "invalid_id", "{bad:?}");
        }
        let bad_data = ImportOp::Put {
            import_id: ID2.into(),
            file: ImportFile::Session,
            offset: 0,
            data: "***".into(),
            last: true,
            max_session_bytes: None,
        };
        assert_eq!(
            run(&fx.ws, &fx.sessions, bad_data).unwrap_err().code,
            "invalid_data"
        );
    }

    #[test]
    fn a_bad_session_file_installs_nothing() {
        for (text, code) in [
            ("", "invalid_session"),
            ("not json\n", "invalid_session"),
            ("[]\n", "invalid_session"),
            ("{\"type\":\"message\"}\n", "invalid_session"),
            (
                "{\"type\":\"session\",\"id\":\"../x\"}\n",
                "invalid_session",
            ),
            (
                "{\"type\":\"session\",\"id\":\"ok\"}\n\nblank above\n",
                "invalid_session",
            ),
        ] {
            let fx = fx();
            send(&fx, ID, ImportFile::Session, text.as_bytes());
            send(&fx, ID, att("a.txt"), b"x");
            let e = run(&fx.ws, &fx.sessions, commit_op(ID)).unwrap_err();
            assert_eq!(e.code, code, "{text:?}");
            assert!(jsonl_files(&fx.sessions).is_empty(), "{text:?}");
            assert!(!fx.ws.join(".perry/attachments").join(ID).exists());
            // The staged files stay for the abort.
            run(
                &fx.ws,
                &fx.sessions,
                ImportOp::Abort {
                    import_id: ID.into(),
                    pi_session_file: None,
                },
            )
            .unwrap();
            assert!(!fx.ws.join(".perry/imports").join(ID).exists());
        }
    }

    fn commit_with_parent(id: &str, parent: Option<&str>) -> ImportOp {
        ImportOp::Commit {
            import_id: id.to_owned(),
            cwd: "/ws/worktrees/app/w1".to_owned(),
            parent_session_file: parent.map(str::to_owned),
        }
    }

    fn installed_header(output: Output) -> Value {
        let Output::Imported {
            pi_session_file, ..
        } = output
        else {
            panic!("no import answer");
        };
        let text = std::fs::read_to_string(pi_session_file).unwrap();
        serde_json::from_str(text.lines().next().unwrap()).unwrap()
    }

    #[test]
    fn a_parent_file_becomes_the_parent_session_of_the_header() {
        let fx = fx();
        let parent = fx.sessions.join("2026-11-01T10-00-00-000Z_parent.jsonl");
        std::fs::write(&parent, "{}\n").unwrap();
        let parent_text = parent.display().to_string();
        send(
            &fx,
            ID,
            ImportFile::Session,
            session_text("sess-1").as_bytes(),
        );
        let out = run(
            &fx.ws,
            &fx.sessions,
            commit_with_parent(ID, Some(&parent_text)),
        )
        .unwrap();
        // The old value of the bundle is gone. The path of the parent is in its place.
        assert_eq!(installed_header(out)["parentSession"], parent_text);
    }

    #[test]
    fn a_parent_file_outside_the_session_directory_is_refused() {
        let fx = fx();
        let outside = fx.ws.join("other.jsonl");
        std::fs::write(&outside, "{}\n").unwrap();
        let nested = fx.sessions.join("sub");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::write(nested.join("a.jsonl"), "{}\n").unwrap();
        std::fs::write(fx.sessions.join("not-a-session.txt"), "x").unwrap();
        let traversal = format!("{}/../other.jsonl", fx.sessions.display());
        send(
            &fx,
            ID,
            ImportFile::Session,
            session_text("sess-1").as_bytes(),
        );
        for bad in [
            outside.display().to_string(),
            nested.join("a.jsonl").display().to_string(),
            fx.sessions.join("not-a-session.txt").display().to_string(),
            traversal,
            "relative.jsonl".to_owned(),
            fx.sessions.display().to_string(),
        ] {
            let err = run(&fx.ws, &fx.sessions, commit_with_parent(ID, Some(&bad))).unwrap_err();
            assert_eq!(err.code, "invalid_input", "{bad}");
        }
        // A parent that does not exist is not found. Nothing is installed.
        let missing = fx.sessions.join("gone.jsonl").display().to_string();
        let err = run(&fx.ws, &fx.sessions, commit_with_parent(ID, Some(&missing))).unwrap_err();
        assert_eq!(err.code, "not_found");
        assert!(
            !jsonl_files(&fx.sessions)
                .iter()
                .any(|n| n.contains("sess-1"))
        );
        // The staged file stays, so the same import can commit with a right parent.
        let out = run(&fx.ws, &fx.sessions, commit_op(ID)).unwrap();
        assert!(installed_header(out).get("parentSession").is_none());
    }

    #[test]
    fn commit_needs_a_complete_session_file_and_an_absolute_cwd() {
        let fx = fx();
        assert_eq!(
            run(&fx.ws, &fx.sessions, commit_op(ID)).unwrap_err().code,
            "not_found"
        );
        run(
            &fx.ws,
            &fx.sessions,
            put(ID, ImportFile::Session, 0, b"{}", false),
        )
        .unwrap();
        assert_eq!(
            run(&fx.ws, &fx.sessions, commit_op(ID)).unwrap_err().code,
            "not_found"
        );
        let relative = ImportOp::Commit {
            import_id: ID.into(),
            cwd: "relative".into(),
            parent_session_file: None,
        };
        assert_eq!(
            run(&fx.ws, &fx.sessions, relative).unwrap_err().code,
            "invalid_input"
        );
    }

    #[test]
    fn a_line_over_the_limit_is_refused() {
        let fx = fx();
        let mut text = String::from("{\"type\":\"session\",\"id\":\"ok\"}\n");
        text.push_str(&"x".repeat(MAX_LINE_BYTES + 10));
        send(&fx, ID, ImportFile::Session, text.as_bytes());
        let e = run(&fx.ws, &fx.sessions, commit_op(ID)).unwrap_err();
        assert_eq!(e.code, "invalid_session");
        assert!(jsonl_files(&fx.sessions).is_empty());
    }

    #[test]
    fn abort_removes_the_installed_file_and_the_attachments() {
        let fx = fx();
        send(
            &fx,
            ID,
            ImportFile::Session,
            session_text("sess-1").as_bytes(),
        );
        send(&fx, ID, att("a.txt"), b"hello");
        let Output::Imported {
            pi_session_file, ..
        } = run(&fx.ws, &fx.sessions, commit_op(ID)).unwrap()
        else {
            panic!("no import answer");
        };
        let abort = |file: Option<&str>| {
            run(
                &fx.ws,
                &fx.sessions,
                ImportOp::Abort {
                    import_id: ID.into(),
                    pi_session_file: file.map(str::to_owned),
                },
            )
        };
        // A file outside the session directory is refused, and nothing changes.
        let outside = fx.ws.join("keep.jsonl");
        std::fs::write(&outside, "keep").unwrap();
        assert_eq!(
            abort(Some(outside.to_str().unwrap())).unwrap_err().code,
            "invalid_input"
        );
        let nested = fx.sessions.join("sub/../x.jsonl");
        assert!(abort(Some(nested.to_str().unwrap())).is_err());
        assert!(outside.exists());
        abort(Some(&pi_session_file)).unwrap();
        assert!(!Path::new(&pi_session_file).exists());
        assert!(!fx.ws.join(".perry/attachments").join(ID).exists());
        // It is safe to repeat.
        abort(Some(&pi_session_file)).unwrap();
        abort(None).unwrap();
    }

    #[test]
    fn a_link_in_the_staging_path_is_never_followed() {
        let fx = fx();
        let outside = tempfile::tempdir().unwrap();
        std::fs::create_dir(fx.ws.join(".perry")).unwrap();
        std::os::unix::fs::symlink(outside.path(), fx.ws.join(".perry/imports")).unwrap();
        let e = run(
            &fx.ws,
            &fx.sessions,
            put(ID, ImportFile::Session, 0, b"x", true),
        )
        .unwrap_err();
        assert_eq!(e.code, "unsafe_path");
        assert_eq!(std::fs::read_dir(outside.path()).unwrap().count(), 0);
        // The partial file is a link to a file outside.
        std::fs::remove_file(fx.ws.join(".perry/imports")).unwrap();
        let dir = staging_dir(&fx.ws, ID, true).unwrap().unwrap();
        let victim = outside.path().join("victim");
        std::fs::write(&victim, "keep").unwrap();
        std::os::unix::fs::symlink(&victim, dir.join(PART_SESSION)).unwrap();
        assert!(
            run(
                &fx.ws,
                &fx.sessions,
                put(ID, ImportFile::Session, 0, b"x", true)
            )
            .is_err()
        );
        assert_eq!(std::fs::read_to_string(&victim).unwrap(), "keep");
    }

    #[test]
    fn sweep_removes_old_staging_and_temporary_files_only() {
        let fx = fx();
        run(
            &fx.ws,
            &fx.sessions,
            put(ID, ImportFile::Session, 0, b"x", false),
        )
        .unwrap();
        std::fs::write(commit_temp(&fx.sessions, ID), "x").unwrap();
        std::fs::write(fx.sessions.join("keep.jsonl"), "x").unwrap();
        // Young files stay.
        sweep(&fx.ws, &fx.sessions, std::time::Duration::from_secs(3600));
        assert!(fx.ws.join(".perry/imports").join(ID).exists());
        assert!(commit_temp(&fx.sessions, ID).exists());
        sweep(&fx.ws, &fx.sessions, std::time::Duration::ZERO);
        assert!(!fx.ws.join(".perry/imports").join(ID).exists());
        assert!(!commit_temp(&fx.sessions, ID).exists());
        assert!(fx.sessions.join("keep.jsonl").exists());
    }

    #[test]
    fn an_abort_without_the_file_name_removes_the_file_of_a_commit() {
        let fx = fx();
        send(
            &fx,
            ID,
            ImportFile::Session,
            session_text("sess-1").as_bytes(),
        );
        let Output::Imported {
            pi_session_file, ..
        } = run(&fx.ws, &fx.sessions, commit_op(ID)).unwrap()
        else {
            panic!("no import answer");
        };
        assert!(Path::new(&pi_session_file).exists());
        run(
            &fx.ws,
            &fx.sessions,
            ImportOp::Abort {
                import_id: ID.into(),
                pi_session_file: None,
            },
        )
        .unwrap();
        assert!(!Path::new(&pi_session_file).exists());
        assert!(!fx.ws.join(".perry/imports").join(ID).exists());
    }

    #[test]
    fn existing_attachments_of_an_import_id_are_never_removed() {
        let fx = fx();
        let dir = fx.ws.join(".perry/attachments").join(ID);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("keep.txt"), "keep").unwrap();
        send(
            &fx,
            ID,
            ImportFile::Session,
            session_text("sess-1").as_bytes(),
        );
        let e = run(&fx.ws, &fx.sessions, commit_op(ID)).unwrap_err();
        assert_eq!(e.code, "exists");
        assert_eq!(
            std::fs::read_to_string(dir.join("keep.txt")).unwrap(),
            "keep"
        );
        assert!(jsonl_files(&fx.sessions).is_empty());
    }

    // ---- replace mode (WI-153) ----

    const NEW_LINE: &str = r#"{"type":"message","id":"00000003","parentId":"00000002","timestamp":"2026-11-01T10:00:02.000Z","message":{"role":"user","content":"more","timestamp":2}}"#;

    /// Install `session_text("old")` as the import `ID` and return the path of the file.
    fn installed_file(fx: &Fx) -> String {
        send(fx, ID, ImportFile::Session, session_text("old").as_bytes());
        let Output::Imported {
            pi_session_file, ..
        } = run(&fx.ws, &fx.sessions, commit_op(ID)).unwrap()
        else {
            panic!("no import answer");
        };
        pi_session_file
    }

    fn check_op(id: &str, file: &str) -> ImportOp {
        ImportOp::CheckUnchanged {
            import_id: id.to_owned(),
            pi_session_file: file.to_owned(),
        }
    }

    fn replace_op(id: &str, file: &str) -> ImportOp {
        ImportOp::Replace {
            import_id: id.to_owned(),
            cwd: "/ws/worktrees/app/w1".to_owned(),
            pi_session_file: file.to_owned(),
            parent_session_file: None,
            linked: BTreeMap::new(),
        }
    }

    fn append(file: &str, line: &str) {
        let mut text = std::fs::read_to_string(file).unwrap();
        text.push_str(line);
        text.push('\n');
        std::fs::write(file, text).unwrap();
    }

    #[test]
    fn a_replace_puts_the_new_file_in_place_of_the_old_file() {
        let fx = fx();
        let file = installed_file(&fx);
        let new = session_text("new") + NEW_LINE + "\n";
        send(&fx, ID2, ImportFile::Session, new.as_bytes());
        send(&fx, ID2, att("a.txt"), b"hi");
        assert_eq!(
            run(&fx.ws, &fx.sessions, check_op(ID2, &file)).unwrap(),
            Output::Ack
        );
        let out = run(&fx.ws, &fx.sessions, replace_op(ID2, &file)).unwrap();
        assert_eq!(
            out,
            Output::Imported {
                pi_session_id: "old".into(),
                pi_session_file: file.clone()
            }
        );
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(text.contains("00000003"));
        // The header keeps the id and gets the new directory.
        let header: Value = serde_json::from_str(text.lines().next().unwrap()).unwrap();
        assert_eq!(header["id"], "old");
        assert_eq!(header["cwd"], "/ws/worktrees/app/w1");
        // The reference names the attachment of the new import.
        let path = fx.ws.join(".perry/attachments").join(ID2).join("a.txt");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "hi");
        assert!(text.contains(&path.display().to_string()));
        // One session file, no temporary file.
        assert_eq!(jsonl_files(&fx.sessions).len(), 1);
        // An abort of the replace import never removes the replaced file or the attachments
        // that it names, also when the abort is repeated.
        for _ in 0..2 {
            run(
                &fx.ws,
                &fx.sessions,
                ImportOp::Abort {
                    import_id: ID2.into(),
                    pi_session_file: None,
                },
            )
            .unwrap();
            assert!(Path::new(&file).exists());
            assert!(path.exists());
        }
    }

    #[test]
    fn a_new_entry_in_the_installed_file_is_a_change() {
        let fx = fx();
        let file = installed_file(&fx);
        append(
            &file,
            r#"{"type":"message","id":"0000000f","parentId":"00000002","timestamp":"2026-11-01T10:00:09.000Z","message":{"role":"user","content":"x","timestamp":9}}"#,
        );
        let before = std::fs::read_to_string(&file).unwrap();
        send(
            &fx,
            ID2,
            ImportFile::Session,
            (session_text("new") + NEW_LINE + "\n").as_bytes(),
        );
        let e = run(&fx.ws, &fx.sessions, check_op(ID2, &file)).unwrap_err();
        assert_eq!(e.code, "changed");
        let e = run(&fx.ws, &fx.sessions, replace_op(ID2, &file)).unwrap_err();
        assert_eq!(e.code, "changed");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), before);
        assert!(!fx.ws.join(".perry/attachments").join(ID2).exists());
    }

    #[test]
    fn an_entry_with_another_type_is_a_change() {
        let fx = fx();
        let file = installed_file(&fx);
        let text = std::fs::read_to_string(&file).unwrap();
        std::fs::write(
            &file,
            text.replace(r#""type":"session_info""#, r#""type":"custom""#),
        )
        .unwrap();
        send(
            &fx,
            ID2,
            ImportFile::Session,
            session_text("new").as_bytes(),
        );
        let e = run(&fx.ws, &fx.sessions, check_op(ID2, &file)).unwrap_err();
        assert_eq!(e.code, "changed");
    }

    #[test]
    fn a_compaction_entry_of_the_installed_file_is_not_a_change() {
        let fx = fx();
        let file = installed_file(&fx);
        append(
            &file,
            r#"{"type":"compaction","id":"0000000e","parentId":"00000002","timestamp":"2026-11-01T10:00:09.000Z","summary":"s","tokensBefore":1,"firstKeptEntryId":"00000002"}"#,
        );
        send(
            &fx,
            ID2,
            ImportFile::Session,
            (session_text("new") + NEW_LINE + "\n").as_bytes(),
        );
        assert_eq!(
            run(&fx.ws, &fx.sessions, check_op(ID2, &file)).unwrap(),
            Output::Ack
        );
        run(&fx.ws, &fx.sessions, replace_op(ID2, &file)).unwrap();
        assert!(!std::fs::read_to_string(&file).unwrap().contains("0000000e"));
    }

    #[test]
    fn model_and_thinking_level_entries_of_the_installed_file_are_not_a_change() {
        let fx = fx();
        let file = installed_file(&fx);
        append(
            &file,
            r#"{"type":"thinking_level_change","id":"0000000e","parentId":"00000002","timestamp":"2026-11-01T10:00:09.000Z","thinkingLevel":"medium"}"#,
        );
        append(
            &file,
            r#"{"type":"model_change","id":"0000000f","parentId":"0000000e","timestamp":"2026-11-01T10:00:10.000Z","provider":"p","modelId":"m"}"#,
        );
        send(
            &fx,
            ID2,
            ImportFile::Session,
            (session_text("new") + NEW_LINE + "\n").as_bytes(),
        );
        assert_eq!(
            run(&fx.ws, &fx.sessions, check_op(ID2, &file)).unwrap(),
            Output::Ack
        );
        // A real message stays a change.
        append(
            &file,
            r#"{"type":"message","id":"0000000d","parentId":"0000000f","timestamp":"2026-11-01T10:00:11.000Z","message":{"role":"user","content":"hi","timestamp":1}}"#,
        );
        let e = run(&fx.ws, &fx.sessions, check_op(ID2, &file)).unwrap_err();
        assert_eq!(e.code, "changed");
    }

    #[test]
    fn a_replace_needs_a_session_file_in_the_session_directory() {
        let fx = fx();
        send(
            &fx,
            ID2,
            ImportFile::Session,
            session_text("new").as_bytes(),
        );
        let missing = fx.sessions.join("x_none.jsonl").display().to_string();
        let e = run(&fx.ws, &fx.sessions, check_op(ID2, &missing)).unwrap_err();
        assert_eq!(e.code, "not_found");
        let e = run(&fx.ws, &fx.sessions, replace_op(ID2, &missing)).unwrap_err();
        assert_eq!(e.code, "not_found");
        let outside = fx.ws.join("other.jsonl");
        std::fs::write(&outside, "x").unwrap();
        let e = run(
            &fx.ws,
            &fx.sessions,
            replace_op(ID2, &outside.display().to_string()),
        )
        .unwrap_err();
        assert_eq!(e.code, "invalid_input");
        assert_eq!(std::fs::read_to_string(&outside).unwrap(), "x");
    }
}
