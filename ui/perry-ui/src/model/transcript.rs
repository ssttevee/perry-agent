//! The rows of the message list, built from a [`SessionView`] of the client core.
//!
//! The rows follow the work log of design v2 section 6.1. A turn runs from a user message to
//! the next one. In a finished turn, all tool calls and thinking fold into one `Fold` row, and
//! the assistant texts stay visible. In a running turn, the tool calls between two texts form
//! one `Group` row. Each text block has a number, so a selection can span rows (see
//! `selection`). The code has no GPUI types.

use super::markdown;
use perry_client_core::SessionView;
use perry_client_core::session::{Block, Message, ToolStatus, UserImage};
use serde_json::Value;
use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

/// Tool output longer than this (in bytes) is cut for display.
const OUTPUT_LIMIT: usize = 20_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolState {
    /// No result yet and no live execution.
    Pending,
    Running,
    Done,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffKind {
    Added,
    Removed,
    Context,
    /// The marker of skipped lines.
    Skip,
}

/// One line of the diff of an `edit` tool result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffLine {
    pub kind: DiffKind,
    pub text: String,
}

/// A tool call with its result.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolRow {
    pub id: String,
    pub name: String,
    pub summary: String,
    pub args: String,
    pub state: ToolState,
    pub output: String,
    /// The diff of an `edit` result (from `details.diff`).
    pub diff: Option<Vec<DiffLine>>,
    /// The link to the delegate session of a `delegate` call.
    pub delegate: Option<DelegateLink>,
    /// What a `run_on` call shows (WI-091). `None` for other tools, and for a `run_on` call
    /// whose arguments the parser does not know: the normal tool row shows it then.
    pub run_on: Option<Box<super::runners::RunOn>>,
}

/// The state of a delegate, from the `details.status` of its tool events.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DelegateState {
    Running,
    Done,
    Failed,
    Aborted,
}

impl DelegateState {
    /// The words of the runner: `starting`, `running`, `done`, `failed` and `aborted`. Other
    /// words give `None`.
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "starting" | "running" => Some(Self::Running),
            "done" => Some(Self::Done),
            "failed" => Some(Self::Failed),
            "aborted" => Some(Self::Aborted),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Done => "done",
            Self::Failed => "failed",
            Self::Aborted => "aborted",
        }
    }
}

/// What a `delegate` tool row knows about its delegate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DelegateLink {
    /// The title from the arguments (`title`, else the first line of `task`).
    pub title: String,
    /// The delegate session ID from `details.session_id`. `None` until the first update.
    pub session_id: Option<String>,
    pub state: DelegateState,
}

/// Read the link of a `delegate` call. `details` is the `details` of the latest update or of
/// the result. A missing or unknown status follows the state of the tool call.
pub fn delegate_link(args: &Value, details: Option<&Value>, tool: ToolState) -> DelegateLink {
    let text = |v: Option<&Value>| {
        v.and_then(Value::as_str)
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(str::to_owned)
    };
    let title = text(args.get("title"))
        .or_else(|| {
            text(args.get("task")).map(|t| {
                let line = t.lines().next().unwrap_or("");
                let mut out: String = line.chars().take(60).collect();
                if line.chars().count() > 60 {
                    out.push('…');
                }
                out
            })
        })
        .unwrap_or_else(|| "Delegate".to_owned());
    let state = text(details.and_then(|d| d.get("status")))
        .and_then(|s| DelegateState::parse(&s))
        .unwrap_or(match tool {
            ToolState::Pending | ToolState::Running => DelegateState::Running,
            ToolState::Done => DelegateState::Done,
            ToolState::Failed => DelegateState::Failed,
        });
    DelegateLink {
        title,
        session_id: text(details.and_then(|d| d.get("session_id"))),
        state,
    }
}

/// One entry of a work log.
#[derive(Debug, Clone, PartialEq)]
pub enum WorkItem {
    Tool(ToolRow),
    Thinking { id: String, text: String },
}

