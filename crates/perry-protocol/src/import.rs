//! The session import bundle `perry-import-v1` (WI-128). The spec is `docs/import-format.md`.
//! The JSON Schema of the manifest is `docs/import-format.schema.json`.
//!
//! This module has the manifest types and the rules that need no I/O: syntax of keys and ids,
//! path rules, time syntax and the checks across the fields of one manifest. The check of a
//! tar file and of the session files is in `perry-server` (`import::validate_bundle`).
//! Nothing here names a source application.

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

/// The value of `format` in the manifest.
pub const IMPORT_FORMAT: &str = "perry-import-v1";
/// The only harness that the format supports now.
pub const IMPORT_HARNESS_PI: &str = "pi";
/// The only session file format that the format supports now.
pub const IMPORT_SESSION_FORMAT_PI_V3: &str = "pi-session-v3";
/// The name of the manifest in the tar file.
pub const MANIFEST_PATH: &str = "manifest.json";
/// The start of a reference to an attachment in the text of a session file. The full form is
/// `<perry-import://attachments/<thread key>/<name>>` (with the angle brackets).
pub const ATTACHMENT_REF_PREFIX: &str = "<perry-import://attachments/";

/// The default size limit of a bundle (256 MiB). A server can set another value
/// (`api.max_import_bytes`).
pub const DEFAULT_MAX_BUNDLE_BYTES: u64 = 256 * 1024 * 1024;

/// The limits that Perry applies to a bundle. The values of [`ImportLimits::default`] are the
/// limits of `perry-import-v1`. A test can use smaller values.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportLimits {
    /// The size of the tar file.
    pub max_bundle_bytes: u64,
    /// The size of one line of a session file, without the line end.
    pub max_line_bytes: usize,
    /// The number of regular files in the tar file.
    pub max_files: usize,
    /// The size of one attachment.
    pub max_attachment_bytes: u64,
    /// The length of a path in the tar file, in bytes.
    pub max_path_bytes: usize,
    /// The size of `manifest.json`.
    pub max_manifest_bytes: u64,
    /// The number of projects.
    pub max_projects: usize,
    /// The number of threads.
    pub max_threads: usize,
    /// The number of warnings.
    pub max_warnings: usize,
    /// The length of a free text field, in characters.
    pub max_text_chars: usize,
    /// The length of a title, in characters.
    pub max_title_chars: usize,
}

impl Default for ImportLimits {
    fn default() -> Self {
        Self {
            max_bundle_bytes: DEFAULT_MAX_BUNDLE_BYTES,
            max_line_bytes: 8 * 1024 * 1024,
            max_files: 10_000,
            max_attachment_bytes: 25 * 1024 * 1024,
            max_path_bytes: 240,
            max_manifest_bytes: 1024 * 1024,
            max_projects: 1000,
            max_threads: 5000,
            max_warnings: 10_000,
            max_text_chars: 4096,
            max_title_chars: 1024,
        }
    }
}

/// The kind of a thread.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThreadKind {
    /// A top-level session.
    Root,
    /// A delegate session of a top-level session.
    Delegate,
    /// A side chat of a top-level session.
    SideChat,
    /// A fork. It is a top-level session in Perry.
    Fork,
}

/// The source of the bundle. Perry shows it. Perry does not use it to decide anything.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ManifestSource {
    /// The name of the writing application. Free text.
    pub app: String,
    /// The version of the writing application. Free text.
    pub version: String,
    /// When the writer made the bundle (RFC 3339).
    pub exported_at: String,
}

/// A project that threads refer to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ManifestProject {
    /// The key of the project in this bundle.
    pub key: String,
    /// The name of the project.
    pub name: String,
    /// The git remote URL. The route uses it to find the Perry project.
    #[serde(deserialize_with = "required_nullable")]
    pub git_remote: Option<String>,
    /// The default branch of the project.
    #[serde(deserialize_with = "required_nullable")]
    pub default_branch: Option<String>,
    /// The id of the project in the source application. The route can use it with
    /// `source.app` for a repeat import.
    #[serde(deserialize_with = "required_nullable")]
    pub source_id: Option<String>,
}

/// A thread and its session file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ManifestThread {
    /// The key of the thread in this bundle.
    pub key: String,
    /// The key of the project of the thread.
    pub project_key: String,
    /// The title.
    pub title: String,
    /// The original creation time (RFC 3339).
    pub created_at: String,
    /// The time of the last activity (RFC 3339).
    pub updated_at: String,
    /// The kind of the thread.
    pub kind: ThreadKind,
    /// The key of the parent thread. `null` for a root.
    #[serde(deserialize_with = "required_nullable")]
    pub parent_key: Option<String>,
    /// For a delegate: the id of the `delegate` tool call in the parent file.
    #[serde(deserialize_with = "required_nullable")]
    pub parent_tool_call_id: Option<String>,
    /// For a side chat and a fork: the id of the last entry that comes from the parent.
    #[serde(deserialize_with = "required_nullable")]
    pub fork_entry_id: Option<String>,
    /// The path of the session file: `sessions/<key>.jsonl`.
    pub file: String,
    /// The model of the source, as text. Perry shows it only.
    #[serde(deserialize_with = "required_nullable")]
    pub model_hint: Option<String>,
    /// Whether the thread is archived in the source.
    pub archived: bool,
    /// The git branch of the thread in the source.
    #[serde(deserialize_with = "required_nullable")]
    pub branch: Option<String>,
    /// The id of the thread in the source application. The route can use it with
    /// `source.app` for a repeat import.
    #[serde(deserialize_with = "required_nullable")]
    pub source_id: Option<String>,
}

