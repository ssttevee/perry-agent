//! Side chats, version 2: the context of the main session and the read tool (design-v4
//! section 5).
//!
//! The runner serves two loopback routes to the Perry pi extension of a side chat:
//!
//! - `GET /side-chat/context`: the text for the `before_agent_start` hook (the first block, or
//!   a delta block, or nothing).
//! - `GET /side-chat/parent/entries`: one page of the main session transcript for the
//!   `read_thread` tool.
//!
//! The parent is the one that the server named at the start of the side chat. The extension
//! cannot choose another parent. The runner reads the parent from its live pi process
//! (`get_entries`) when it runs, else from the session file of the parent.
//!
//! The text and paging code here has no I/O. It works on the entries of a pi session (see
//! `docs/session-format.md` of pi): `message` entries (`user`, `assistant`, `toolResult`) and
//! `custom_message` entries.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use perry_protocol::SessionId;
use serde_json::{Value, json};

use crate::pi::PiBackend;
use crate::supervisor::SessionSupervisor;

/// The `customType` of the context message of a side chat.
pub const CONTEXT_TYPE: &str = "perry-side-chat-context";
/// The most characters of the first block.
pub const CONTEXT_MAX_CHARS: usize = 8000;
/// The most characters of a delta block.
pub const DELTA_MAX_CHARS: usize = 4000;
/// The most characters of one line of activity.
pub const LINE_MAX_CHARS: usize = 240;
/// The most items that the read tool returns for one call.
pub const READ_MAX_LIMIT: usize = 100;
/// The most characters of one item that the read tool returns.
pub const READ_MAX_ITEM_CHARS: usize = 20_000;
const READ_DEFAULT_LIMIT: usize = 20;
const READ_DEFAULT_ITEM_CHARS: usize = 2000;

const EARLIER_CUT: &str = "- Earlier items cut.";

/// What the runner knows about the parent of a side chat.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SideChatLink {
    pub parent: SessionId,
    /// The session file of the parent, as the server knew it at the start.
    pub parent_file: Option<PathBuf>,
    /// The last entry that came from the parent when the side chat forked.
    pub fork_entry_id: Option<String>,
}

/// The side chats of this runner.
#[derive(Default)]
pub struct SideChats {
    links: Mutex<HashMap<SessionId, SideChatLink>>,
}

impl SideChats {
    pub fn set(&self, side_chat: SessionId, link: SideChatLink) {
        self.links
            .lock()
            .expect("side chat links lock")
            .insert(side_chat, link);
    }

    pub fn get(&self, side_chat: SessionId) -> Option<SideChatLink> {
        self.links
            .lock()
            .expect("side chat links lock")
            .get(&side_chat)
            .cloned()
    }

    pub fn set_fork_entry(&self, side_chat: SessionId, id: Option<String>) {
        if let Some(link) = self
            .links
            .lock()
            .expect("side chat links lock")
            .get_mut(&side_chat)
        {
            link.fork_entry_id = id;
        }
    }

    pub fn forget(&self, side_chat: SessionId) {
        self.links
            .lock()
            .expect("side chat links lock")
            .remove(&side_chat);
    }
}

// ---- session files ----

/// Read a pi session file. Returns the header and the other entries in file order. A line that
/// is not JSON (for example a line that pi is still writing) is skipped. A missing file is an
/// error.
pub async fn read_session_file(path: &Path) -> std::io::Result<(Option<Value>, Vec<Value>)> {
    let text = tokio::fs::read_to_string(path).await?;
    Ok(parse_session(&text))
}

/// Parse the text of a pi session file (see [`read_session_file`]). It is CPU work, so a caller
/// with a time limit runs it in a blocking task.
pub fn parse_session(text: &str) -> (Option<Value>, Vec<Value>) {
    let mut header = None;
    let mut entries = Vec::new();
    for line in text.lines() {
        let Ok(value) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if value.get("type").and_then(Value::as_str) == Some("session") {
            header.get_or_insert(value);
        } else {
            entries.push(value);
        }
    }
    (header, entries)
}

fn entry_id(entry: &Value) -> Option<&str> {
    entry.get("id").and_then(Value::as_str)
}

