//! Validator of the session import bundle `perry-import-v1` (WI-128). The spec is
//! `docs/import-format.md`. The route that uses this module comes with WI-129.
//!
//! [`validate_bundle`] reads a tar stream once. It writes nothing. It does not extract files.
//! It applies the limits while it reads, so a large or hostile bundle cannot use much memory.
//! The pure rules (keys, ids, paths, times, the manifest) are in `perry_protocol::import`.

mod session;

use perry_protocol::import::{
    ArchivePath, ImportIssue, ImportIssueCode as C, ImportLimits, Manifest, ManifestThread,
    ThreadKind, classify_archive_path, parse_manifest, validate_manifest,
};
use session::{SessionScan, scan_session};
use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::rc::Rc;

/// The validator stops when it has found this many errors.
const MAX_ERRORS: usize = 200;

/// What the validator knows about one session file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionInfo {
    /// The thread key.
    pub key: String,
    /// The `id` of the pi session header.
    pub header_id: String,
    /// The number of entries after the header.
    pub entry_count: usize,
    /// The id of the last entry (`None` for a file with no entry).
    pub last_entry_id: Option<String>,
    /// The keys of other threads that valid references in this file name (WI-133). These
    /// references are in the copied part of a side chat or a fork. The list has no repeat.
    pub linked_keys: Vec<String>,
}

/// An attachment file of the bundle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttachmentInfo {
    /// The thread key.
    pub key: String,
    /// The file name.
    pub name: String,
    /// The size in bytes.
    pub size: u64,
}

/// The result of a valid bundle.
#[derive(Debug, Clone, PartialEq)]
pub struct BundleReport {
    /// The manifest.
    pub manifest: Manifest,
    /// The session files, in the order of `manifest.threads`.
    pub sessions: Vec<SessionInfo>,
    /// The attachment files, in the order of the tar file.
    pub attachments: Vec<AttachmentInfo>,
    /// Warnings of the validator (they do not refuse the bundle).
    pub warnings: Vec<ImportIssue>,
}

/// A reader that stops at a byte limit.
struct Limited<R> {
    inner: R,
    left: u64,
    exceeded: Rc<Cell<bool>>,
}

impl<R: Read> Read for Limited<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let want = buf
            .len()
            .min(usize::try_from(self.left.saturating_add(1)).unwrap_or(usize::MAX));
        let n = self.inner.read(&mut buf[..want])?;
        if n as u64 > self.left {
            self.exceeded.set(true);
            return Err(std::io::Error::other("bundle too large"));
        }
        self.left -= n as u64;
        Ok(n)
    }
}

/// Collects the issues of one run.
#[derive(Default)]
pub(crate) struct Issues {
    pub errors: Vec<ImportIssue>,
    pub warnings: Vec<ImportIssue>,
}

impl Issues {
    pub fn error(&mut self, code: C, location: impl Into<String>, message: impl Into<String>) {
        if self.errors.len() < MAX_ERRORS {
            self.errors.push(ImportIssue::new(code, location, message));
        }
    }

    pub fn warn(&mut self, code: C, location: impl Into<String>, message: impl Into<String>) {
        if self.warnings.len() < MAX_ERRORS {
            self.warnings
                .push(ImportIssue::new(code, location, message));
        }
    }

    pub fn full(&self) -> bool {
        self.errors.len() >= MAX_ERRORS
    }
}

/// Check a bundle. The result is the report, or all errors (up to 200). A warning does not
/// refuse a bundle. The reader is the tar file, not compressed.
pub fn validate_bundle<R: Read>(
    reader: R,
    limits: &ImportLimits,
) -> Result<BundleReport, Vec<ImportIssue>> {
    let exceeded = Rc::new(Cell::new(false));
    let limited = Limited {
        inner: reader,
        left: limits.max_bundle_bytes,
        exceeded: exceeded.clone(),
    };
    let mut issues = Issues::default();
    let result = run(limited, limits, &mut issues);
    if exceeded.get() {
        return Err(vec![ImportIssue::new(
            C::BundleTooLarge,
            "bundle",
            format!(
                "the bundle is larger than {} bytes",
                limits.max_bundle_bytes
            ),
        )]);
    }
    match result {
        Ok(report) if issues.errors.is_empty() => Ok(BundleReport {
            warnings: issues.warnings,
            ..report
        }),
        Ok(_) => Err(issues.errors),
        Err(e) => {
            issues.errors.push(e);
            Err(issues.errors)
        }
    }
}