/// The counts that the writer states. The validator compares them with the real numbers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ManifestCounts {
    /// The number of entries in `projects`.
    pub projects: u64,
    /// The number of entries in `threads`.
    pub threads: u64,
    /// The number of files under `attachments/`.
    pub attachments: u64,
}

/// `manifest.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    /// Always [`IMPORT_FORMAT`].
    pub format: String,
    /// Always [`IMPORT_HARNESS_PI`] in v1.
    pub harness: String,
    /// Always [`IMPORT_SESSION_FORMAT_PI_V3`] in v1.
    pub session_format: String,
    /// The writer.
    pub source: ManifestSource,
    /// The projects.
    pub projects: Vec<ManifestProject>,
    /// The threads. A parent comes before its children.
    pub threads: Vec<ManifestThread>,
    /// Notes of the writer for the user (for example, what it dropped).
    pub warnings: Vec<String>,
    /// The counts.
    pub counts: ManifestCounts,
}

/// A field that must be present, and can be `null`.
fn required_nullable<'de, D, T>(d: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(d)
}

/// The code of a validation result. Errors refuse the bundle. Warnings do not.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImportIssueCode {
    BundleTooLarge,
    InvalidTar,
    TooManyFiles,
    InvalidEntryType,
    InvalidPath,
    DuplicatePath,
    FileTooLarge,
    MissingManifest,
    InvalidManifestJson,
    InvalidManifest,
    UnsupportedFormat,
    UnsupportedHarness,
    UnsupportedSessionFormat,
    InvalidKey,
    DuplicateKey,
    InvalidReference,
    InvalidThreadRelation,
    InvalidOrder,
    InvalidTimestamp,
    CountMismatch,
    MissingSession,
    UnexpectedFile,
    InvalidSessionJson,
    LineTooLarge,
    InvalidSessionHeader,
    DuplicateSessionId,
    InvalidEntry,
    DuplicateEntryId,
    InvalidParentChain,
    InvalidMessage,
    InvalidImage,
    InvalidToolCall,
    InvalidAttachmentRef,
    InvalidFork,
    IoError,
    /// Warning: a tool call has no result.
    UnmatchedToolCall,
    /// Warning: a tool result has no call.
    UnmatchedToolResult,
}

impl ImportIssueCode {
    /// True for the codes that do not refuse a bundle.
    pub fn is_warning(self) -> bool {
        matches!(self, Self::UnmatchedToolCall | Self::UnmatchedToolResult)
    }
}

/// One result of the validation. `location` names a field, a path or a line (for example
/// `threads[2].parent_key` or `sessions/main.jsonl:14`). It never holds content of a session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportIssue {
    /// The code.
    pub code: ImportIssueCode,
    /// Where the problem is.
    pub location: String,
    /// A short text. It holds no content of a session.
    pub message: String,
}

impl ImportIssue {
    /// Make an issue.
    pub fn new(
        code: ImportIssueCode,
        location: impl Into<String>,
        message: impl Into<String>,
    ) -> Self {
        Self {
            code,
            location: location.into(),
            message: message.into(),
        }
    }
}

impl std::fmt::Display for ImportIssue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?} at {}: {}", self.code, self.location, self.message)
    }
}

/// Read `manifest.json`. It checks the three format fields first, so that an unknown format,
/// harness or session format gets its own code. Then it parses the strict types. It does not
/// call [`validate_manifest`].
pub fn parse_manifest(bytes: &[u8]) -> Result<Manifest, ImportIssue> {
    let value: Value = serde_json::from_slice(bytes).map_err(|e| {
        ImportIssue::new(
            ImportIssueCode::InvalidManifestJson,
            MANIFEST_PATH,
            format!("not valid JSON: {e}"),
        )
    })?;
    let Some(obj) = value.as_object() else {
        return Err(ImportIssue::new(
            ImportIssueCode::InvalidManifest,
            MANIFEST_PATH,
            "the manifest is not a JSON object",
        ));
    };
    for (field, expected, code) in [
        ("format", IMPORT_FORMAT, ImportIssueCode::UnsupportedFormat),
        (
            "harness",
            IMPORT_HARNESS_PI,
            ImportIssueCode::UnsupportedHarness,
        ),
        (
            "session_format",
            IMPORT_SESSION_FORMAT_PI_V3,
            ImportIssueCode::UnsupportedSessionFormat,
        ),
    ] {
        match obj.get(field) {
            Some(Value::String(s)) if s == expected => {}
            Some(Value::String(_)) => {
                return Err(ImportIssue::new(
                    code,
                    field,
                    format!("`{field}` must be `{expected}`"),
                ));
            }
            _ => {
                return Err(ImportIssue::new(
                    ImportIssueCode::InvalidManifest,
                    field,
                    format!("`{field}` must be a string"),
                ));
            }
        }
    }
    serde_json::from_value(value).map_err(|e| {
        ImportIssue::new(
            ImportIssueCode::InvalidManifest,
            MANIFEST_PATH,
            e.to_string(),
        )
    })
}

