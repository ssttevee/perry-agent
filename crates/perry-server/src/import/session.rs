//! The check of one pi session file (version 3) of an import bundle.

use super::Issues;
use base64::Engine;
use perry_protocol::import::{
    ImportIssueCode as C, ImportLimits, find_attachment_refs, is_valid_entry_id,
    is_valid_pi_session_id, is_valid_tool_call_id, parse_timestamp,
};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::io::{BufRead, BufReader, Read};

const STOP_REASONS: [&str; 5] = ["stop", "length", "toolUse", "error", "aborted"];
const IMAGE_TYPES: [&str; 4] = ["image/png", "image/jpeg", "image/gif", "image/webp"];
const ENTRY_TYPES: [&str; 11] = [
    "message",
    "model_change",
    "thinking_level_change",
    "session_info",
    "label",
    "usage",
    "compaction",
    "branch_summary",
    "custom",
    "custom_message",
    "context_edit",
];

/// A reference to an attachment in a session file.
pub(crate) struct AttachmentRef {
    pub line: usize,
    pub key: String,
    pub name: String,
}

/// What the scan of a session file finds, for the checks across files.
#[derive(Default)]
pub(crate) struct SessionScan {
    pub header_id: Option<String>,
    pub entry_count: usize,
    pub last_entry_id: Option<String>,
    /// The ids of the tool calls with the name `delegate`.
    pub delegate_calls: Vec<String>,
    pub attachment_refs: Vec<AttachmentRef>,
    /// The id and the hash of each entry line (only when the caller needs them).
    pub lines: Option<Vec<(String, [u8; 32])>>,
}

/// Read the next line of at most `max` bytes (without the line end). Returns `Ok(None)` at the
/// end of the file and `Err(())` for a line that is too long.
fn next_line<R: BufRead>(
    r: &mut R,
    buf: &mut Vec<u8>,
    max: usize,
) -> Result<Option<()>, LineError> {
    buf.clear();
    let n = r
        .by_ref()
        .take(max as u64 + 2)
        .read_until(b'\n', buf)
        .map_err(|e| LineError::Io(e.to_string()))?;
    if n == 0 {
        return Ok(None);
    }
    if buf.last() == Some(&b'\n') {
        buf.pop();
    } else if n as u64 >= max as u64 + 2 {
        return Err(LineError::TooLong);
    }
    if buf.last() == Some(&b'\r') {
        buf.pop();
    }
    if buf.len() > max {
        return Err(LineError::TooLong);
    }
    Ok(Some(()))
}

enum LineError {
    TooLong,
    Io(String),
}

pub(crate) fn scan_session<R: Read>(
    reader: R,
    path: &str,
    limits: &ImportLimits,
    issues: &mut Issues,
    keep_lines: bool,
) -> SessionScan {
    let mut scan = SessionScan::default();
    let mut kept = Vec::new();
    let mut reader = BufReader::new(reader);
    let mut buf = Vec::new();
    let mut line_no = 0usize;
    let mut ids: HashSet<String> = HashSet::new();
    let mut prev: Option<String> = None;
    let mut calls: Vec<(String, usize)> = Vec::new();
    let mut call_ids: HashSet<String> = HashSet::new();
    let mut result_ids: HashSet<String> = HashSet::new();
    let mut has_title = false;

    loop {
        if issues.full() {
            return scan;
        }
        match next_line(&mut reader, &mut buf, limits.max_line_bytes) {
            Ok(Some(())) => {}
            Ok(None) => break,
            Err(LineError::TooLong) => {
                issues.error(
                    C::LineTooLarge,
                    format!("{path}:{}", line_no + 1),
                    format!("a line is longer than {} bytes", limits.max_line_bytes),
                );
                return scan;
            }
            Err(LineError::Io(e)) => {
                issues.error(C::InvalidTar, path, format!("cannot read the file: {e}"));
                return scan;
            }
        }
        line_no += 1;
        let loc = format!("{path}:{line_no}");
        let value: Value = match serde_json::from_slice(&buf) {
            Ok(v) => v,
            Err(_) => {
                issues.error(
                    C::InvalidSessionJson,
                    loc,
                    "the line is not valid JSON (blank lines are not allowed)",
                );
                return scan;
            }
        };
        let Some(obj) = value.as_object() else {
            issues.error(C::InvalidSessionJson, loc, "the line is not a JSON object");
            return scan;
        };

        if line_no == 1 {
            if !check_header(obj, &loc, issues) {
                return scan;
            }
            scan.header_id = obj.get("id").and_then(Value::as_str).map(str::to_owned);
            continue;
        }

        // An entry.
        let ty = obj.get("type").and_then(Value::as_str).unwrap_or_default();
        if !ENTRY_TYPES.contains(&ty) {
            issues.error(C::InvalidEntry, &loc, "unknown entry type");
            return scan;
        }
        let id = obj.get("id").and_then(Value::as_str).unwrap_or_default();
        if !is_valid_entry_id(id) {
            issues.error(
                C::InvalidEntry,
                &loc,
                "`id` must be 8 lower case hex characters",
            );
            return scan;
        }
        if !ids.insert(id.to_owned()) {
            issues.error(C::DuplicateEntryId, &loc, "the entry id is used twice");
            return scan;
        }
        let parent_ok = match (obj.get("parentId"), &prev) {
            (Some(Value::Null), None) => true,
            (Some(Value::String(p)), Some(prev)) => p == prev,
            _ => false,
        };
        if !parent_ok {
            issues.error(
                C::InvalidParentChain,
                &loc,
                "`parentId` must be null for the first entry and the id of the line before for all others",
            );
            return scan;
        }
        if obj
            .get("timestamp")
            .and_then(Value::as_str)
            .and_then(parse_timestamp)
            .is_none()
        {
            issues.error(
                C::InvalidTimestamp,
                &loc,
                "`timestamp` must be an RFC 3339 time",
            );
        }
        prev = Some(id.to_owned());
        scan.entry_count += 1;
        scan.last_entry_id = Some(id.to_owned());
        if keep_lines {
            kept.push((id.to_owned(), Sha256::digest(&buf).into()));
        }

        let mut ctx = EntryCtx {
            loc: &loc,
            line: line_no,
            issues,
            scan: &mut scan,
            calls: &mut calls,
            call_ids: &mut call_ids,
            result_ids: &mut result_ids,
            earlier: &ids,
        };
        check_entry(obj, ty, &mut ctx, &mut has_title);
    }

    if line_no == 0 {
        issues.error(C::InvalidSessionHeader, path, "the file is empty");
        return scan;
    }
    if !has_title {
        issues.error(
            C::InvalidEntry,
            path,
            "the file has no `session_info` entry with a `name`",
        );
    }
    for (id, line) in &calls {
        if !result_ids.contains(id) {
            issues.warn(
                C::UnmatchedToolCall,
                format!("{path}:{line}"),
                "a tool call has no result (pi adds an error result)",
            );
        }
    }
    if keep_lines {
        scan.lines = Some(kept);
    }
    scan
}