/// The fork point of a side chat file: the id of its last entry that came from the parent.
///
/// An entry that came from the parent has the id of an entry of the parent file (pi keeps the
/// ids at a fork), and the side chat makes new ids. When the parent file is not known, an entry
/// that is not later than the header counts as an entry of the parent. `None` when the side
/// chat has no such entry (the parent was empty).
pub fn fork_point(
    header: Option<&Value>,
    entries: &[Value],
    parent_ids: Option<&HashSet<String>>,
) -> Option<String> {
    let header_time = header
        .and_then(|h| h.get("timestamp"))
        .and_then(Value::as_str);
    let from_parent = |entry: &Value| match parent_ids {
        Some(ids) => entry_id(entry).is_some_and(|id| ids.contains(id)),
        None => match (entry.get("timestamp").and_then(Value::as_str), header_time) {
            (Some(at), Some(limit)) => at <= limit,
            _ => false,
        },
    };
    entries
        .iter()
        .rfind(|entry| from_parent(entry))
        .and_then(entry_id)
        .map(str::to_owned)
}

/// Find the fork point of the file of a side chat that the runner has just forked.
pub async fn fork_point_of_file(side_file: &Path, parent_file: Option<&Path>) -> Option<String> {
    let (header, entries) = read_session_file(side_file).await.ok()?;
    let parent_ids = match parent_file {
        Some(path) => read_session_file(path).await.ok().map(|(_, parent)| {
            parent
                .iter()
                .filter_map(entry_id)
                .map(str::to_owned)
                .collect::<HashSet<_>>()
        }),
        None => None,
    };
    fork_point(header.as_ref(), &entries, parent_ids.as_ref())
}