/// True for a key of a project or a thread: `^[a-z0-9][a-z0-9_-]{0,63}$`. The key is in a file
/// name, so it has no upper case letters (two names must not differ only by case).
pub fn is_valid_key(key: &str) -> bool {
    let b = key.as_bytes();
    !b.is_empty()
        && b.len() <= 64
        && matches!(b[0], b'a'..=b'z' | b'0'..=b'9')
        && b.iter()
            .all(|c| matches!(c, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'-'))
}

/// True for the id of a pi session (the `id` of the header):
/// `^[A-Za-z0-9](?:[A-Za-z0-9._-]*[A-Za-z0-9])?$`, 128 bytes at most.
pub fn is_valid_pi_session_id(id: &str) -> bool {
    let b = id.as_bytes();
    if b.is_empty() || b.len() > 128 {
        return false;
    }
    let alnum = |c: &u8| c.is_ascii_alphanumeric();
    alnum(&b[0])
        && alnum(&b[b.len() - 1])
        && b.iter()
            .all(|c| alnum(c) || matches!(c, b'.' | b'_' | b'-'))
}

/// True for the id of a pi entry: exactly 8 lower case hex characters.
pub fn is_valid_entry_id(id: &str) -> bool {
    id.len() == 8 && id.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'))
}

/// True for the name of an attachment: `^[A-Za-z0-9_-][A-Za-z0-9._-]{0,127}$`.
pub fn is_valid_attachment_name(name: &str) -> bool {
    let b = name.as_bytes();
    !b.is_empty()
        && b.len() <= 128
        && (b[0].is_ascii_alphanumeric() || matches!(b[0], b'_' | b'-'))
        && b.iter()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'-'))
}

/// True for the id of a tool call: 1 to 256 bytes, no control character.
pub fn is_valid_tool_call_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 256 && !id.chars().any(char::is_control)
}

/// What a path in the tar file names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ArchivePath {
    /// `manifest.json`.
    Manifest,
    /// `sessions/<key>.jsonl`.
    Session {
        /// The thread key.
        key: String,
    },
    /// `attachments/<key>/<name>`.
    Attachment {
        /// The thread key.
        key: String,
        /// The file name.
        name: String,
    },
    /// A directory entry that the format allows: `sessions`, `attachments` or
    /// `attachments/<key>`.
    Directory,
}

/// Classify a path of the tar file. A directory path may end with `/`. The error is
/// `InvalidPath` (the path has a bad form) or `UnexpectedFile` (a good form in a bad place).
pub fn classify_archive_path(
    path: &str,
    is_dir: bool,
    limits: &ImportLimits,
) -> Result<ArchivePath, ImportIssueCode> {
    let path = if is_dir {
        path.strip_suffix('/').unwrap_or(path)
    } else {
        path
    };
    if path.is_empty() || path.len() > limits.max_path_bytes || !path.is_ascii() {
        return Err(ImportIssueCode::InvalidPath);
    }
    if path.starts_with('/') || path.contains('\\') || path.chars().any(char::is_control) {
        return Err(ImportIssueCode::InvalidPath);
    }
    let parts: Vec<&str> = path.split('/').collect();
    if parts
        .iter()
        .any(|p| p.is_empty() || *p == "." || *p == "..")
    {
        return Err(ImportIssueCode::InvalidPath);
    }
    // A drive letter or an alternate stream is a path form on Windows.
    if parts.iter().any(|p| p.contains(':')) {
        return Err(ImportIssueCode::InvalidPath);
    }
    match (is_dir, parts.as_slice()) {
        (false, ["manifest.json"]) => Ok(ArchivePath::Manifest),
        (false, ["sessions", file]) => match file.strip_suffix(".jsonl") {
            Some(key) if is_valid_key(key) => Ok(ArchivePath::Session {
                key: key.to_owned(),
            }),
            _ => Err(ImportIssueCode::UnexpectedFile),
        },
        (false, ["attachments", key, name]) => {
            if is_valid_key(key) && is_valid_attachment_name(name) {
                Ok(ArchivePath::Attachment {
                    key: (*key).to_owned(),
                    name: (*name).to_owned(),
                })
            } else {
                Err(ImportIssueCode::InvalidPath)
            }
        }
        (true, ["sessions"] | ["attachments"]) => Ok(ArchivePath::Directory),
        (true, ["attachments", key]) if is_valid_key(key) => Ok(ArchivePath::Directory),
        _ => Err(ImportIssueCode::UnexpectedFile),
    }
}