impl WorkItem {
    pub fn id(&self) -> &str {
        match self {
            WorkItem::Tool(t) => &t.id,
            WorkItem::Thinking { id, .. } => id,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkKind {
    /// The tool calls between two texts in a running turn.
    Group,
    /// All work of a finished turn.
    Fold,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Row {
    User {
        text: String,
        /// The images of the prompt (WI-062).
        images: Vec<UserImage>,
        /// Milliseconds since the epoch.
        time: Option<f64>,
        /// The pi entry id of a message on the active branch. A fork starts from it. `None` for
        /// a message that came from a live event.
        entry_id: Option<String>,
    },
    Assistant {
        blocks: Vec<markdown::Block>,
        /// The agent still writes this text.
        live: bool,
        time: Option<f64>,
    },
    Work {
        /// The key of the open state: `turn:N` for a fold, `group:<first item>` for a group.
        id: String,
        kind: WorkKind,
        /// "Worked for 2m 10s", "Read 3 files, changed 2 files" or the latest tool.
        label: String,
        /// The latest tool of a running turn is still active.
        running: bool,
        items: Vec<WorkItem>,
    },
    Bash {
        command: String,
        output: String,
        exit_code: Option<i64>,
    },
    Note {
        text: String,
    },
    /// A message of an extension (`pi.sendMessage`), with `display` set. `custom_type` names the
    /// kind. The view draws it by `custom_type` (`render_custom_message`), so another item can
    /// add its own look for its own type. `details` is the raw `details` of the message.
    Custom {
        id: String,
        custom_type: String,
        blocks: Vec<markdown::Block>,
        details: Option<Value>,
    },
    /// The summary that pi made when it compacted the context. The row is collapsed at first.
    Compaction {
        id: String,
        summary: String,
        tokens_before: u64,
    },
    /// The summary of a branch that the user left.
    BranchSummary {
        id: String,
        summary: String,
    },
    /// A compaction runs now (`reason`: `manual`, `threshold` or `overflow`).
    Compacting {
        reason: String,
    },
    /// An automatic retry waits or runs now.
    Retry {
        attempt: u32,
        max_attempts: u32,
        error: String,
    },
    /// A shell command of the user (`!cmd`) runs now. `output` is the output so far.
    LiveBash {
        output: String,
    },
    /// An extension failed. The event has no place in the transcript, so the row is at the end.
    ExtensionError {
        seq: u64,
        extension: String,
        text: String,
    },
    /// A reply of the agent that failed, with the error text.
    Error {
        text: String,
        /// How many times the same error came in this turn. The provider retries, so one
        /// failure can repeat. The rows fold into one.
        count: usize,
    },
}

impl Row {
    /// The selectable text blocks of this row, in order.
    pub fn text_blocks(&self) -> Vec<&str> {
        match self {
            Row::User { text, .. } => vec![text.as_str()],
            Row::Assistant { blocks, .. } | Row::Custom { blocks, .. } => {
                blocks.iter().map(|b| b.plain()).collect()
            }
            _ => vec![],
        }
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Transcript {
    pub rows: Vec<Row>,
    /// The number of the first text block of each row.
    pub block_start: Vec<usize>,
    /// All text blocks, in order.
    pub blocks: Vec<String>,
    /// The agent runs a turn now.
    pub running: bool,
    /// The time (ms since the epoch) of the user message that started the running turn.
    pub working_since: Option<f64>,
}

impl Transcript {
    pub fn from_rows(rows: Vec<Row>) -> Self {
        let mut block_start = Vec::with_capacity(rows.len());
        let mut blocks = Vec::new();
        for row in &rows {
            block_start.push(blocks.len());
            blocks.extend(row.text_blocks().into_iter().map(str::to_owned));
        }
        Self {
            rows,
            block_start,
            blocks,
            running: false,
            working_since: None,
        }
    }

    pub fn build(view: &SessionView) -> Self {
        Self::build_with(view, &mut MarkdownCache::default())
    }

    /// Build with a cache, so text that did not change is not parsed again.
    pub fn build_with(view: &SessionView, cache: &mut MarkdownCache) -> Self {
        let (rows, working_since) = build_rows(view, cache);
        let mut t = Self::from_rows(rows);
        t.running = view.running;
        t.working_since = working_since;
        t
    }

    /// All tool rows, also the ones inside a work log.
    pub fn tool_rows(&self) -> impl Iterator<Item = &ToolRow> {
        self.rows
            .iter()
            .filter_map(|r| match r {
                Row::Work { items, .. } => Some(items),
                _ => None,
            })
            .flatten()
            .filter_map(|i| match i {
                WorkItem::Tool(t) => Some(t),
                _ => None,
            })
    }
}

/// Parsed markdown by text. A stream parses only the text that changed.
#[derive(Default)]
pub struct MarkdownCache {
    parsed: HashMap<u64, Vec<markdown::Block>>,
}

impl MarkdownCache {
    const LIMIT: usize = 4096;

    pub fn parse(&mut self, text: &str) -> Vec<markdown::Block> {
        let mut h = DefaultHasher::new();
        text.hash(&mut h);
        let key = h.finish();
        if let Some(blocks) = self.parsed.get(&key) {
            return blocks.clone();
        }
        if self.parsed.len() >= Self::LIMIT {
            self.parsed.clear();
        }
        let blocks = markdown::parse(text);
        self.parsed.insert(key, blocks.clone());
        blocks
    }
}

/// Text of a tool output value.
pub fn output_text(value: &Value) -> String {
    let text = match value {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Object(o) => match o.get("content").and_then(Value::as_array) {
            Some(parts) => parts
                .iter()
                .filter_map(|p| p.get("text").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join("\n"),
            None => serde_json::to_string_pretty(value).unwrap_or_default(),
        },
        other => serde_json::to_string_pretty(other).unwrap_or_default(),
    };
    truncate(text, OUTPUT_LIMIT)
}

fn truncate(mut s: String, limit: usize) -> String {
    if s.len() > limit {
        let mut cut = limit;
        while !s.is_char_boundary(cut) {
            cut -= 1;
        }
        s.truncate(cut);
        s.push_str("\n… (output cut)");
    }
    s
}

/// A one line summary of the arguments of a tool call.
pub fn args_summary(name: &str, args: &Value) -> String {
    let pick = |keys: &[&str]| {
        keys.iter()
            .find_map(|k| args.get(*k).and_then(Value::as_str))
            .map(str::to_owned)
    };
    let text = pick(&["command", "path", "file_path", "pattern", "query", "url"])
        .or_else(|| {
            args.as_object()
                .and_then(|o| o.values().find_map(|v| v.as_str().map(str::to_owned)))
        })
        .unwrap_or_else(|| name.to_owned());
    let line = text.lines().next().unwrap_or("");
    let mut out: String = line.chars().take(100).collect();
    if line.chars().count() > 100 {
        out.push('…');
    }
    out
}

/// The pieces of a turn before the fold.
enum Piece {
    User {
        text: String,
        images: Vec<UserImage>,
        time: Option<f64>,
        entry_id: Option<String>,
    },
    Text {
        blocks: Vec<markdown::Block>,
        live: bool,
        time: Option<f64>,
    },
    Work(WorkItem),
    Row(Row),
}

fn timestamp(t: f64) -> Option<f64> {
    (t > 0.0).then_some(t)
}

fn build_rows(view: &SessionView, md: &mut MarkdownCache) -> (Vec<Row>, Option<f64>) {
    // Results that arrived as messages, by tool call ID.
    let mut results: HashMap<&str, (&str, bool, Option<&Value>)> = HashMap::new();
    for m in &view.messages {
        if let Message::ToolResult {
            tool_call_id,
            text,
            is_error,
            details,
            ..
        } = m
        {
            results.insert(
                tool_call_id.as_str(),
                (text.as_str(), *is_error, details.as_ref()),
            );
        }
    }
    let mut seen_calls: Vec<&str> = Vec::new();
    let tool_row = |id: &str, name: &str, args: &Value| {
        let live = view.tools.get(id);
        let result = results.get(id);
        let (state, output) = match live {
            Some(t) => (
                match t.status {
                    ToolStatus::Running => ToolState::Running,
                    ToolStatus::Done => ToolState::Done,
                    ToolStatus::Failed => ToolState::Failed,
                },
                output_text(&t.output),
            ),
            None => match result {
                Some((text, err, _)) => (
                    if *err {
                        ToolState::Failed
                    } else {
                        ToolState::Done
                    },
                    truncate((*text).to_owned(), OUTPUT_LIMIT),
                ),
                None => (ToolState::Pending, String::new()),
            },
        };
        // The live tool state can lag behind a result message that holds the full text.
        let output = match (output.is_empty(), result) {
            (true, Some((text, _, _))) => truncate((*text).to_owned(), OUTPUT_LIMIT),
            _ => output,
        };
        // The live output is the partial result or the final result. A result message is the
        // fallback. The live details win only when they have a session ID, so a start event
        // does not hide the details of the message.
        let live_details = live
            .and_then(|t| t.output.get("details"))
            .filter(|d| !d.is_null());
        let result_details = result.and_then(|(_, _, d)| *d);
        let details = live_details.or(result_details);
        let run_on = if name == "run_on" {
            super::runners::run_on_info(
                args,
                details,
                &output,
                matches!(state, ToolState::Done | ToolState::Failed),
            )
            .map(Box::new)
        } else {
            None
        };
        WorkItem::Tool(ToolRow {
            id: id.to_owned(),
            name: name.to_owned(),
            summary: args_summary(name, args),
            args: serde_json::to_string_pretty(args).unwrap_or_default(),
            state,
            output,
            diff: if name == "edit" {
                details.and_then(edit_diff)
            } else {
                None
            },
            delegate: (name == "delegate").then(|| {
                let mut link = delegate_link(args, details, state);
                // A later update can lack the session ID. Keep the ID of the result.
                if link.session_id.is_none() {
                    link.session_id = result_details
                        .and_then(|d| d.get("session_id"))
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned);
                }
                link
            }),
            run_on,
        })
    };
    let mut pieces: Vec<Piece> = Vec::new();
    // The end of each turn: the latest message time.
    let mut ends: Vec<Option<f64>> = Vec::new();
    let note_time = |ends: &mut Vec<Option<f64>>, t: f64| {
        if let (Some(last), Some(t)) = (ends.last_mut(), timestamp(t)) {
            *last = Some(last.map_or(t, |l| l.max(t)));
        }
    };
    for (mi, m) in view.messages.iter().enumerate() {
        match m {
            Message::User {
                text,
                images,
                timestamp: ts,
                entry_id,
            } => {
                pieces.push(Piece::User {
                    text: text.clone(),
                    images: images.clone(),
                    time: timestamp(*ts),
                    entry_id: entry_id.clone(),
                });
                ends.push(timestamp(*ts));
            }
            Message::Assistant {
                blocks,
                error_message,
                timestamp: ts,
                ..
            } => {
                note_time(&mut ends, *ts);
                if let Some(error) = error_message {
                    pieces.push(Piece::Row(Row::Error {
                        text: error.clone(),
                        count: 1,
                    }));
                }
                for (bi, b) in blocks.iter().enumerate() {
                    match b {
                        Block::Text { text } if !text.trim().is_empty() => {
                            pieces.push(Piece::Text {
                                blocks: md.parse(text),
                                live: false,
                                time: timestamp(*ts),
                            })
                        }
                        Block::Text { .. } => {}
                        Block::Thinking { text } if !text.trim().is_empty() => {
                            pieces.push(Piece::Work(WorkItem::Thinking {
                                id: format!("think:{mi}:{bi}"),
                                text: text.clone(),
                            }))
                        }
                        Block::Thinking { .. } => {}
                        Block::ToolCall {
                            id,
                            name,
                            arguments,
                        } => {
                            seen_calls.push(id);
                            pieces.push(Piece::Work(tool_row(id, name, arguments)));
                        }
                        Block::Image { mime_type } => pieces.push(Piece::Row(Row::Note {
                            text: format!("[image: {mime_type}]"),
                        })),
                    }
                }
            }
            Message::ToolResult {
                tool_call_id,
                tool_name,
                is_error,
                text,
                details,
                timestamp: ts,
            } => {
                note_time(&mut ends, *ts);
                // A result with no call in the transcript gets its own item.
                if !seen_calls.contains(&tool_call_id.as_str()) {
                    pieces.push(Piece::Work(WorkItem::Tool(ToolRow {
                        id: tool_call_id.clone(),
                        name: tool_name.clone(),
                        summary: tool_name.clone(),
                        args: String::new(),
                        state: if *is_error {
                            ToolState::Failed
                        } else {
                            ToolState::Done
                        },
                        output: truncate(text.clone(), OUTPUT_LIMIT),
                        diff: if tool_name == "edit" {
                            details.as_ref().and_then(edit_diff)
                        } else {
                            None
                        },
                        delegate: (tool_name == "delegate").then(|| {
                            delegate_link(
                                &Value::Null,
                                details.as_ref(),
                                if *is_error {
                                    ToolState::Failed
                                } else {
                                    ToolState::Done
                                },
                            )
                        }),
                        run_on: None,
                    })));
                }
            }
            Message::Bash {
                command,
                output,
                exit_code,
                ..
            } => pieces.push(Piece::Row(Row::Bash {
                command: command.clone(),
                output: truncate(output.clone(), OUTPUT_LIMIT),
                exit_code: *exit_code,
            })),
            Message::Custom {
                custom_type,
                text,
                display,
                details,
                ..
            } => {
                // A message with `display` false is for the model only.
                if *display {
                    pieces.push(Piece::Row(Row::Custom {
                        id: format!("custom:{mi}"),
                        custom_type: custom_type.clone(),
                        blocks: md.parse(text),
                        details: details.clone(),
                    }));
                }
            }
            Message::CompactionSummary {
                summary,
                tokens_before,
                ..
            } => pieces.push(Piece::Row(Row::Compaction {
                id: format!("compaction:{mi}"),
                summary: summary.clone(),
                tokens_before: *tokens_before,
            })),
            Message::BranchSummary { summary, .. } => pieces.push(Piece::Row(Row::BranchSummary {
                id: format!("branch:{mi}"),
                summary: summary.clone(),
            })),
        }
    }
    if let Some(streaming) = &view.streaming {
        for (bi, b) in streaming.iter().enumerate() {
            match b {
                Block::Text { text } if !text.is_empty() => pieces.push(Piece::Text {
                    blocks: md.parse(text),
                    live: true,
                    time: None,
                }),
                Block::Thinking { text } if !text.is_empty() => {
                    pieces.push(Piece::Work(WorkItem::Thinking {
                        id: format!("think:s:{bi}"),
                        text: text.clone(),
                    }))
                }
                Block::ToolCall {
                    id,
                    name,
                    arguments,
                } => pieces.push(Piece::Work(tool_row(id, name, arguments))),
                _ => {}
            }
        }
    }

    // Split into turns. Pieces before the first user message form a turn without a user.
    let mut turns: Vec<Vec<Piece>> = Vec::new();
    for p in pieces {
        if matches!(p, Piece::User { .. }) || turns.is_empty() {
            turns.push(Vec::new());
        }
        turns.last_mut().unwrap().push(p);
    }
    let has_leading_turn = turns
        .first()
        .is_some_and(|t| !matches!(t.first(), Some(Piece::User { .. })));
    let last = turns.len().saturating_sub(1);
    let mut rows = Vec::new();
    let mut working_since = None;
    for (n, turn) in turns.into_iter().enumerate() {
        let running = view.running && n == last;
        let ends_ix = if has_leading_turn {
            n.checked_sub(1)
        } else {
            Some(n)
        };
        let start = match turn.first() {
            Some(Piece::User { time, .. }) => *time,
            _ => None,
        };
        let end = ends_ix.and_then(|i| ends.get(i).copied().flatten());
        if running {
            working_since = start;
        }
        fold_turn(&mut rows, n, turn, running, start, end);
    }
    push_live_rows(&mut rows, view);
    (rows, working_since)
}

/// The rows for the live state of the session (see `ParityView`). They come last in the list.
fn push_live_rows(rows: &mut Vec<Row>, view: &SessionView) {
    let p = &view.parity;
    for e in &p.errors {
        rows.push(Row::ExtensionError {
            seq: e.seq,
            extension: e.extension_path.clone(),
            text: if e.event.is_empty() {
                e.error.clone()
            } else {
                format!("{} (event {})", e.error, e.event)
            },
        });
    }
    if let Some(reason) = &p.compacting {
        rows.push(Row::Compacting {
            reason: reason.clone(),
        });
    }
    if let Some(retry) = &p.retry {
        rows.push(Row::Retry {
            attempt: retry.attempt,
            max_attempts: retry.max_attempts,
            error: retry.error_message.clone(),
        });
    }
    if let Some(bash) = &p.bash {
        rows.push(Row::LiveBash {
            output: truncate(bash.output.clone(), OUTPUT_LIMIT),
        });
    }
}

/// Fold the repeated errors of one turn: an error with the text of an earlier error of the turn
/// adds to its count and leaves no row of its own.
fn fold_errors(turn: Vec<Piece>) -> Vec<Piece> {
    let mut out: Vec<Piece> = Vec::with_capacity(turn.len());
    for piece in turn {
        if let Piece::Row(Row::Error { text, .. }) = &piece
            && let Some(Piece::Row(Row::Error { count, .. })) = out
                .iter_mut()
                .find(|p| matches!(p, Piece::Row(Row::Error { text: t, .. }) if t == text))
        {
            *count += 1;
            continue;
        }
        out.push(piece);
    }
    out
}

fn fold_turn(
    rows: &mut Vec<Row>,
    n: usize,
    turn: Vec<Piece>,
    running: bool,
    start: Option<f64>,
    end: Option<f64>,
) {
    let turn = fold_errors(turn);
    if running {
        // Tool calls between two texts form one group. The last group shows the latest tool.
        let mut group: Vec<WorkItem> = Vec::new();
        let flush = |rows: &mut Vec<Row>, group: &mut Vec<WorkItem>, last: bool| {
            if group.is_empty() {
                return;
            }
            let items = std::mem::take(group);
            rows.push(group_row(items, last));
        };
        for piece in turn {
            match piece {
                Piece::Work(item) => group.push(item),
                other => {
                    flush(rows, &mut group, false);
                    push_piece(rows, other);
                }
            }
        }
        flush(rows, &mut group, true);
        return;
    }
    let mut work: Vec<WorkItem> = Vec::new();
    let mut rest: Vec<Piece> = Vec::new();
    let mut user: Option<Piece> = None;
    for piece in turn {
        match piece {
            Piece::Work(item) => work.push(item),
            p @ Piece::User { .. } => user = Some(p),
            other => rest.push(other),
        }
    }
    if let Some(u) = user {
        push_piece(rows, u);
    }
    if !work.is_empty() {
        let label = match (start, end) {
            (Some(s), Some(e)) if e > s => format!("Worked for {}", format_duration(e - s)),
            _ => "Worked".to_owned(),
        };
        rows.push(Row::Work {
            id: format!("turn:{n}"),
            kind: WorkKind::Fold,
            label,
            running: false,
            items: work,
        });
    }
    for piece in rest {
        push_piece(rows, piece);
    }
}

fn group_row(items: Vec<WorkItem>, latest: bool) -> Row {
    // Only the last group of a running turn is active. The state of its last tool decides.
    let active = latest
        && items.last().is_some_and(|i| match i {
            WorkItem::Tool(t) => matches!(t.state, ToolState::Running | ToolState::Pending),
            WorkItem::Thinking { .. } => true,
        });
    let label = if active {
        items.last().map(latest_label).unwrap_or_default()
    } else {
        tool_summary(&items)
    };
    Row::Work {
        id: format!("group:{}", items[0].id()),
        kind: WorkKind::Group,
        label,
        running: active,
        items,
    }
}

fn push_piece(rows: &mut Vec<Row>, piece: Piece) {
    match piece {
        Piece::User {
            text,
            images,
            time,
            entry_id,
        } => rows.push(Row::User {
            text,
            images,
            time,
            entry_id,
        }),
        Piece::Text { blocks, live, time } => rows.push(Row::Assistant { blocks, live, time }),
        Piece::Row(r) => rows.push(r),
        Piece::Work(_) => {}
    }
}

/// The class of a pi tool, for the summary text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ToolClass {
    Read,
    Change,
    Run,
    Search,
    Delegate,
    Other,
}

fn class_of(name: &str) -> ToolClass {
    match name {
        "read" => ToolClass::Read,
        "edit" | "write" => ToolClass::Change,
        "bash" => ToolClass::Run,
        "grep" | "find" | "ls" => ToolClass::Search,
        "delegate" => ToolClass::Delegate,
        _ => ToolClass::Other,
    }
}

/// "Read 3 files, changed 2 files, ran 4 commands". Thinking does not count.
pub fn tool_summary(items: &[WorkItem]) -> String {
    const ORDER: [ToolClass; 6] = [
        ToolClass::Read,
        ToolClass::Change,
        ToolClass::Run,
        ToolClass::Search,
        ToolClass::Delegate,
        ToolClass::Other,
    ];
    let mut counts = [0usize; 6];
    for item in items {
        if let WorkItem::Tool(t) = item {
            let c = class_of(&t.name);
            counts[ORDER.iter().position(|o| *o == c).unwrap()] += 1;
        }
    }
    let parts: Vec<String> = ORDER
        .iter()
        .zip(counts)
        .filter(|(_, n)| *n > 0)
        .map(|(c, n)| {
            let s = if n == 1 { "" } else { "s" };
            match c {
                ToolClass::Read => format!("read {n} file{s}"),
                ToolClass::Change => format!("changed {n} file{s}"),
                ToolClass::Run => format!("ran {n} command{s}"),
                ToolClass::Search => format!("searched {n} time{s}"),
                ToolClass::Delegate => format!("delegated {n} task{s}"),
                ToolClass::Other => format!("used {n} tool{s}"),
            }
        })
        .collect();
    if parts.is_empty() {
        return "Thinking".to_owned();
    }
    let mut text = parts.join(", ");
    // Capitalize the first letter.
    let first = text.remove(0).to_ascii_uppercase();
    text.insert(0, first);
    text
}

/// The label of the latest item of a running group, for example "Reading src/main.rs".
pub fn latest_label(item: &WorkItem) -> String {
    match item {
        WorkItem::Thinking { .. } => "Thinking".to_owned(),
        WorkItem::Tool(t) => {
            let verb = match class_of(&t.name) {
                ToolClass::Read => "Reading",
                ToolClass::Change => "Editing",
                ToolClass::Run => "Running",
                ToolClass::Search => "Searching",
                ToolClass::Delegate => "Delegating",
                ToolClass::Other => return format!("Using {}: {}", t.name, t.summary),
            };
            format!("{verb} {}", t.summary)
        }
    }
}

/// "12s", "2m 10s" or "1h 5m" from milliseconds.
pub fn format_duration(ms: f64) -> String {
    let secs = (ms.max(0.0) / 1000.0).round() as u64;
    match secs {
        0..=59 => format!("{secs}s"),
        60..=3599 => format!("{}m {}s", secs / 60, secs % 60),
        _ => format!("{}h {}m", secs / 3600, secs % 3600 / 60),
    }
}

/// The time of day of a message time in the zone of `utc_offset_minutes` (east is positive), for
/// example "14:05".
pub fn clock_label(ms: f64, utc_offset_minutes: i32) -> String {
    let minutes = (ms / 60_000.0).floor() as i64 + i64::from(utc_offset_minutes);
    let of_day = minutes.rem_euclid(24 * 60);
    format!("{:02}:{:02}", of_day / 60, of_day % 60)
}

/// Read the lines of the `details.diff` text of an `edit` result. Pi writes a leading `+`, `-`
/// or space, then the line number and the text. A line that has no such prefix is a skip marker.
pub fn edit_diff(details: &Value) -> Option<Vec<DiffLine>> {
    let text = details.get("diff")?.as_str()?;
    if text.trim().is_empty() {
        return None;
    }
    Some(
        text.lines()
            .map(|line| {
                let kind = match line.chars().next() {
                    Some('+') => DiffKind::Added,
                    Some('-') => DiffKind::Removed,
                    Some(' ') if line.trim() != "..." => DiffKind::Context,
                    _ => DiffKind::Skip,
                };
                DiffLine {
                    kind,
                    text: line.to_owned(),
                }
            })
            .collect(),
    )
}

/// What changed between two row lists: replace `removed` old rows at `start` by `inserted`
/// new rows. The common first and last rows stay.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RowDiff {
    pub start: usize,
    pub removed: usize,
    pub inserted: usize,
}

impl RowDiff {
    pub fn is_empty(&self) -> bool {
        self.removed == 0 && self.inserted == 0
    }
}

pub fn diff(old: &[Row], new: &[Row]) -> RowDiff {
    let prefix = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    let max_suffix = old.len().min(new.len()) - prefix;
    let suffix = old
        .iter()
        .rev()
        .zip(new.iter().rev())
        .take(max_suffix)
        .take_while(|(a, b)| a == b)
        .count();
    RowDiff {
        start: prefix,
        removed: old.len() - prefix - suffix,
        inserted: new.len() - prefix - suffix,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use perry_client_core::session::ToolExecution;
    use serde_json::json;

    fn user_at(t: &str, ts: f64) -> Message {
        Message::User {
            text: t.into(),
            images: vec![],
            timestamp: ts,
            entry_id: None,
        }
    }

    fn user(t: &str) -> Message {
        user_at(t, 1.0)
    }

    fn assistant_at(blocks: Vec<Block>, ts: f64) -> Message {
        Message::Assistant {
            blocks,
            model: "m".into(),
            stop_reason: "stop".into(),
            error_message: None,
            timestamp: ts,
        }
    }

    fn assistant(blocks: Vec<Block>) -> Message {
        assistant_at(blocks, 2.0)
    }

    #[test]
    fn a_failed_reply_shows_its_error() {
        let failed = Message::Assistant {
            blocks: vec![],
            model: "m".into(),
            stop_reason: "error".into(),
            error_message: Some("Connect Timeout Error".into()),
            timestamp: 2.0,
        };
        let t = Transcript::build(&SessionView {
            messages: vec![user("hi"), failed],
            ..Default::default()
        });
        assert!(
            t.rows.iter().any(
                |r| matches!(r, Row::Error { text, count: 1 } if text == "Connect Timeout Error")
            ),
            "{:?}",
            t.rows
        );
    }

    fn failed(error: &str, ts: f64) -> Message {
        Message::Assistant {
            blocks: vec![],
            model: "m".into(),
            stop_reason: "error".into(),
            error_message: Some(error.into()),
            timestamp: ts,
        }
    }

    fn errors(t: &Transcript) -> Vec<(String, usize)> {
        t.rows
            .iter()
            .filter_map(|r| match r {
                Row::Error { text, count } => Some((text.clone(), *count)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn repeated_errors_of_one_turn_fold_into_one_row_with_a_count() {
        let t = Transcript::build(&SessionView {
            messages: vec![
                user("hi"),
                failed("overloaded", 2.0),
                failed("overloaded", 3.0),
                failed("rate limit", 4.0),
                failed("overloaded", 5.0),
            ],
            ..Default::default()
        });
        assert_eq!(
            errors(&t),
            [("overloaded".to_owned(), 3), ("rate limit".to_owned(), 1)]
        );
    }

    #[test]
    fn the_same_error_in_two_turns_stays_in_two_rows() {
        let t = Transcript::build(&SessionView {
            messages: vec![
                user("a"),
                failed("overloaded", 2.0),
                failed("overloaded", 3.0),
                user("b"),
                failed("overloaded", 5.0),
            ],
            ..Default::default()
        });
        assert_eq!(
            errors(&t),
            [("overloaded".to_owned(), 2), ("overloaded".to_owned(), 1)]
        );
    }

    fn text(t: &str) -> Block {
        Block::Text { text: t.into() }
    }

    fn call_named(id: &str, name: &str, args: Value) -> Block {
        Block::ToolCall {
            id: id.into(),
            name: name.into(),
            arguments: args,
        }
    }

    fn call(id: &str) -> Block {
        call_named(id, "bash", json!({"command": "ls -la\nmore"}))
    }

    fn result(id: &str, name: &str, out: &str) -> Message {
        Message::ToolResult {
            tool_call_id: id.into(),
            tool_name: name.into(),
            text: out.into(),
            is_error: false,
            details: None,
            timestamp: 3.0,
        }
    }

    fn running_view(messages: Vec<Message>) -> SessionView {
        SessionView {
            messages,
            running: true,
            ..Default::default()
        }
    }

    #[test]
    fn a_finished_turn_folds_the_work_and_keeps_the_texts() {
        let view = SessionView {
            messages: vec![
                user_at("hi", 1_000.0),
                assistant_at(vec![text("Let me look."), call("c1")], 2_000.0),
                result("c1", "bash", "file.txt"),
                assistant_at(vec![text("Done.")], 131_000.0),
            ],
            ..Default::default()
        };
        let t = Transcript::build(&view);
        assert_eq!(t.rows.len(), 4, "{:?}", t.rows);
        assert!(matches!(&t.rows[0], Row::User { text, .. } if text == "hi"));
        let Row::Work {
            kind,
            label,
            items,
            running,
            id,
        } = &t.rows[1]
        else {
            panic!("{:?}", t.rows[1])
        };
        assert_eq!(*kind, WorkKind::Fold);
        assert_eq!(label, "Worked for 2m 10s");
        assert!(!running);
        assert_eq!(id, "turn:0");
        let WorkItem::Tool(tool) = &items[0] else {
            panic!()
        };
        assert_eq!(tool.summary, "ls -la");
        assert_eq!(tool.state, ToolState::Done);
        assert_eq!(tool.output, "file.txt");
        assert!(matches!(&t.rows[2], Row::Assistant { .. }));
        assert!(matches!(&t.rows[3], Row::Assistant { .. }));
        assert_eq!(t.tool_rows().count(), 1);
    }

    #[test]
    fn a_running_turn_groups_tools_between_texts() {
        let view = running_view(vec![
            user("go"),
            assistant(vec![
                call_named("a", "read", json!({"path": "a.rs"})),
                call_named("b", "read", json!({"path": "b.rs"})),
                call_named("c", "edit", json!({"path": "a.rs"})),
            ]),
            result("a", "read", "x"),
            result("b", "read", "y"),
            result("c", "edit", "z"),
            assistant(vec![
                text("Now the tests."),
                call_named("d", "bash", json!({"command": "cargo test"})),
            ]),
        ]);
        let t = Transcript::build(&view);
        // user, group(a,b,c), text, group(d)
        assert_eq!(t.rows.len(), 4, "{:?}", t.rows);
        let Row::Work {
            kind,
            label,
            running,
            ..
        } = &t.rows[1]
        else {
            panic!()
        };
        assert_eq!(*kind, WorkKind::Group);
        assert_eq!(label, "Read 2 files, changed 1 file");
        assert!(!running);
        // The last group has no result yet: it shows the latest tool.
        let Row::Work { label, running, .. } = &t.rows[3] else {
            panic!()
        };
        assert_eq!(label, "Running cargo test");
        assert!(*running);
        assert!(t.running);
    }

    #[test]
    fn an_earlier_turn_folds_while_the_last_turn_runs() {
        let view = running_view(vec![
            user("one"),
            assistant(vec![call("c1"), text("ok")]),
            user("two"),
            assistant(vec![call("c2")]),
        ]);
        let t = Transcript::build(&view);
        let kinds: Vec<_> = t
            .rows
            .iter()
            .map(|r| match r {
                Row::Work { kind, .. } => format!("{kind:?}"),
                Row::User { .. } => "user".into(),
                Row::Assistant { .. } => "text".into(),
                _ => "other".into(),
            })
            .collect();
        assert_eq!(kinds, vec!["user", "Fold", "text", "user", "Group"]);
        assert_eq!(t.working_since, Some(1.0));
    }

    #[test]
    fn tool_summary_uses_the_pi_tool_names() {
        let tool = |name: &str| {
            WorkItem::Tool(ToolRow {
                id: name.into(),
                name: name.into(),
                summary: String::new(),
                args: String::new(),
                state: ToolState::Done,
                output: String::new(),
                diff: None,
                delegate: None,
                run_on: None,
            })
        };
        let items = vec![
            tool("read"),
            tool("read"),
            tool("read"),
            tool("edit"),
            tool("write"),
            tool("bash"),
            tool("grep"),
            tool("ls"),
            tool("delegate"),
            tool("web_fetch"),
            WorkItem::Thinking {
                id: "t".into(),
                text: "x".into(),
            },
        ];
        assert_eq!(
            tool_summary(&items),
            "Read 3 files, changed 2 files, ran 1 command, searched 2 times, delegated 1 task, used 1 tool"
        );
        assert_eq!(tool_summary(&items[10..]), "Thinking");
    }

    #[test]
    fn durations_and_clock() {
        assert_eq!(format_duration(12_000.0), "12s");
        assert_eq!(format_duration(130_000.0), "2m 10s");
        assert_eq!(format_duration(3_900_000.0), "1h 5m");
        assert_eq!(format_duration(-5.0), "0s");
        let t = 14.0 * 3_600_000.0 + 5.0 * 60_000.0;
        assert_eq!(clock_label(t, 0), "14:05");
        // Local time: UTC+2 and UTC-5, with a day change on both sides.
        assert_eq!(clock_label(t, 120), "16:05");
        assert_eq!(clock_label(t, -300), "09:05");
        assert_eq!(clock_label(23.0 * 3_600_000.0, 120), "01:00");
        assert_eq!(clock_label(60_000.0, -120), "22:01");
    }

    #[test]
    fn edit_details_give_a_diff() {
        let details = json!({"diff": "  1 keep\n-2 old\n+2 new\n   ...", "firstChangedLine": 2});
        let diff = edit_diff(&details).unwrap();
        let kinds: Vec<_> = diff.iter().map(|l| l.kind).collect();
        assert_eq!(
            kinds,
            vec![
                DiffKind::Context,
                DiffKind::Removed,
                DiffKind::Added,
                DiffKind::Skip
            ]
        );
        assert!(edit_diff(&json!({"diff": ""})).is_none());
        assert!(edit_diff(&json!({"other": 1})).is_none());
        // The row gets the diff from the result message.
        let view = SessionView {
            messages: vec![
                user("x"),
                assistant(vec![call_named("e1", "edit", json!({"path": "a.rs"}))]),
                Message::ToolResult {
                    tool_call_id: "e1".into(),
                    tool_name: "edit".into(),
                    text: "ok".into(),
                    is_error: false,
                    details: Some(details),
                    timestamp: 3.0,
                },
            ],
            ..Default::default()
        };
        let t = Transcript::build(&view);
        assert!(t.tool_rows().next().unwrap().diff.is_some());
    }

    #[test]
    fn live_tool_state_wins_and_streaming_comes_last() {
        let mut view = running_view(vec![assistant(vec![call("c1")])]);
        view.streaming = Some(vec![Block::Text {
            text: "partial `co".into(),
        }]);
        view.tools.insert(
            "c1".into(),
            ToolExecution {
                name: "bash".into(),
                args: json!({}),
                status: ToolStatus::Running,
                output: json!("so far"),
                parent: None,
            },
        );
        let t = Transcript::build(&view);
        let tool = t.tool_rows().next().unwrap();
        assert_eq!(tool.state, ToolState::Running);
        assert_eq!(tool.output, "so far");
        assert!(matches!(&t.rows[1], Row::Assistant { live: true, .. }));
        // Text blocks are numbered in order.
        assert_eq!(t.blocks, vec!["partial `co".to_owned()]);
        assert_eq!(t.block_start, vec![0, 0]);
    }

    #[test]
    fn live_edit_details_give_a_diff() {
        let mut view = running_view(vec![assistant(vec![call_named(
            "e1",
            "edit",
            json!({"path": "a.rs"}),
        )])]);
        view.tools.insert(
            "e1".into(),
            ToolExecution {
                name: "edit".into(),
                args: json!({}),
                status: ToolStatus::Done,
                output: json!({"content": [{"type": "text", "text": "ok"}],
                               "details": {"diff": "-1 a\n+1 b"}}),
                parent: None,
            },
        );
        let t = Transcript::build(&view);
        assert_eq!(
            t.tool_rows().next().unwrap().diff.as_ref().unwrap().len(),
            2
        );
    }

    #[test]
    fn an_orphan_result_gets_an_item_and_a_call_without_result_is_pending() {
        let view = SessionView {
            messages: vec![
                Message::ToolResult {
                    tool_call_id: "x".into(),
                    tool_name: "read".into(),
                    text: "t".into(),
                    is_error: true,
                    details: None,
                    timestamp: 0.0,
                },
                assistant(vec![call("c9")]),
            ],
            ..Default::default()
        };
        let t = Transcript::build(&view);
        let states: Vec<_> = t.tool_rows().map(|r| r.state).collect();
        assert_eq!(states, vec![ToolState::Failed, ToolState::Pending]);
    }

    #[test]
    fn long_output_is_cut_at_a_char_boundary() {
        let s = output_text(&json!("é".repeat(OUTPUT_LIMIT)));
        assert!(s.ends_with("(output cut)"));
        assert!(s.len() < OUTPUT_LIMIT + 40);
        assert_eq!(
            output_text(
                &json!({"content":[{"type":"text","text":"a"},{"type":"text","text":"b"}]})
            ),
            "a\nb"
        );
    }

    #[test]
    fn diff_finds_the_changed_middle() {
        let r = |t: &str| Row::Note { text: t.into() };
        let old = vec![r("a"), r("b"), r("c")];
        assert!(diff(&old, &old).is_empty());
        assert_eq!(
            diff(&old, &[r("a"), r("b"), r("c"), r("d")]),
            RowDiff {
                start: 3,
                removed: 0,
                inserted: 1
            }
        );
        assert_eq!(
            diff(&old, &[r("a"), r("B"), r("c")]),
            RowDiff {
                start: 1,
                removed: 1,
                inserted: 1
            }
        );
        assert_eq!(
            diff(&old, &[]),
            RowDiff {
                start: 0,
                removed: 3,
                inserted: 0
            }
        );
        assert_eq!(
            diff(&[], &old),
            RowDiff {
                start: 0,
                removed: 0,
                inserted: 3
            }
        );
        assert_eq!(
            diff(&[r("a"), r("a")], &[r("a")]),
            RowDiff {
                start: 1,
                removed: 1,
                inserted: 0
            }
        );
    }

    #[test]
    fn a_user_row_has_the_images_of_the_message() {
        let image = UserImage {
            mime_type: "image/png".into(),
            data: "AAAA".into(),
        };
        let view = SessionView {
            messages: vec![Message::User {
                text: String::new(),
                images: vec![image.clone()],
                entry_id: None,
                timestamp: 1.0,
            }],
            ..Default::default()
        };
        let t = Transcript::build(&view);
        assert!(matches!(&t.rows[0], Row::User { text, images, .. }
            if text.is_empty() && images == &vec![image]));
    }

    #[test]
    fn selection_blocks_follow_row_order() {
        let t = Transcript::from_rows(vec![
            Row::User {
                text: "q".into(),
                images: vec![],
                time: None,
                entry_id: None,
            },
            Row::Note { text: "n".into() },
            Row::Assistant {
                blocks: markdown::parse("p1\n\n```\ncode\n```"),
                live: false,
                time: None,
            },
        ]);
        assert_eq!(t.blocks, vec!["q", "p1", "code"]);
        assert_eq!(t.block_start, vec![0, 1, 1]);
    }

    fn delegate_items(t: &Transcript) -> Vec<ToolRow> {
        t.rows
            .iter()
            .filter_map(|r| match r {
                Row::Work { items, .. } => Some(items.clone()),
                _ => None,
            })
            .flatten()
            .filter_map(|i| match i {
                WorkItem::Tool(t) if t.name == "delegate" => Some(t),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_delegate_link_reads_the_title_the_session_and_the_status() {
        let args = json!({"task": "Check the logs\nand report", "title": "Logs"});
        let details = json!({"session_id": "s-1", "status": "running"});
        let link = delegate_link(&args, Some(&details), ToolState::Running);
        assert_eq!(link.title, "Logs");
        assert_eq!(link.session_id.as_deref(), Some("s-1"));
        assert_eq!(link.state, DelegateState::Running);
        // No title: the first line of the task. No details: the state of the tool call.
        let link = delegate_link(
            &json!({"task": "Check the logs\nmore"}),
            None,
            ToolState::Done,
        );
        assert_eq!(link.title, "Check the logs");
        assert_eq!(link.session_id, None);
        assert_eq!(link.state, DelegateState::Done);
        // A bad status and no arguments.
        let bad = json!({"status": "weird", "session_id": ""});
        let link = delegate_link(&Value::Null, Some(&bad), ToolState::Failed);
        assert_eq!(link.title, "Delegate");
        assert_eq!(link.session_id, None);
        assert_eq!(link.state, DelegateState::Failed);
        for (word, state) in [
            ("starting", DelegateState::Running),
            ("done", DelegateState::Done),
            ("failed", DelegateState::Failed),
            ("aborted", DelegateState::Aborted),
        ] {
            assert_eq!(DelegateState::parse(word), Some(state));
        }
    }

    #[test]
    fn a_running_delegate_call_takes_its_session_from_the_partial_result() {
        let mut view = running_view(vec![
            user("go"),
            assistant(vec![call_named(
                "d1",
                "delegate",
                json!({"task": "t", "title": "Build"}),
            )]),
        ]);
        view.tools.insert(
            "d1".into(),
            perry_client_core::session::ToolExecution {
                name: "delegate".into(),
                args: json!({}),
                status: ToolStatus::Running,
                output: json!({"content": [], "details": {"session_id": "c-9", "status": "running"}}),
                parent: None,
            },
        );
        let items = delegate_items(&Transcript::build(&view));
        assert_eq!(items.len(), 1);
        let link = items[0].delegate.as_ref().unwrap();
        assert_eq!(link.title, "Build");
        assert_eq!(link.session_id.as_deref(), Some("c-9"));
        assert_eq!(link.state, DelegateState::Running);
    }

    #[test]
    fn a_result_message_gives_the_final_status_and_a_lone_result_still_links() {
        let details = json!({"session_id": "c-9", "status": "failed"});
        let msg = Message::ToolResult {
            tool_call_id: "d1".into(),
            tool_name: "delegate".into(),
            text: "boom".into(),
            is_error: true,
            details: Some(details.clone()),
            timestamp: 3.0,
        };
        // With the call.
        let view = SessionView {
            messages: vec![
                user("go"),
                assistant(vec![call_named("d1", "delegate", json!({"title": "A"}))]),
                msg.clone(),
            ],
            ..Default::default()
        };
        let items = delegate_items(&Transcript::build(&view));
        let link = items[0].delegate.as_ref().unwrap();
        assert_eq!(link.title, "A");
        assert_eq!(link.state, DelegateState::Failed);
        assert_eq!(link.session_id.as_deref(), Some("c-9"));
        // A result with no call in the transcript.
        let view = SessionView {
            messages: vec![user("go"), msg],
            ..Default::default()
        };
        let items = delegate_items(&Transcript::build(&view));
        assert_eq!(items.len(), 1);
        assert_eq!(
            items[0].delegate.as_ref().unwrap().session_id.as_deref(),
            Some("c-9")
        );
    }

    #[test]
    fn other_tools_have_no_delegate_link() {
        let view = running_view(vec![user("go"), assistant(vec![call("c1")])]);
        let t = Transcript::build(&view);
        assert!(delegate_items(&t).is_empty());
    }

    #[test]
    fn a_later_update_without_a_session_id_keeps_the_id_of_the_result() {
        let mut view = SessionView {
            messages: vec![
                user("go"),
                assistant(vec![call_named("d1", "delegate", json!({"title": "A"}))]),
                Message::ToolResult {
                    tool_call_id: "d1".into(),
                    tool_name: "delegate".into(),
                    text: "ok".into(),
                    is_error: false,
                    details: Some(json!({"session_id": "c-9", "status": "done"})),
                    timestamp: 3.0,
                },
            ],
            ..Default::default()
        };
        view.tools.insert(
            "d1".into(),
            perry_client_core::session::ToolExecution {
                name: "delegate".into(),
                args: json!({}),
                status: ToolStatus::Running,
                output: json!({"details": {"status": "running"}}),
                parent: None,
            },
        );
        let items = delegate_items(&Transcript::build(&view));
        let link = items[0].delegate.as_ref().unwrap();
        assert_eq!(link.session_id.as_deref(), Some("c-9"));
    }

    #[test]
    fn custom_compaction_and_branch_messages_become_rows() {
        use perry_client_core::pi_parity::{ExtensionError, LiveBash, RetryState};
        let mut view = SessionView {
            messages: vec![
                Message::Custom {
                    custom_type: "note".into(),
                    text: "**Hi**".into(),
                    display: true,
                    details: Some(serde_json::json!({"k": 1})),
                    timestamp: 1.0,
                },
                Message::Custom {
                    custom_type: "hidden".into(),
                    text: "no".into(),
                    display: false,
                    details: None,
                    timestamp: 2.0,
                },
                Message::CompactionSummary {
                    summary: "Short".into(),
                    tokens_before: 900,
                    timestamp: 3.0,
                },
                Message::BranchSummary {
                    summary: "Left".into(),
                    from_id: None,
                    timestamp: 4.0,
                },
            ],
            ..Default::default()
        };
        view.parity.compacting = Some("manual".into());
        view.parity.retry = Some(RetryState {
            attempt: 2,
            max_attempts: 3,
            delay_ms: 10,
            error_message: "busy".into(),
        });
        view.parity.bash = Some(LiveBash {
            id: None,
            output: "x".into(),
        });
        view.parity.errors.push(ExtensionError {
            seq: 5,
            extension_path: "/a/b.ts".into(),
            event: "turn_end".into(),
            error: "bad".into(),
        });
        let t = Transcript::build(&view);
        let kinds: Vec<&str> = t
            .rows
            .iter()
            .map(|r| match r {
                Row::Custom { .. } => "custom",
                Row::Compaction { .. } => "compaction",
                Row::BranchSummary { .. } => "branch",
                Row::Compacting { .. } => "compacting",
                Row::Retry { .. } => "retry",
                Row::LiveBash { .. } => "live-bash",
                Row::ExtensionError { .. } => "ext-error",
                _ => "other",
            })
            .collect();
        // The hidden message has no row. The live rows come last.
        assert_eq!(
            kinds,
            [
                "custom",
                "compaction",
                "branch",
                "ext-error",
                "compacting",
                "retry",
                "live-bash"
            ]
        );
        // The text of a custom message is a selectable block.
        assert_eq!(t.blocks, ["Hi"]);
        assert!(
            matches!(&t.rows[0], Row::Custom { custom_type, details: Some(_), .. }
            if custom_type == "note")
        );
    }
}