/// The cursor of the newest context message in the entries of a side chat.
///
/// `None`: there is no context message yet (this is the first turn). `Some(None)`: the newest
/// context message covers no parent entry. `Some(Some(id))`: it covers the parent up to `id`.
pub fn context_cursor(entries: &[Value]) -> Option<Option<String>> {
    entries
        .iter()
        .rfind(|e| {
            e.get("type").and_then(Value::as_str) == Some("custom_message")
                && e.get("customType").and_then(Value::as_str) == Some(CONTEXT_TYPE)
        })
        .map(|e| {
            e.get("details")
                .and_then(|d| d.get("through_entry_id"))
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
}

/// The entries after the entry `cursor`. `None` for the cursor means all entries. A cursor that
/// is not in the list (the parent changed in an unusual way) also gives all entries, so no
/// activity is lost. The second value tells that the cursor was lost.
pub fn entries_after<'a>(entries: &'a [Value], cursor: Option<&str>) -> (&'a [Value], bool) {
    let Some(cursor) = cursor else {
        return (entries, false);
    };
    match entries.iter().position(|e| entry_id(e) == Some(cursor)) {
        Some(at) => (&entries[at + 1..], false),
        None => (entries, true),
    }
}

// ---- text of entries ----

/// The text blocks of a message content (a string, or a list of blocks).
fn content_text(content: &Value) -> String {
    match content {
        Value::String(text) => text.clone(),
        Value::Array(blocks) => blocks
            .iter()
            .filter(|b| b.get("type").and_then(Value::as_str) == Some("text"))
            .filter_map(|b| b.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// Collapse white space and cut to `max` characters (the cut text ends in `...`).
pub fn compact(text: &str, max: usize) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= max {
        return flat;
    }
    let mut out: String = flat.chars().take(max.saturating_sub(3)).collect();
    out.push_str("...");
    out
}

fn tool_calls(message: &Value) -> Vec<&Value> {
    message
        .get("content")
        .and_then(Value::as_array)
        .map(|blocks| {
            blocks
                .iter()
                .filter(|b| b.get("type").and_then(Value::as_str) == Some("toolCall"))
                .collect()
        })
        .unwrap_or_default()
}

fn tool_path(args: &Value) -> Option<&str> {
    ["path", "file_path", "filePath"]
        .iter()
        .find_map(|k| args.get(*k).and_then(Value::as_str))
}

/// One line for a tool call of the activity list, or `None` for a call that changes nothing and
/// runs nothing (for example `read`).
fn tool_line(call: &Value) -> Option<String> {
    let name = call.get("name").and_then(Value::as_str)?;
    let args = call.get("arguments").unwrap_or(&Value::Null);
    match name {
        "bash" => {
            let command = args.get("command").and_then(Value::as_str)?;
            Some(format!("- Command: {}", compact(command, LINE_MAX_CHARS)))
        }
        "edit" | "write" => {
            let path = tool_path(args)?;
            Some(format!("- File change: {}", compact(path, LINE_MAX_CHARS)))
        }
        _ => None,
    }
}

/// The activity lines of the entries: user and assistant messages, commands and file changes.
/// Other entries give no line.
pub fn activity_lines(entries: &[Value]) -> Vec<String> {
    let mut lines = Vec::new();
    for entry in entries {
        if entry.get("type").and_then(Value::as_str) != Some("message") {
            continue;
        }
        let Some(message) = entry.get("message") else {
            continue;
        };
        let text_of = |message: &Value| {
            compact(
                &content_text(message.get("content").unwrap_or(&Value::Null)),
                LINE_MAX_CHARS,
            )
        };
        match message.get("role").and_then(Value::as_str) {
            Some("user") => {
                let text = text_of(message);
                if !text.is_empty() {
                    lines.push(format!("- User: {text}"));
                }
            }
            Some("assistant") => {
                let text = text_of(message);
                if !text.is_empty() {
                    lines.push(format!("- Assistant: {text}"));
                }
                lines.extend(tool_calls(message).into_iter().filter_map(tool_line));
            }
            _ => {}
        }
    }
    lines
}

// ---- the context block ----

/// What `build_block` needs.
pub struct BlockInput<'a> {
    /// The first block of the side chat (with the framing) or a delta block.
    pub first: bool,
    /// The activity lines, oldest first.
    pub lines: &'a [String],
    /// The parent has no session file and no live process yet.
    pub no_transcript: bool,
    /// The cursor was not in the parent transcript, so the block shows older items.
    pub cursor_lost: bool,
}

/// Build a context block under the cap. It keeps the newest lines.
pub fn build_block(input: &BlockInput<'_>) -> String {
    let (head, tail, max): (&[&str], &[&str], usize) = if input.first {
        (
            &[
                "You are in a side chat beside the main session. The main session may still be running in the same directory. Answer the user's questions. Do not continue or redo the main session's task.",
                "",
                "Main session activity since this side chat started:",
            ],
            &[
                "",
                "Use the read_thread tool with thread=\"parent\" to see the main session's live transcript.",
            ],
            CONTEXT_MAX_CHARS,
        )
    } else {
        (
            &["Main session activity since your last turn:"],
            &["Use the read_thread tool with thread=\"parent\" for more."],
            DELTA_MAX_CHARS,
        )
    };
    let mut used: usize = head
        .iter()
        .chain(tail.iter())
        .map(|l| l.chars().count() + 1)
        .sum();
    let mut body: Vec<String> = Vec::new();
    if input.no_transcript {
        body.push("- The main session has no transcript yet.".to_owned());
    } else if input.lines.is_empty() {
        body.push("- No new activity.".to_owned());
    } else {
        // Take lines from the newest to the oldest while they fit. The cut line needs room
        // when an older line stays out.
        let cut_cost = EARLIER_CUT.chars().count() + 1;
        let mut taken: Vec<&String> = Vec::new();
        let mut dropped = false;
        for (index, line) in input.lines.iter().enumerate().rev() {
            let cost = line.chars().count() + 1;
            let reserve = if index > 0 { cut_cost } else { 0 };
            if used + cost + reserve > max {
                dropped = true;
                break;
            }
            used += cost;
            taken.push(line);
        }
        if dropped || input.cursor_lost {
            body.push(EARLIER_CUT.to_owned());
        }
        body.extend(taken.into_iter().rev().cloned());
    }
    let mut out: Vec<&str> = head.to_vec();
    out.extend(body.iter().map(String::as_str));
    out.extend(tail.iter());
    out.join("\n")
}

// ---- the read tool ----

/// One item of a transcript for the read tool. The search of `thread_search.rs` uses the same
/// items, so the position of a hit is the position that the read tool shows.
pub struct Item {
    pub id: String,
    /// `user`, `assistant` or `tool_result`.
    pub role: &'static str,
    pub text: String,
    pub tool: Option<String>,
    /// The `timestamp` of the entry.
    pub timestamp: Option<String>,
}

/// The items of a list of entries. The position of an item is its index in the result.
pub fn items_of(entries: &[Value]) -> Vec<Item> {
    let mut items = Vec::new();
    for entry in entries {
        if entry.get("type").and_then(Value::as_str) != Some("message") {
            continue;
        }
        let (Some(id), Some(message)) = (entry_id(entry), entry.get("message")) else {
            continue;
        };
        let content = message.get("content").unwrap_or(&Value::Null);
        let timestamp = entry
            .get("timestamp")
            .and_then(Value::as_str)
            .map(str::to_owned);
        match message.get("role").and_then(Value::as_str) {
            Some("user") => items.push(Item {
                id: id.to_owned(),
                role: "user",
                text: content_text(content),
                tool: None,
                timestamp,
            }),
            Some("assistant") => {
                let mut text = content_text(content);
                for call in tool_calls(message) {
                    let name = call.get("name").and_then(Value::as_str).unwrap_or("tool");
                    let args = call
                        .get("arguments")
                        .map_or(String::new(), Value::to_string);
                    if !text.is_empty() {
                        text.push('\n');
                    }
                    text.push_str(&format!("[tool call {name}] {args}"));
                }
                if !text.is_empty() {
                    items.push(Item {
                        id: id.to_owned(),
                        role: "assistant",
                        text,
                        tool: None,
                        timestamp,
                    });
                }
            }
            Some("toolResult") => items.push(Item {
                id: id.to_owned(),
                role: "tool_result",
                text: content_text(content),
                tool: message
                    .get("toolName")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                timestamp,
            }),
            _ => {}
        }
    }
    items
}

/// The parameters of one call of the read tool.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ReadQuery {
    /// Return items with a position lower than this one. `None` starts at the newest item.
    pub before: Option<usize>,
    pub limit: Option<usize>,
    pub max_chars_per_item: Option<usize>,
}

impl ReadQuery {
    /// Read the query string of the route. A value that is not a number is an error text.
    pub fn parse(query: Option<&str>) -> Result<Self, String> {
        let mut out = Self::default();
        for pair in query
            .unwrap_or_default()
            .split('&')
            .filter(|p| !p.is_empty())
        {
            let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
            let number = || {
                value
                    .parse::<usize>()
                    .map_err(|_| format!("{key} must be a whole number"))
            };
            match key {
                "before" => out.before = Some(number()?),
                "limit" => out.limit = Some(number()?),
                "max_chars_per_item" => out.max_chars_per_item = Some(number()?),
                _ => {}
            }
        }
        Ok(out)
    }
}

/// Build one page of the read tool answer. Items are newest first. A position is the index of
/// the item in the transcript from the start, so it does not change when the parent adds items.
pub fn read_page(entries: &[Value], query: &ReadQuery, status: &str, live: bool) -> Value {
    let items = items_of(entries);
    let limit = query
        .limit
        .unwrap_or(READ_DEFAULT_LIMIT)
        .clamp(1, READ_MAX_LIMIT);
    let max_chars = query
        .max_chars_per_item
        .unwrap_or(READ_DEFAULT_ITEM_CHARS)
        .clamp(1, READ_MAX_ITEM_CHARS);
    let end = query.before.unwrap_or(items.len()).min(items.len());
    let start = end.saturating_sub(limit);
    let page: Vec<Value> = (start..end)
        .rev()
        .map(|position| {
            let item = &items[position];
            let total = item.text.chars().count();
            let text = if total > max_chars {
                let mut cut: String = item.text.chars().take(max_chars).collect();
                cut.push_str(&format!("... [{} more characters cut]", total - max_chars));
                cut
            } else {
                item.text.clone()
            };
            let mut value = json!({
                "position": position,
                "id": item.id,
                "role": item.role,
                "text": text,
            });
            if let Some(tool) = &item.tool {
                value["tool"] = json!(tool);
            }
            value
        })
        .collect();
    json!({
        "status": status,
        "live": live,
        "total": items.len(),
        "items": page,
        "next_before": if start > 0 { json!(start) } else { Value::Null },
    })
}

// ---- reading the parent ----

/// The parent transcript, as the runner read it.
pub struct ParentRead {
    pub entries: Vec<Value>,
    /// The entries came from a live pi process.
    pub live: bool,
    /// `entries` has only the entries after the `since` id that the caller gave.
    pub since_applied: bool,
    /// The parent agent runs a turn.
    pub busy: bool,
    /// The parent has no session file and no live process.
    pub no_transcript: bool,
}

impl ParentRead {
    pub fn status(&self) -> &'static str {
        if self.busy { "running" } else { "idle" }
    }
}