/// Parse a time. The grammar is RFC 3339 with these limits: `T` and `Z` in upper case, the
/// seconds from 00 to 59, a fraction of 1 to 9 digits, and an offset `Z` or `+HH:MM` or
/// `-HH:MM`. Returns the seconds since the Unix epoch (UTC) and the nanoseconds.
pub fn parse_timestamp(s: &str) -> Option<(i64, u32)> {
    let b = s.as_bytes();
    if b.len() < 20 || !s.is_ascii() {
        return None;
    }
    let num = |from: usize, len: usize| -> Option<i64> {
        let part = b.get(from..from + len)?;
        if !part.iter().all(u8::is_ascii_digit) {
            return None;
        }
        std::str::from_utf8(part).ok()?.parse().ok()
    };
    if b[4] != b'-' || b[7] != b'-' || b[10] != b'T' || b[13] != b':' || b[16] != b':' {
        return None;
    }
    let (year, month, day) = (num(0, 4)?, num(5, 2)?, num(8, 2)?);
    let (hour, minute, second) = (num(11, 2)?, num(14, 2)?, num(17, 2)?);
    let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
    let days_in_month = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return None,
    };
    if day < 1 || day > days_in_month || hour > 23 || minute > 59 || second > 59 {
        return None;
    }
    let mut pos = 19;
    let mut nanos = 0u32;
    if b[pos] == b'.' {
        let start = pos + 1;
        let mut end = start;
        while end < b.len() && b[end].is_ascii_digit() {
            end += 1;
        }
        let digits = end - start;
        if !(1..=9).contains(&digits) {
            return None;
        }
        let frac: u32 = s[start..end].parse().ok()?;
        nanos = frac * 10u32.pow(9 - digits as u32);
        pos = end;
    }
    let offset_secs = match &b[pos..] {
        b"Z" => 0,
        rest if rest.len() == 6 && (rest[0] == b'+' || rest[0] == b'-') && rest[3] == b':' => {
            let oh = num(pos + 1, 2)?;
            let om = num(pos + 4, 2)?;
            if oh > 23 || om > 59 {
                return None;
            }
            let v = oh * 3600 + om * 60;
            if rest[0] == b'+' { v } else { -v }
        }
        _ => return None,
    };
    // Days since 1970-01-01 (the algorithm of H. Hinnant).
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some((
        days * 86_400 + hour * 3600 + minute * 60 + second - offset_secs,
        nanos,
    ))
}

/// All references to attachments in a text. Each item is `(thread key, file name)`.
/// An angle bracket that starts a reference and has no valid form gives `Err` with the
/// text that is wrong cut to 80 characters.
pub fn find_attachment_refs(text: &str) -> Vec<Result<(String, String), String>> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(at) = rest.find(ATTACHMENT_REF_PREFIX) {
        let after = &rest[at + ATTACHMENT_REF_PREFIX.len()..];
        let Some(end) = after.find('>') else {
            out.push(Err("unterminated reference".to_owned()));
            break;
        };
        let inner = &after[..end];
        match inner.split_once('/') {
            Some((key, name)) if is_valid_key(key) && is_valid_attachment_name(name) => {
                out.push(Ok((key.to_owned(), name.to_owned())));
            }
            _ => out.push(Err("malformed reference".to_owned())),
        }
        rest = &after[end + 1..];
    }
    out
}