fn check_header(obj: &Map<String, Value>, loc: &str, issues: &mut Issues) -> bool {
    let mut ok = true;
    let mut bad = |msg: &str| {
        issues.error(C::InvalidSessionHeader, loc, msg);
        ok = false;
    };
    if obj.get("type").and_then(Value::as_str) != Some("session") {
        bad("the first line must be the header with `type` \"session\"");
    }
    if obj.get("version").and_then(Value::as_u64) != Some(3) {
        bad("`version` must be 3");
    }
    if !obj
        .get("id")
        .and_then(Value::as_str)
        .is_some_and(is_valid_pi_session_id)
    {
        bad("`id` is not a valid pi session id");
    }
    if obj
        .get("timestamp")
        .and_then(Value::as_str)
        .and_then(parse_timestamp)
        .is_none()
    {
        bad("`timestamp` must be an RFC 3339 time");
    }
    if !obj.get("cwd").is_some_and(Value::is_string) {
        bad("`cwd` must be a string");
    }
    if obj.get("parentSession").is_some_and(|v| !v.is_string()) {
        bad("`parentSession` must be a string");
    }
    ok
}

struct EntryCtx<'a> {
    loc: &'a str,
    line: usize,
    issues: &'a mut Issues,
    scan: &'a mut SessionScan,
    calls: &'a mut Vec<(String, usize)>,
    call_ids: &'a mut HashSet<String>,
    result_ids: &'a mut HashSet<String>,
    earlier: &'a HashSet<String>,
}

impl EntryCtx<'_> {
    fn err(&mut self, code: C, msg: &str) {
        self.issues.error(code, self.loc, msg);
    }
}

fn str_field(obj: &Map<String, Value>, name: &str) -> bool {
    obj.get(name).is_some_and(Value::is_string)
}