fn io_issue(path: &str, e: &std::io::Error) -> ImportIssue {
    ImportIssue::new(
        C::InvalidTar,
        path,
        format!("cannot read the tar file: {e}"),
    )
}

/// What the validator keeps of a session file for the checks across files.
struct Kept {
    scan: SessionScan,
}

fn run<R: Read>(
    reader: R,
    limits: &ImportLimits,
    issues: &mut Issues,
) -> Result<BundleReport, ImportIssue> {
    let mut archive = tar::Archive::new(reader);
    let entries = archive.entries().map_err(|e| io_issue("bundle", &e))?;

    let mut manifest: Option<Manifest> = None;
    let mut seen_paths: HashSet<String> = HashSet::new();
    let mut files = 0usize;
    let mut attachments: Vec<AttachmentInfo> = Vec::new();
    let mut kept: HashMap<String, Kept> = HashMap::new();
    let mut header_ids: HashMap<String, String> = HashMap::new();
    let mut thread_index: HashMap<String, usize> = HashMap::new();
    // Threads whose entries the later checks need (a fork or a side chat, and its parent).
    let mut need_entries: HashSet<String> = HashSet::new();

    for entry in entries {
        if issues.full() {
            break;
        }
        let mut entry = entry.map_err(|e| io_issue("bundle", &e))?;
        let raw = entry.path_bytes().into_owned();
        let Ok(path) = String::from_utf8(raw) else {
            return Err(ImportIssue::new(
                C::InvalidPath,
                "bundle",
                "a path is not UTF-8",
            ));
        };
        let kind = entry.header().entry_type();
        let is_dir = kind.is_dir();
        if !(is_dir || kind.is_file()) {
            return Err(ImportIssue::new(
                C::InvalidEntryType,
                path,
                "only regular files and directories are allowed",
            ));
        }
        let class = match classify_archive_path(&path, is_dir, limits) {
            Ok(c) => c,
            Err(code) => {
                return Err(ImportIssue::new(
                    code,
                    shorten(&path),
                    "the path is not allowed",
                ));
            }
        };
        if matches!(class, ArchivePath::Directory) {
            if !seen_paths.insert(path.trim_end_matches('/').to_owned()) {
                return Err(ImportIssue::new(
                    C::DuplicatePath,
                    path,
                    "the path is in the bundle twice",
                ));
            }
            continue;
        }
        if !seen_paths.insert(path.clone()) {
            return Err(ImportIssue::new(
                C::DuplicatePath,
                path,
                "the path is in the bundle twice",
            ));
        }
        files += 1;
        if files > limits.max_files {
            return Err(ImportIssue::new(
                C::TooManyFiles,
                "bundle",
                format!("more than {} files", limits.max_files),
            ));
        }
        let size = entry.size();
        match class {
            ArchivePath::Manifest => {
                if manifest.is_some() || files != 1 {
                    return Err(ImportIssue::new(
                        C::MissingManifest,
                        path,
                        "manifest.json must be the first file",
                    ));
                }
                if size > limits.max_manifest_bytes {
                    return Err(ImportIssue::new(
                        C::FileTooLarge,
                        path,
                        "the manifest is too large",
                    ));
                }
                let mut buf = Vec::with_capacity(size as usize);
                entry
                    .read_to_end(&mut buf)
                    .map_err(|e| io_issue(&path, &e))?;
                let m = parse_manifest(&buf)?;
                for issue in validate_manifest(&m, limits) {
                    issues.error(issue.code, issue.location, issue.message);
                }
                for (i, t) in m.threads.iter().enumerate() {
                    thread_index.entry(t.key.clone()).or_insert(i);
                    if matches!(t.kind, ThreadKind::Fork | ThreadKind::SideChat) {
                        need_entries.insert(t.key.clone());
                        if let Some(p) = &t.parent_key {
                            need_entries.insert(p.clone());
                        }
                    }
                }
                manifest = Some(m);
            }
            _ if manifest.is_none() => {
                return Err(ImportIssue::new(
                    C::MissingManifest,
                    path,
                    "manifest.json must be the first file",
                ));
            }
            ArchivePath::Session { key } => {
                if !thread_index.contains_key(&key) {
                    issues.error(
                        C::UnexpectedFile,
                        path,
                        "no thread in the manifest has this file",
                    );
                    continue;
                };
                let scan = scan_session(
                    &mut entry,
                    &path,
                    limits,
                    issues,
                    need_entries.contains(&key),
                );
                if let Some(id) = &scan.header_id
                    && let Some(other) = header_ids.insert(id.clone(), key.clone())
                {
                    issues.error(
                        C::DuplicateSessionId,
                        &path,
                        format!("the session id is also in the file of thread `{other}`"),
                    );
                }
                kept.insert(key, Kept { scan });
            }
            ArchivePath::Attachment { key, name } => {
                if !thread_index.contains_key(&key) {
                    issues.error(
                        C::UnexpectedFile,
                        path,
                        "no thread in the manifest has this key",
                    );
                    continue;
                }
                if size > limits.max_attachment_bytes {
                    issues.error(C::FileTooLarge, path, "the attachment is too large");
                    continue;
                }
                attachments.push(AttachmentInfo { key, name, size });
            }
            ArchivePath::Directory => unreachable!("directories are skipped above"),
        }
    }

    // The tar reader stops at the end marker. Read the rest, so that the size limit counts it.
    if !issues.full() {
        let mut rest = archive.into_inner();
        std::io::copy(&mut rest, &mut std::io::sink()).map_err(|e| io_issue("bundle", &e))?;
    }

    let Some(manifest) = manifest else {
        return Err(ImportIssue::new(
            C::MissingManifest,
            "bundle",
            "the bundle has no manifest.json",
        ));
    };
    if issues.full() {
        return Ok(empty_report(manifest));
    }

    if manifest.counts.attachments != attachments.len() as u64 {
        issues.error(
            C::CountMismatch,
            "counts.attachments",
            "does not match the attachment files",
        );
    }
    let attachment_set: HashSet<(&str, &str)> = attachments
        .iter()
        .map(|a| (a.key.as_str(), a.name.as_str()))
        .collect();

    // The line of the fork entry of each side chat and fork. A line up to this one is a copy
    // of the line with the same number in the file of the parent (spec 4.5).
    let mut fork_lines: HashMap<&str, usize> = HashMap::new();
    for (i, t) in manifest.threads.iter().enumerate() {
        if matches!(t.kind, ThreadKind::SideChat | ThreadKind::Fork)
            && let (Some(pk), Some(fork_id), Some(k)) =
                (&t.parent_key, &t.fork_entry_id, kept.get(&t.key))
            && let Some(p) = kept.get(pk)
            && let Some(line) = check_fork(issues, i, t.file.as_str(), fork_id, &k.scan, &p.scan)
        {
            fork_lines.insert(t.key.as_str(), line);
        }
    }
    let threads_by_key: HashMap<&str, &ManifestThread> = manifest
        .threads
        .iter()
        .map(|t| (t.key.as_str(), t))
        .collect();

    let mut linked_keys: HashMap<&str, Vec<String>> = HashMap::new();
    for (i, t) in manifest.threads.iter().enumerate() {
        let Some(k) = kept.get(&t.key) else {
            issues.error(
                C::MissingSession,
                &t.file,
                "the file of the thread is not in the bundle",
            );
            continue;
        };
        // Attachment references.
        let mut linked = std::collections::BTreeSet::new();
        for r in &k.scan.attachment_refs {
            let allowed = reference_allowed(&threads_by_key, &fork_lines, t, r.line, &r.key);
            if !allowed || !attachment_set.contains(&(r.key.as_str(), r.name.as_str())) {
                issues.error(
                    C::InvalidAttachmentRef,
                    format!("{}:{}", t.file, r.line),
                    "the reference names a file that is not valid for this line",
                );
            } else if r.key != t.key {
                linked.insert(r.key.clone());
            }
        }
        linked_keys.insert(t.key.as_str(), linked.into_iter().collect());
        match t.kind {
            ThreadKind::Root => {}
            ThreadKind::Delegate => {
                let (Some(pk), Some(call)) = (&t.parent_key, &t.parent_tool_call_id) else {
                    continue;
                };
                if let Some(p) = kept.get(pk) {
                    let n = p.scan.delegate_calls.iter().filter(|c| *c == call).count();
                    if n != 1 {
                        issues.error(
                            C::InvalidToolCall,
                            format!("threads[{i}].parent_tool_call_id"),
                            format!("the parent file has {n} `delegate` calls with this id (1 is required)"),
                        );
                    }
                }
                let twins = manifest
                    .threads
                    .iter()
                    .take(i)
                    .filter(|o| {
                        o.kind == ThreadKind::Delegate
                            && o.parent_key == t.parent_key
                            && o.parent_tool_call_id == t.parent_tool_call_id
                    })
                    .count();
                if twins > 0 {
                    issues.error(
                        C::InvalidThreadRelation,
                        format!("threads[{i}].parent_tool_call_id"),
                        "another delegate has the same parent and tool call id",
                    );
                }
            }
            // The fork point is checked before this loop.
            ThreadKind::SideChat | ThreadKind::Fork => {}
        }
    }

    let mut sessions = Vec::new();
    for t in &manifest.threads {
        if let Some(k) = kept.get(&t.key) {
            sessions.push(SessionInfo {
                key: t.key.clone(),
                header_id: k.scan.header_id.clone().unwrap_or_default(),
                entry_count: k.scan.entry_count,
                last_entry_id: k.scan.last_entry_id.clone(),
                linked_keys: linked_keys.remove(t.key.as_str()).unwrap_or_default(),
            });
        }
    }
    Ok(BundleReport {
        manifest,
        sessions,
        attachments,
        warnings: Vec::new(),
    })
}