/// Replace each valid reference to an attachment in a text. `f` gets `(thread key, file name)`
/// and returns the new text of the reference, or `None` to keep the old text. A bad reference
/// stays as it is.
pub fn replace_attachment_refs(
    text: &str,
    mut f: impl FnMut(&str, &str) -> Option<String>,
) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(ATTACHMENT_REF_PREFIX) {
        out.push_str(&rest[..at]);
        let after = &rest[at + ATTACHMENT_REF_PREFIX.len()..];
        let Some(end) = after.find('>') else {
            // No end: keep the rest.
            out.push_str(&rest[at..]);
            return out;
        };
        let whole = &rest[at..at + ATTACHMENT_REF_PREFIX.len() + end + 1];
        let replacement = match after[..end].split_once('/') {
            Some((key, name)) if is_valid_key(key) && is_valid_attachment_name(name) => {
                f(key, name)
            }
            _ => None,
        };
        match replacement {
            Some(new) => out.push_str(&new),
            None => out.push_str(whole),
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    out
}

/// The identity of a git remote, so that two spellings of the same remote are equal. Perry uses
/// it to find the project of a thread (`docs/import-format.md` section 6).
///
/// The rules: remove spaces, the user name, the scheme, the `.git` suffix and slashes at the
/// end; write the host in lower case. The SSH port is not part of the identity (it is not the
/// port of HTTPS). The port of HTTP and HTTPS is, unless it is the default port. So
/// `git@example.org:team/app.git`, `ssh://git@example.org/team/app` and
/// `https://example.org/team/app/` are the same remote. The result is `host/path`. The case of
/// the path stays. An empty text, or a text with no path, gives `None`.
pub fn normalize_git_remote(remote: &str) -> Option<String> {
    let text = remote.trim();
    if text.is_empty() || text.chars().any(char::is_control) {
        return None;
    }
    let (host, path) = if let Some((scheme, rest)) = text.split_once("://") {
        let scheme = scheme.to_ascii_lowercase();
        let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
        let authority = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
        let (host, port) = match authority.rsplit_once(':') {
            // An IPv6 host has colons in brackets. Keep it whole.
            Some((h, p)) if !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) => (h, Some(p)),
            _ => (authority, None),
        };
        let keep_port = match (scheme.as_str(), port) {
            ("http", Some("80")) | ("https", Some("443")) => None,
            ("http" | "https", p) => p,
            _ => None,
        };
        let host = host.to_ascii_lowercase();
        let host = match keep_port {
            Some(p) => format!("{host}:{p}"),
            None => host,
        };
        (Some(host), path.to_owned())
    } else if let Some((left, path)) = text.split_once(':')
        && !left.contains('/')
        && !left.is_empty()
    {
        // The scp form: `[user@]host:path`.
        let host = left.rsplit_once('@').map_or(left, |(_, h)| h);
        (Some(host.to_ascii_lowercase()), path.to_owned())
    } else {
        (None, text.to_owned())
    };
    let mut path = path.trim_matches('/');
    path = path.strip_suffix(".git").unwrap_or(path);
    let path = path.trim_end_matches('/');
    match host {
        Some(host) if !host.is_empty() && !path.is_empty() => Some(format!("{host}/{path}")),
        Some(_) => None,
        None => (!path.is_empty()).then(|| path.to_owned()),
    }
}

fn too_long(s: &str, max: usize) -> bool {
    s.chars().count() > max
}

fn bad_text(s: &str) -> bool {
    s.is_empty() || s.chars().any(char::is_control)
}