fn check_entry(obj: &Map<String, Value>, ty: &str, c: &mut EntryCtx, has_title: &mut bool) {
    match ty {
        "message" => match obj.get("message").and_then(Value::as_object) {
            Some(m) => check_message(m, c),
            None => c.err(C::InvalidMessage, "`message` must be an object"),
        },
        "model_change" => {
            if !(str_field(obj, "provider") && str_field(obj, "modelId")) {
                c.err(C::InvalidEntry, "`provider` and `modelId` must be strings");
            }
        }
        "thinking_level_change" => {
            if !str_field(obj, "thinkingLevel") {
                c.err(C::InvalidEntry, "`thinkingLevel` must be a string");
            }
        }
        "session_info" => match obj.get("name") {
            Some(Value::String(s)) if !s.is_empty() => *has_title = true,
            Some(Value::String(_)) => {}
            _ => c.err(C::InvalidEntry, "`name` must be a string"),
        },
        "label" => {
            if !str_field(obj, "targetId") {
                c.err(C::InvalidEntry, "`targetId` must be a string");
            }
            if obj
                .get("label")
                .is_some_and(|v| !v.is_string() && !v.is_null())
            {
                c.err(C::InvalidEntry, "`label` must be a string");
            }
        }
        "usage" => {
            if !(str_field(obj, "kind") && str_field(obj, "provider") && str_field(obj, "model")) {
                c.err(
                    C::InvalidEntry,
                    "`kind`, `provider` and `model` must be strings",
                );
            }
            if !obj
                .get("usage")
                .and_then(Value::as_object)
                .is_some_and(usage_ok)
            {
                c.err(C::InvalidEntry, "`usage` is not a complete usage object");
            }
        }
        "compaction" => {
            if !str_field(obj, "summary") || !obj.get("tokensBefore").is_some_and(Value::is_number)
            {
                c.err(
                    C::InvalidEntry,
                    "`summary` must be a string and `tokensBefore` a number",
                );
            }
            match obj.get("firstKeptEntryId").and_then(Value::as_str) {
                Some(id)
                    if c.earlier.contains(id)
                        && obj.get("id").and_then(Value::as_str) != Some(id) => {}
                _ => c.err(
                    C::InvalidEntry,
                    "`firstKeptEntryId` must be the id of an earlier entry",
                ),
            }
        }
        "branch_summary" => {
            if !(str_field(obj, "fromId") && str_field(obj, "summary")) {
                c.err(C::InvalidEntry, "`fromId` and `summary` must be strings");
            }
        }
        "custom" => {
            if !str_field(obj, "customType") {
                c.err(C::InvalidEntry, "`customType` must be a string");
            }
        }
        "custom_message" => {
            if !str_field(obj, "customType") || !obj.get("display").is_some_and(Value::is_boolean) {
                c.err(
                    C::InvalidEntry,
                    "`customType` must be a string and `display` a boolean",
                );
            }
            match obj.get("content") {
                Some(content) => check_content(content, c),
                None => c.err(C::InvalidEntry, "`content` is missing"),
            }
        }
        "context_edit" => {
            if !str_field(obj, "targetId") {
                c.err(C::InvalidEntry, "`targetId` must be a string");
            }
            match obj.get("replacement") {
                Some(Value::Null) => {}
                Some(Value::Object(r)) => match r.get("content") {
                    Some(content) => check_content(content, c),
                    None => c.err(C::InvalidEntry, "`replacement.content` is missing"),
                },
                _ => c.err(C::InvalidEntry, "`replacement` must be null or an object"),
            }
        }
        _ => {}
    }
}

fn num(obj: &Map<String, Value>, name: &str) -> bool {
    obj.get(name)
        .is_some_and(|v| v.as_f64().is_some_and(|f| f.is_finite() && f >= 0.0))
}

fn usage_ok(u: &Map<String, Value>) -> bool {
    ["input", "output", "cacheRead", "cacheWrite", "totalTokens"]
        .iter()
        .all(|n| num(u, n))
        && u.get("cost")
            .and_then(Value::as_object)
            .is_some_and(|cost| {
                ["input", "output", "cacheRead", "cacheWrite", "total"]
                    .iter()
                    .all(|n| num(cost, n))
            })
}

fn check_message(m: &Map<String, Value>, c: &mut EntryCtx) {
    let role = m.get("role").and_then(Value::as_str).unwrap_or_default();
    if !matches!(role, "system") && !m.get("timestamp").is_some_and(Value::is_number) {
        c.err(
            C::InvalidMessage,
            "`timestamp` must be a number (milliseconds)",
        );
    }
    match role {
        "user" => match m.get("content") {
            Some(content) => check_content(content, c),
            None => c.err(C::InvalidMessage, "`content` is missing"),
        },
        "assistant" => check_assistant(m, c),
        "toolResult" => {
            match m.get("toolCallId").and_then(Value::as_str) {
                Some(id) if is_valid_tool_call_id(id) => {
                    if c.call_ids.contains(id) {
                        c.result_ids.insert(id.to_owned());
                    } else {
                        c.issues.warn(
                            C::UnmatchedToolResult,
                            c.loc,
                            "a tool result has no call before it",
                        );
                    }
                }
                _ => c.err(
                    C::InvalidToolCall,
                    "`toolCallId` is not a valid tool call id",
                ),
            }
            if !str_field(m, "toolName") || !m.get("isError").is_some_and(Value::is_boolean) {
                c.err(
                    C::InvalidMessage,
                    "`toolName` must be a string and `isError` a boolean",
                );
            }
            match m.get("content") {
                Some(content @ Value::Array(_)) => check_content(content, c),
                _ => c.err(C::InvalidMessage, "`content` must be an array"),
            }
        }
        "bashExecution" => {
            if !(str_field(m, "command") && str_field(m, "output")) {
                c.err(C::InvalidMessage, "`command` and `output` must be strings");
            }
            if m.get("exitCode")
                .is_some_and(|v| !v.is_number() && !v.is_null())
            {
                c.err(C::InvalidMessage, "`exitCode` must be a number");
            }
        }
        "system" => {}
        _ => c.err(C::InvalidMessage, "unknown message role"),
    }
}