fn entries_of_response(response: &Value) -> Option<Vec<Value>> {
    if response.get("success").and_then(Value::as_bool) != Some(true) {
        return None;
    }
    response
        .get("data")
        .and_then(|d| d.get("entries"))
        .and_then(Value::as_array)
        .cloned()
}

/// Read the parent transcript. With `since`, a live read can return only the entries after
/// that id (`since_applied` tells). A read of the file always returns all entries.
pub async fn read_parent(
    supervisor: &SessionSupervisor<PiBackend>,
    link: &SideChatLink,
    since: Option<&str>,
) -> ParentRead {
    let key = link.parent.to_string();
    let mut file = link.parent_file.clone();
    let mut busy = false;
    if let Ok(status) = supervisor.status(&key).await {
        busy = status.busy;
        if let Some(known) = status.session_file {
            file = Some(known);
        }
        if status.running {
            let mut command = json!({"type": "get_entries"});
            if let Some(since) = since {
                command["since"] = json!(since);
            }
            let mut answer = supervisor
                .send(&key, command)
                .await
                .ok()
                .and_then(|r| entries_of_response(&r));
            let mut since_applied = since.is_some() && answer.is_some();
            if answer.is_none() && since.is_some() {
                // An unknown cursor is an error in pi. Ask for all entries.
                answer = supervisor
                    .send(&key, json!({"type": "get_entries"}))
                    .await
                    .ok()
                    .and_then(|r| entries_of_response(&r));
                since_applied = false;
            }
            if let Some(entries) = answer {
                return ParentRead {
                    entries,
                    live: true,
                    since_applied,
                    busy,
                    no_transcript: false,
                };
            }
        }
    }
    // The parent has no live process, or it stopped while we asked. Read the file.
    let (entries, no_transcript) = match file {
        Some(path) => match read_session_file(&path).await {
            Ok((_, entries)) => (entries, false),
            Err(_) => (Vec::new(), true),
        },
        None => (Vec::new(), true),
    };
    ParentRead {
        entries,
        live: false,
        since_applied: false,
        busy,
        no_transcript,
    }
}