/// Check the fields of a manifest and the links between them. It does not check files, so it
/// cannot check `counts.attachments`. It returns all issues that it finds (all are errors).
pub fn validate_manifest(m: &Manifest, limits: &ImportLimits) -> Vec<ImportIssue> {
    use ImportIssueCode as C;
    let mut out = Vec::new();
    let mut add = |code: C, loc: String, msg: &str| out.push(ImportIssue::new(code, loc, msg));

    if m.format != IMPORT_FORMAT {
        add(C::UnsupportedFormat, "format".into(), "unknown format");
    }
    if m.harness != IMPORT_HARNESS_PI {
        add(C::UnsupportedHarness, "harness".into(), "unknown harness");
    }
    if m.session_format != IMPORT_SESSION_FORMAT_PI_V3 {
        add(
            C::UnsupportedSessionFormat,
            "session_format".into(),
            "unknown session format",
        );
    }
    for (name, v) in [("app", &m.source.app), ("version", &m.source.version)] {
        if bad_text(v) || too_long(v, limits.max_text_chars) {
            add(
                C::InvalidManifest,
                format!("source.{name}"),
                "must be short text with no control character",
            );
        }
    }
    if parse_timestamp(&m.source.exported_at).is_none() {
        add(
            C::InvalidTimestamp,
            "source.exported_at".into(),
            "not an RFC 3339 time",
        );
    }
    if m.projects.is_empty() || m.projects.len() > limits.max_projects {
        add(
            C::InvalidManifest,
            "projects".into(),
            "the number of projects is out of range",
        );
    }
    if m.threads.is_empty() || m.threads.len() > limits.max_threads {
        add(
            C::InvalidManifest,
            "threads".into(),
            "the number of threads is out of range",
        );
    }
    if m.warnings.len() > limits.max_warnings {
        add(C::InvalidManifest, "warnings".into(), "too many warnings");
    }
    for (i, w) in m.warnings.iter().enumerate() {
        if w.is_empty() || too_long(w, limits.max_text_chars) {
            add(
                C::InvalidManifest,
                format!("warnings[{i}]"),
                "must be short text",
            );
        }
    }
    if m.counts.projects != m.projects.len() as u64 {
        add(
            C::CountMismatch,
            "counts.projects".into(),
            "does not match projects",
        );
    }
    if m.counts.threads != m.threads.len() as u64 {
        add(
            C::CountMismatch,
            "counts.threads".into(),
            "does not match threads",
        );
    }

    let optional_text = |v: &Option<String>| {
        v.as_ref()
            .is_some_and(|s| bad_text(s) || too_long(s, limits.max_text_chars))
    };

    let mut project_keys = HashSet::new();
    for (i, p) in m.projects.iter().enumerate() {
        if !is_valid_key(&p.key) {
            add(
                C::InvalidKey,
                format!("projects[{i}].key"),
                "bad key syntax",
            );
        } else if !project_keys.insert(p.key.as_str()) {
            add(
                C::DuplicateKey,
                format!("projects[{i}].key"),
                "the key is used twice",
            );
        }
        if bad_text(&p.name) || too_long(&p.name, limits.max_text_chars) {
            add(
                C::InvalidManifest,
                format!("projects[{i}].name"),
                "must be short text",
            );
        }
        for (name, v) in [
            ("git_remote", &p.git_remote),
            ("default_branch", &p.default_branch),
            ("source_id", &p.source_id),
        ] {
            if optional_text(v) {
                add(
                    C::InvalidManifest,
                    format!("projects[{i}].{name}"),
                    "must be short text or null",
                );
            }
        }
    }

    // key -> (index, kind, project key)
    let mut seen: HashMap<&str, (usize, ThreadKind, &str)> = HashMap::new();
    let mut files = HashSet::new();
    for (i, t) in m.threads.iter().enumerate() {
        let loc = |f: &str| format!("threads[{i}].{f}");
        if !is_valid_key(&t.key) {
            add(C::InvalidKey, loc("key"), "bad key syntax");
        } else if seen.contains_key(t.key.as_str()) {
            add(C::DuplicateKey, loc("key"), "the key is used twice");
        }
        if !project_keys.contains(t.project_key.as_str()) {
            add(
                C::InvalidReference,
                loc("project_key"),
                "the project is not in the bundle",
            );
        }
        if bad_text(&t.title) || too_long(&t.title, limits.max_title_chars) {
            add(C::InvalidManifest, loc("title"), "must be short text");
        }
        let created = parse_timestamp(&t.created_at);
        let updated = parse_timestamp(&t.updated_at);
        if created.is_none() {
            add(
                C::InvalidTimestamp,
                loc("created_at"),
                "not an RFC 3339 time",
            );
        }
        if updated.is_none() {
            add(
                C::InvalidTimestamp,
                loc("updated_at"),
                "not an RFC 3339 time",
            );
        }
        if let (Some(c), Some(u)) = (created, updated)
            && u < c
        {
            add(
                C::InvalidTimestamp,
                loc("updated_at"),
                "is before created_at",
            );
        }
        if t.file != format!("sessions/{}.jsonl", t.key) {
            add(C::InvalidPath, loc("file"), "must be sessions/<key>.jsonl");
        } else if !files.insert(t.file.as_str()) {
            add(C::DuplicatePath, loc("file"), "the file is used twice");
        }
        for (name, v) in [
            ("model_hint", &t.model_hint),
            ("branch", &t.branch),
            ("source_id", &t.source_id),
        ] {
            if optional_text(v) {
                add(C::InvalidManifest, loc(name), "must be short text or null");
            }
        }
        if let Some(id) = &t.parent_tool_call_id
            && !is_valid_tool_call_id(id)
        {
            add(
                C::InvalidManifest,
                loc("parent_tool_call_id"),
                "bad tool call id",
            );
        }
        if let Some(id) = &t.fork_entry_id
            && !is_valid_entry_id(id)
        {
            add(
                C::InvalidManifest,
                loc("fork_entry_id"),
                "must be 8 lower case hex characters",
            );
        }

        // The rules of the kinds.
        let (want_parent, want_call, want_fork) = match t.kind {
            ThreadKind::Root => (false, false, false),
            ThreadKind::Delegate => (true, true, false),
            ThreadKind::SideChat | ThreadKind::Fork => (true, false, true),
        };
        for (name, present, want) in [
            ("parent_key", t.parent_key.is_some(), want_parent),
            (
                "parent_tool_call_id",
                t.parent_tool_call_id.is_some(),
                want_call,
            ),
            ("fork_entry_id", t.fork_entry_id.is_some(), want_fork),
        ] {
            if present != want {
                let msg = if want {
                    "is required for this kind"
                } else {
                    "must be null for this kind"
                };
                add(C::InvalidThreadRelation, loc(name), msg);
            }
        }
        if let Some(parent) = &t.parent_key {
            match seen.get(parent.as_str()) {
                Some((_, kind, project)) => {
                    if !matches!(kind, ThreadKind::Root | ThreadKind::Fork) {
                        add(
                            C::InvalidThreadRelation,
                            loc("parent_key"),
                            "the parent must be a root or a fork",
                        );
                    }
                    if *project != t.project_key {
                        add(
                            C::InvalidThreadRelation,
                            loc("parent_key"),
                            "the parent has another project",
                        );
                    }
                }
                None if m.threads.iter().any(|o| &o.key == parent) => {
                    add(
                        C::InvalidOrder,
                        loc("parent_key"),
                        "the parent must come before its child",
                    );
                }
                None => add(
                    C::InvalidReference,
                    loc("parent_key"),
                    "the parent is not in the bundle",
                ),
            }
        }
        seen.entry(t.key.as_str())
            .or_insert((i, t.kind, t.project_key.as_str()));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_and_ids() {
        assert!(is_valid_key("a"));
        assert!(is_valid_key("t-1_x"));
        assert!(!is_valid_key("A"));
        assert!(!is_valid_key("-a"));
        assert!(!is_valid_key(""));
        assert!(!is_valid_key(&"a".repeat(65)));
        assert!(is_valid_pi_session_id("a"));
        assert!(is_valid_pi_session_id("a.b-c_d"));
        assert!(!is_valid_pi_session_id("a."));
        assert!(!is_valid_pi_session_id("_a"));
        assert!(is_valid_entry_id("0123abcd"));
        assert!(!is_valid_entry_id("0123ABCD"));
        assert!(!is_valid_entry_id("0123abc"));
        assert!(is_valid_attachment_name("a.png"));
        assert!(!is_valid_attachment_name(".hidden"));
        assert!(!is_valid_attachment_name("a b"));
    }

    #[test]
    fn times() {
        assert_eq!(parse_timestamp("1970-01-01T00:00:00Z"), Some((0, 0)));
        assert_eq!(parse_timestamp("1970-01-01T01:00:00+01:00"), Some((0, 0)));
        assert_eq!(
            parse_timestamp("2026-12-01T10:00:00.5Z"),
            Some((1_796_119_200, 500_000_000))
        );
        assert!(parse_timestamp("2026-02-29T00:00:00Z").is_none());
        assert!(parse_timestamp("2028-02-29T00:00:00Z").is_some());
        assert!(parse_timestamp("2026-12-01 10:00:00Z").is_none());
        assert!(parse_timestamp("2026-12-01T10:00:00").is_none());
        assert!(parse_timestamp("2026-12-01T10:00:60Z").is_none());
        assert!(parse_timestamp("2026-12-01T10:00:00.Z").is_none());
        assert!(parse_timestamp("2026-12-01t10:00:00z").is_none());
    }

    #[test]
    fn paths() {
        let l = ImportLimits::default();
        let c = |p: &str| classify_archive_path(p, false, &l);
        assert_eq!(c("manifest.json"), Ok(ArchivePath::Manifest));
        assert_eq!(
            c("sessions/a-1.jsonl"),
            Ok(ArchivePath::Session { key: "a-1".into() })
        );
        assert_eq!(
            c("attachments/a/x.png"),
            Ok(ArchivePath::Attachment {
                key: "a".into(),
                name: "x.png".into()
            })
        );
        for bad in [
            "/manifest.json",
            "../manifest.json",
            "sessions/../x",
            "sessions//a.jsonl",
            "sessions\\a.jsonl",
            "./manifest.json",
            "C:/x",
        ] {
            assert_eq!(c(bad), Err(ImportIssueCode::InvalidPath), "{bad}");
        }
        assert_eq!(c("other.txt"), Err(ImportIssueCode::UnexpectedFile));
        assert_eq!(c("sessions/A.jsonl"), Err(ImportIssueCode::UnexpectedFile));
        assert_eq!(c("attachments/a/.x"), Err(ImportIssueCode::InvalidPath));
        assert_eq!(
            classify_archive_path("attachments/a/", true, &l),
            Ok(ArchivePath::Directory)
        );
        assert_eq!(
            classify_archive_path("x/", true, &l),
            Err(ImportIssueCode::UnexpectedFile)
        );
    }

    #[test]
    fn attachment_refs() {
        let r = find_attachment_refs(
            "see <perry-import://attachments/a/x.png> and <perry-import://attachments/B/y>",
        );
        assert_eq!(r[0], Ok(("a".into(), "x.png".into())));
        assert!(r[1].is_err());
        assert!(find_attachment_refs("no ref").is_empty());
    }
    fn sample() -> serde_json::Value {
        let thread = |key: &str,
                      kind: &str,
                      parent: Option<&str>,
                      call: Option<&str>,
                      fork: Option<&str>| {
            serde_json::json!({
                "key": key, "project_key": "p", "title": "T", "created_at": "2026-11-01T10:00:00Z",
                "updated_at": "2026-11-01T11:00:00Z", "kind": kind, "parent_key": parent,
                "parent_tool_call_id": call, "fork_entry_id": fork, "file": format!("sessions/{key}.jsonl"),
                "model_hint": null, "archived": false, "branch": null, "source_id": null
            })
        };
        serde_json::json!({
            "format": "perry-import-v1", "harness": "pi", "session_format": "pi-session-v3",
            "source": {"app": "a", "version": "1", "exported_at": "2026-12-01T00:00:00Z"},
            "projects": [{"key": "p", "name": "P", "git_remote": null, "default_branch": null, "source_id": null}],
            "threads": [
                thread("r", "root", None, None, None),
                thread("d", "delegate", Some("r"), Some("c1"), None),
                thread("s", "side_chat", Some("r"), None, Some("0000000a")),
            ],
            "warnings": [], "counts": {"projects": 1, "threads": 3, "attachments": 0}
        })
    }

    fn codes(v: &serde_json::Value) -> Vec<ImportIssueCode> {
        match parse_manifest(&serde_json::to_vec(v).unwrap()) {
            Ok(m) => validate_manifest(&m, &ImportLimits::default())
                .into_iter()
                .map(|i| i.code)
                .collect(),
            Err(e) => vec![e.code],
        }
    }

    #[test]
    fn a_good_manifest_has_no_issue_and_round_trips() {
        let v = sample();
        assert!(codes(&v).is_empty());
        let m = parse_manifest(&serde_json::to_vec(&v).unwrap()).unwrap();
        assert_eq!(serde_json::to_value(&m).unwrap(), v);
    }

    #[test]
    fn manifest_faults_have_their_codes() {
        let mut v = sample();
        v["harness"] = "x".into();
        assert_eq!(codes(&v), [ImportIssueCode::UnsupportedHarness]);
        let mut v = sample();
        v["threads"][1]["parent_key"] = "nobody".into();
        assert_eq!(codes(&v), [ImportIssueCode::InvalidReference]);
        let mut v = sample();
        v["threads"].as_array_mut().unwrap().swap(0, 1);
        assert_eq!(codes(&v), [ImportIssueCode::InvalidOrder]);
        let mut v = sample();
        v["threads"][2]["parent_key"] = "d".into();
        assert_eq!(codes(&v), [ImportIssueCode::InvalidThreadRelation]);
        let mut v = sample();
        v["threads"][0].as_object_mut().unwrap().remove("branch");
        assert_eq!(codes(&v), [ImportIssueCode::InvalidManifest]);
        let mut v = sample();
        v["counts"]["threads"] = 4.into();
        assert_eq!(codes(&v), [ImportIssueCode::CountMismatch]);
        let mut v = sample();
        v["threads"][0]["updated_at"] = "2026-10-01T00:00:00Z".into();
        assert_eq!(codes(&v), [ImportIssueCode::InvalidTimestamp]);
        let mut v = sample();
        v["threads"][0]["key"] = "R".into();
        assert!(codes(&v).contains(&ImportIssueCode::InvalidKey));
        assert_eq!(
            codes(&serde_json::json!([])),
            [ImportIssueCode::InvalidManifest]
        );
    }

    #[test]
    fn spellings_of_one_remote_are_equal() {
        let same = [
            "git@Example.org:team/app.git",
            "ssh://git@example.org/team/app",
            "ssh://git@example.org:2222/team/app.git/",
            "https://example.org/team/app/",
            "  https://user:pw@EXAMPLE.org/team/app.git  ",
            "https://example.org:443/team/app",
            "git@example.org:/team/app",
        ];
        for text in same {
            assert_eq!(
                normalize_git_remote(text).as_deref(),
                Some("example.org/team/app"),
                "{text}"
            );
        }
    }

    #[test]
    fn different_remotes_stay_different() {
        let a = normalize_git_remote("https://example.org/team/app");
        assert_ne!(a, normalize_git_remote("https://example.org/team/other"));
        assert_ne!(a, normalize_git_remote("https://example.net/team/app"));
        assert_ne!(a, normalize_git_remote("https://example.org/Team/app"));
        assert_ne!(a, normalize_git_remote("https://example.org:8443/team/app"));
        assert_eq!(
            normalize_git_remote("https://example.org:8443/team/app").as_deref(),
            Some("example.org:8443/team/app")
        );
    }

    #[test]
    fn a_remote_with_no_identity_is_none() {
        for text in [
            "",
            "   ",
            "https://example.org",
            "https://example.org/",
            "git@h:",
            "a\nb",
        ] {
            assert_eq!(normalize_git_remote(text), None, "{text:?}");
        }
        assert_eq!(
            normalize_git_remote("/srv/git/app.git").as_deref(),
            Some("srv/git/app")
        );
    }

    #[test]
    fn references_are_replaced_and_bad_ones_stay() {
        let text = "a <perry-import://attachments/root/a.txt> b <perry-import://attachments/root/x.txt> \
                    c <perry-import://attachments/BAD/a.txt> d <perry-import://attachments/root/a.txt";
        let out = replace_attachment_refs(text, |key, name| {
            assert_eq!(key, "root");
            (name == "a.txt").then(|| "/store/a.txt".to_owned())
        });
        assert_eq!(
            out,
            "a /store/a.txt b <perry-import://attachments/root/x.txt> \
             c <perry-import://attachments/BAD/a.txt> d <perry-import://attachments/root/a.txt"
        );
        assert_eq!(replace_attachment_refs("none", |_, _| None), "none");
    }
}