fn check_assistant(m: &Map<String, Value>, c: &mut EntryCtx) {
    if !(str_field(m, "api") && str_field(m, "provider") && str_field(m, "model")) {
        c.err(
            C::InvalidMessage,
            "`api`, `provider` and `model` must be strings",
        );
    }
    if !m
        .get("usage")
        .and_then(Value::as_object)
        .is_some_and(usage_ok)
    {
        c.err(C::InvalidMessage, "`usage` is not a complete usage object");
    }
    if !m
        .get("stopReason")
        .and_then(Value::as_str)
        .is_some_and(|s| STOP_REASONS.contains(&s))
    {
        c.err(C::InvalidMessage, "`stopReason` is not valid");
    }
    let Some(blocks) = m.get("content").and_then(Value::as_array) else {
        c.err(C::InvalidMessage, "`content` must be an array");
        return;
    };
    for b in blocks {
        let Some(b) = b.as_object() else {
            c.err(C::InvalidMessage, "a content block is not an object");
            continue;
        };
        match b.get("type").and_then(Value::as_str) {
            Some("text") => {
                if !str_field(b, "text") {
                    c.err(C::InvalidMessage, "`text` must be a string");
                }
            }
            Some("thinking") => {
                if !str_field(b, "thinking") {
                    c.err(C::InvalidMessage, "`thinking` must be a string");
                }
            }
            Some("toolCall") => {
                let id = b.get("id").and_then(Value::as_str).unwrap_or_default();
                if !is_valid_tool_call_id(id)
                    || !str_field(b, "name")
                    || !b.get("arguments").is_some_and(Value::is_object)
                {
                    c.err(
                        C::InvalidToolCall,
                        "a tool call needs a valid `id`, a string `name` and an object `arguments`",
                    );
                    continue;
                }
                if !c.call_ids.insert(id.to_owned()) {
                    c.err(
                        C::InvalidToolCall,
                        "a tool call id is used twice in the file",
                    );
                    continue;
                }
                c.calls.push((id.to_owned(), c.line));
                if b.get("name").and_then(Value::as_str) == Some("delegate") {
                    c.scan.delegate_calls.push(id.to_owned());
                }
            }
            _ => c.err(C::InvalidMessage, "unknown content block type"),
        }
    }
}

/// Check the content of a user message, a tool result or a custom message: a string, or an
/// array of text and image blocks. Strings are scanned for attachment references.
fn check_content(content: &Value, c: &mut EntryCtx) {
    match content {
        Value::String(s) => scan_text(s, c),
        Value::Array(blocks) => {
            for b in blocks {
                let Some(b) = b.as_object() else {
                    c.err(C::InvalidMessage, "a content block is not an object");
                    continue;
                };
                match b.get("type").and_then(Value::as_str) {
                    Some("text") => match b.get("text").and_then(Value::as_str) {
                        Some(t) => scan_text(t, c),
                        None => c.err(C::InvalidMessage, "`text` must be a string"),
                    },
                    Some("image") => check_image(b, c),
                    _ => c.err(C::InvalidMessage, "unknown content block type"),
                }
            }
        }
        _ => c.err(C::InvalidMessage, "`content` must be a string or an array"),
    }
}

fn check_image(b: &Map<String, Value>, c: &mut EntryCtx) {
    let mime_ok = b
        .get("mimeType")
        .and_then(Value::as_str)
        .is_some_and(|m| IMAGE_TYPES.contains(&m));
    let data_ok = b.get("data").and_then(Value::as_str).is_some_and(|d| {
        !d.is_empty() && base64::engine::general_purpose::STANDARD.decode(d).is_ok()
    });
    if !mime_ok || !data_ok {
        c.err(
            C::InvalidImage,
            "an image needs a `mimeType` of png, jpeg, gif or webp and non-empty standard base64 `data`",
        );
    }
}

fn scan_text(text: &str, c: &mut EntryCtx) {
    if !text.contains("perry-import://") {
        return;
    }
    for r in find_attachment_refs(text) {
        match r {
            Ok((key, name)) => c.scan.attachment_refs.push(AttachmentRef {
                line: c.line,
                key,
                name,
            }),
            Err(msg) => c.err(C::InvalidAttachmentRef, &msg),
        }
    }
}