/// The answer of `GET /side-chat/context`.
pub struct ContextAnswer {
    pub text: Option<String>,
    pub through_entry_id: Option<String>,
}

impl ContextAnswer {
    pub fn to_json(&self) -> Value {
        json!({"text": self.text, "through_entry_id": self.through_entry_id})
    }
}

/// Make the context for the next turn of a side chat.
///
/// `side_file` is the session file of the side chat. The cursor is in its newest context
/// message. A side chat with no such message gets the first block, and its cursor is the fork
/// point.
pub async fn context(
    supervisor: &SessionSupervisor<PiBackend>,
    link: &SideChatLink,
    side_file: Option<&Path>,
) -> ContextAnswer {
    let own = match side_file {
        Some(path) => read_session_file(path)
            .await
            .map(|(_, e)| e)
            .unwrap_or_default(),
        None => Vec::new(),
    };
    // Only the entries that the side chat made after the fork count. A copied parent entry
    // can never be a cursor of this side chat.
    let previous = context_cursor(entries_after(&own, link.fork_entry_id.as_deref()).0);
    let first = previous.is_none();
    let cursor: Option<String> = match previous {
        Some(cursor) => cursor,
        None => link.fork_entry_id.clone(),
    };
    let parent = read_parent(supervisor, link, cursor.as_deref()).await;
    let (new, lost) = if parent.since_applied {
        (&parent.entries[..], false)
    } else {
        entries_after(&parent.entries, cursor.as_deref())
    };
    let through = new
        .last()
        .and_then(entry_id)
        .map(str::to_owned)
        .or(cursor.clone());
    let lines = activity_lines(new);
    if !first && lines.is_empty() {
        return ContextAnswer {
            text: None,
            through_entry_id: cursor,
        };
    }
    let text = build_block(&BlockInput {
        first,
        lines: &lines,
        no_transcript: first && parent.no_transcript,
        cursor_lost: lost,
    });
    ContextAnswer {
        text: Some(text),
        through_entry_id: through,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn user(id: &str, text: &str) -> Value {
        json!({"type": "message", "id": id, "message": {"role": "user", "content": text}})
    }

    fn assistant(id: &str, text: &str, calls: Vec<Value>) -> Value {
        let mut content = vec![json!({"type": "text", "text": text})];
        content.extend(calls);
        json!({"type": "message", "id": id, "message": {"role": "assistant", "content": content}})
    }

    fn call(name: &str, args: Value) -> Value {
        json!({"type": "toolCall", "id": "c", "name": name, "arguments": args})
    }

    #[test]
    fn lines_cover_messages_commands_and_file_changes() {
        let entries = vec![
            user("1", "  fix\nthe bug "),
            assistant(
                "2",
                "I will look.",
                vec![
                    call("bash", json!({"command": "cargo test"})),
                    call("edit", json!({"path": "src/a.rs", "edits": []})),
                    call("read", json!({"path": "src/b.rs"})),
                ],
            ),
            json!({"type": "message", "id": "3", "message": {"role": "toolResult", "content": "x"}}),
            json!({"type": "custom_message", "id": "4", "customType": "x", "content": "y"}),
        ];
        assert_eq!(
            activity_lines(&entries),
            vec![
                "- User: fix the bug",
                "- Assistant: I will look.",
                "- Command: cargo test",
                "- File change: src/a.rs",
            ]
        );
    }

    #[test]
    fn a_long_line_is_cut_to_240_characters() {
        let long = "é".repeat(500);
        let lines = activity_lines(&[user("1", &long)]);
        let text = lines[0].strip_prefix("- User: ").unwrap();
        assert_eq!(text.chars().count(), LINE_MAX_CHARS);
        assert!(text.ends_with("..."));
    }

    #[test]
    fn the_first_block_keeps_the_newest_lines_and_the_cap() {
        let lines: Vec<String> = (0..400)
            .map(|i| format!("- User: item number {i:04}"))
            .collect();
        let block = build_block(&BlockInput {
            first: true,
            lines: &lines,
            no_transcript: false,
            cursor_lost: false,
        });
        assert!(block.chars().count() <= CONTEXT_MAX_CHARS);
        assert!(block.contains(EARLIER_CUT));
        assert!(block.contains("item number 0399"));
        assert!(!block.contains("item number 0000"));
        assert!(block.starts_with("You are in a side chat beside the main session."));
        assert!(block.ends_with("live transcript."));
        // The lines that stay are the newest ones, without a gap.
        let kept: Vec<usize> = block
            .lines()
            .filter_map(|l| l.strip_prefix("- User: item number "))
            .map(|n| n.parse().unwrap())
            .collect();
        assert!(kept.windows(2).all(|w| w[1] == w[0] + 1));
        assert_eq!(*kept.last().unwrap(), 399);
    }

    #[test]
    fn a_short_block_has_no_cut_line() {
        let lines = vec!["- User: hi".to_owned()];
        let block = build_block(&BlockInput {
            first: true,
            lines: &lines,
            no_transcript: false,
            cursor_lost: false,
        });
        assert!(!block.contains(EARLIER_CUT));
        assert!(block.contains("- User: hi"));
    }

    #[test]
    fn the_delta_block_has_a_smaller_cap() {
        let lines: Vec<String> = (0..300)
            .map(|i| format!("- User: item number {i:04}"))
            .collect();
        let block = build_block(&BlockInput {
            first: false,
            lines: &lines,
            no_transcript: false,
            cursor_lost: false,
        });
        assert!(block.chars().count() <= DELTA_MAX_CHARS);
        assert!(block.starts_with("Main session activity since your last turn:"));
        assert!(block.contains("item number 0299"));
    }

    #[test]
    fn the_cursor_is_in_the_newest_context_message() {
        let msg = |through: Value| {
            json!({"type": "custom_message", "customType": CONTEXT_TYPE, "id": "m",
                   "details": {"through_entry_id": through}})
        };
        assert_eq!(context_cursor(&[user("1", "a")]), None);
        assert_eq!(
            context_cursor(&[msg(json!("a")), user("1", "q"), msg(json!("b"))]),
            Some(Some("b".to_owned()))
        );
        assert_eq!(context_cursor(&[msg(Value::Null)]), Some(None));
    }

    #[test]
    fn entries_after_a_cursor() {
        let entries = vec![user("1", "a"), user("2", "b"), user("3", "c")];
        assert_eq!(entries_after(&entries, None).0.len(), 3);
        let (rest, lost) = entries_after(&entries, Some("2"));
        assert_eq!((rest.len(), lost), (1, false));
        let (rest, lost) = entries_after(&entries, Some("gone"));
        assert_eq!((rest.len(), lost), (3, true));
    }

    #[test]
    fn the_fork_point_is_the_last_copied_entry() {
        let header = json!({"type": "session", "timestamp": "2026-01-01T00:00:10.000Z"});
        let mut copied = user("a", "q");
        copied["timestamp"] = json!("2026-01-01T00:00:01.000Z");
        let mut own = user("zz", "side");
        own["timestamp"] = json!("2026-01-01T00:00:20.000Z");
        let entries = vec![copied, user("b", "q2"), own];
        let ids: HashSet<String> = ["a", "b", "c"].iter().map(|s| (*s).to_owned()).collect();
        assert_eq!(
            fork_point(Some(&header), &entries, Some(&ids)),
            Some("b".to_owned())
        );
        // Without the parent file the timestamps decide. Only `a` has a time.
        assert_eq!(
            fork_point(Some(&header), &entries, None),
            Some("a".to_owned())
        );
        assert_eq!(fork_point(Some(&header), &[], Some(&ids)), None);
    }

    #[test]
    fn the_read_page_goes_from_the_newest_item_back() {
        let entries: Vec<Value> = (0..5)
            .map(|i| user(&format!("e{i}"), &format!("text {i}")))
            .collect();
        let first = read_page(
            &entries,
            &ReadQuery {
                limit: Some(2),
                ..Default::default()
            },
            "idle",
            false,
        );
        assert_eq!(first["items"][0]["position"], 4);
        assert_eq!(first["items"][1]["position"], 3);
        assert_eq!(first["next_before"], 3);
        let second = read_page(
            &entries,
            &ReadQuery {
                before: Some(3),
                limit: Some(10),
                ..Default::default()
            },
            "running",
            true,
        );
        assert_eq!(second["items"].as_array().unwrap().len(), 3);
        assert_eq!(second["items"][2]["position"], 0);
        assert!(second["next_before"].is_null());
        assert_eq!(second["status"], "running");
    }

    #[test]
    fn the_read_page_cuts_long_items_and_limits() {
        let long = "x".repeat(50);
        let entries = vec![user("1", &long)];
        let page = read_page(
            &entries,
            &ReadQuery {
                max_chars_per_item: Some(10),
                limit: Some(100_000),
                ..Default::default()
            },
            "idle",
            false,
        );
        let text = page["items"][0]["text"].as_str().unwrap();
        assert!(text.starts_with("xxxxxxxxxx..."));
        assert!(text.contains("40 more characters cut"));
    }

    #[test]
    fn the_query_parser_reads_numbers() {
        let q = ReadQuery::parse(Some("before=7&limit=3&max_chars_per_item=9&x=1")).unwrap();
        assert_eq!(
            q,
            ReadQuery {
                before: Some(7),
                limit: Some(3),
                max_chars_per_item: Some(9)
            }
        );
        assert!(ReadQuery::parse(Some("limit=abc")).is_err());
        assert_eq!(ReadQuery::parse(None).unwrap(), ReadQuery::default());
    }

    #[test]
    fn a_partial_last_line_is_skipped() {
        let text = "{\"type\":\"session\",\"id\":\"s\"}\n{\"type\":\"message\",\"id\":\"1\"}\n{\"type\":\"mess";
        let (header, entries) = parse_session(text);
        assert!(header.is_some());
        assert_eq!(entries.len(), 1);
    }
}