fn empty_report(manifest: Manifest) -> BundleReport {
    BundleReport {
        manifest,
        sessions: Vec::new(),
        attachments: Vec::new(),
        warnings: Vec::new(),
    }
}

/// True when a reference with the thread key `ref_key` is valid on `line` of the file of
/// thread `t` (spec 4.8). A line of the copied part of a side chat or a fork is valid when it
/// is valid on the same line of the parent. Any other line can only name its own thread.
fn reference_allowed(
    threads: &HashMap<&str, &ManifestThread>,
    fork_lines: &HashMap<&str, usize>,
    t: &ManifestThread,
    line: usize,
    ref_key: &str,
) -> bool {
    let mut t = t;
    // A parent chain is not longer than the number of threads, so the loop ends.
    for _ in 0..=threads.len() {
        let copied = fork_lines
            .get(t.key.as_str())
            .is_some_and(|fork_line| line <= *fork_line);
        if !copied {
            return t.key == ref_key;
        }
        let Some(parent) = t.parent_key.as_deref().and_then(|k| threads.get(k)) else {
            return false;
        };
        t = parent;
    }
    false
}

/// The fork point must be in both files at the same place, and the entries before it must be
/// the same lines. It returns the line number of the fork entry when the check passes.
fn check_fork(
    issues: &mut Issues,
    i: usize,
    file: &str,
    fork_id: &str,
    child: &SessionScan,
    parent: &SessionScan,
) -> Option<usize> {
    let loc = format!("threads[{i}].fork_entry_id");
    let (Some(ce), Some(pe)) = (&child.lines, &parent.lines) else {
        return None;
    };
    let Some(ci) = ce.iter().position(|(id, _)| id == fork_id) else {
        issues.error(C::InvalidFork, loc, format!("the entry is not in {file}"));
        return None;
    };
    let Some(pi) = pe.iter().position(|(id, _)| id == fork_id) else {
        issues.error(C::InvalidFork, loc, "the entry is not in the parent file");
        return None;
    };
    if ci != pi || ce[..=ci] != pe[..=pi] {
        issues.error(
            C::InvalidFork,
            loc,
            "the entries up to the fork point are not the same lines as in the parent file",
        );
        return None;
    }
    // Line 1 is the header. The entry with the index `ci` is on line `ci + 2`.
    Some(ci + 2)
}

fn shorten(s: &str) -> String {
    s.chars().take(120).collect()
}
