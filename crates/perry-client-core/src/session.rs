//! Session view model. It decodes raw pi events with `pi-codes`.
//!
//! The server sends pi events as raw JSON. [`SessionView::apply_event`] turns them into messages,
//! tool calls and streaming text. Pi events that this crate does not know are kept as raw JSON
//! in [`SessionView::unknown_events`]. A new pi event type never breaks the stream.
//!
//! Applying the same completed live message twice is safe. [`SessionView::apply_event`] drops a
//! message that the view has already (same kind and timestamp, or same tool call ID). The client
//! relies on this when it loads the entries of a session and then replays events. Loading entries
//! keeps every message.

use crate::pi_parity::{ParityView, message_from_entry, message_from_raw};
use pi_codes::{ContentBlock, PiEvent, PiMessage};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// The number of unknown events that a view keeps.
const UNKNOWN_LIMIT: usize = 50;

/// One block of an assistant message.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Block {
    Text {
        text: String,
    },
    Thinking {
        text: String,
    },
    ToolCall {
        id: String,
        name: String,
        arguments: Value,
    },
    Image {
        mime_type: String,
    },
}

/// An image in a user message. The data is shared, so a copy of the message is cheap.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserImage {
    /// For example `image/png`.
    pub mime_type: String,
    /// Base64 data, with no `data:` prefix.
    pub data: std::sync::Arc<str>,
}

/// A message in the transcript.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "role", rename_all = "snake_case")]
pub enum Message {
    User {
        text: String,
        /// The images of the prompt (WI-062).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        images: Vec<UserImage>,
        timestamp: f64,
        /// The pi entry id, for a user message on the active branch that came from the session
        /// entries. A message from a live event has none. A fork needs this id (WI-064).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        entry_id: Option<String>,
    },
    Assistant {
        blocks: Vec<Block>,
        model: String,
        stop_reason: String,
        /// The error of a reply that failed (`stop_reason` `error`), for example a provider
        /// that cannot be reached.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error_message: Option<String>,
        timestamp: f64,
    },
    ToolResult {
        tool_call_id: String,
        tool_name: String,
        text: String,
        is_error: bool,
        /// The `details` of the tool result (for example the diff of `edit`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        details: Option<Value>,
        timestamp: f64,
    },
    Bash {
        command: String,
        output: String,
        exit_code: Option<i64>,
        timestamp: f64,
    },
    /// A message of an extension (`pi.sendMessage`, role `custom`). The UI shows it as
    /// markdown with the `custom_type` as label. `display: false` hides it.
    Custom {
        custom_type: String,
        text: String,
        display: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        details: Option<Value>,
        timestamp: f64,
    },
    /// The summary that a compaction made (role `compactionSummary`).
    CompactionSummary {
        summary: String,
        tokens_before: u64,
        timestamp: f64,
    },
    /// The summary of an abandoned branch (role `branchSummary`).
    BranchSummary {
        summary: String,
        from_id: Option<String>,
        timestamp: f64,
    },
}

impl Message {
    /// Make a message from a pi message. System messages are not part of the transcript.
    pub fn from_pi(message: &PiMessage) -> Option<Self> {
        Some(match message {
            PiMessage::System { .. } => return None,
            PiMessage::User {
                content, timestamp, ..
            } => Message::User {
                text: content_text(content),
                images: content_images(content),
                timestamp: *timestamp,
                entry_id: None,
            },
            PiMessage::Assistant {
                content,
                model,
                stop_reason,
                timestamp,
                extra,
                ..
            } => Message::Assistant {
                blocks: blocks_from_pi(content),
                model: model.clone(),
                stop_reason: stop_reason.clone(),
                error_message: extra
                    .get("errorMessage")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned),
                timestamp: *timestamp,
            },
            PiMessage::ToolResult {
                tool_call_id,
                tool_name,
                content,
                is_error,
                timestamp,
                extra,
                ..
            } => Message::ToolResult {
                tool_call_id: tool_call_id.clone(),
                tool_name: tool_name.clone(),
                text: content_text(content),
                is_error: *is_error,
                details: extra.get("details").filter(|d| !d.is_null()).cloned(),
                timestamp: *timestamp,
            },
            PiMessage::BashExecution {
                command,
                output,
                exit_code,
                timestamp,
                ..
            } => Message::Bash {
                command: command.clone(),
                output: output.clone(),
                exit_code: *exit_code,
                timestamp: *timestamp,
            },
        })
    }

    fn same_as(&self, other: &Message) -> bool {
        use Message::*;
        match (self, other) {
            (
                User {
                    timestamp: a,
                    text: ta,
                    ..
                },
                User {
                    timestamp: b,
                    text: tb,
                    ..
                },
            ) => a == b && (*a != 0.0 || ta == tb),
            (Assistant { timestamp: a, .. }, Assistant { timestamp: b, .. }) => *a != 0.0 && a == b,
            (
                ToolResult {
                    tool_call_id: a, ..
                },
                ToolResult {
                    tool_call_id: b, ..
                },
            ) => !a.is_empty() && a == b,
            (
                Bash {
                    timestamp: a,
                    command: ca,
                    ..
                },
                Bash {
                    timestamp: b,
                    command: cb,
                    ..
                },
            ) => a == b && ca == cb,
            (
                Custom {
                    timestamp: a,
                    custom_type: ca,
                    text: ta,
                    ..
                },
                Custom {
                    timestamp: b,
                    custom_type: cb,
                    text: tb,
                    ..
                },
            ) => *a != 0.0 && a == b && ca == cb && ta == tb,
            // A compaction has no ID. The summary and the token count name it. The live
            // event has no timestamp, so the timestamp does not count.
            (
                CompactionSummary {
                    summary: a,
                    tokens_before: ta,
                    ..
                },
                CompactionSummary {
                    summary: b,
                    tokens_before: tb,
                    ..
                },
            ) => a == b && ta == tb,
            (
                BranchSummary {
                    summary: a,
                    from_id: fa,
                    ..
                },
                BranchSummary {
                    summary: b,
                    from_id: fb,
                    ..
                },
            ) => a == b && fa == fb,
            _ => false,
        }
    }
}

/// The ids of the entries on the active branch: the chain of `parentId` from the leaf. The
/// leaf is `start` when it is given, else the last entry (pi appends each new entry to the active
/// leaf). The second result is the id where the chain leaves the entries (a parent that is not
/// in them), if it does: the leaf of the next older page. The first result is empty when the
/// entries have no ids.
fn active_branch(
    entries: &[Value],
    start: Option<&str>,
) -> (std::collections::HashSet<String>, Option<String>) {
    let parents: std::collections::HashMap<&str, Option<&str>> = entries
        .iter()
        .filter_map(|e| {
            let id = e.get("id").and_then(Value::as_str)?;
            Some((id, e.get("parentId").and_then(Value::as_str)))
        })
        .collect();
    let mut active = std::collections::HashSet::new();
    let mut at = start.or_else(|| {
        entries
            .iter()
            .rev()
            .find_map(|e| e.get("id").and_then(Value::as_str))
    });
    let mut exit = None;
    while let Some(id) = at {
        let Some(parent) = parents.get(id) else {
            exit = Some(id.to_owned());
            break;
        };
        // A cycle cannot happen in a pi file, but a bad file must not loop for ever.
        if !active.insert(id.to_owned()) {
            break;
        }
        at = *parent;
    }
    (active, exit)
}

/// Text of a pi `content` value: a string, or an array of blocks.
pub(crate) fn content_text(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(blocks) => blocks
            .iter()
            .filter_map(|b| b.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// The image blocks of a pi content value (`{"type":"image","data","mimeType"}`).
pub(crate) fn content_images(content: &Value) -> Vec<UserImage> {
    let Value::Array(blocks) = content else {
        return Vec::new();
    };
    blocks
        .iter()
        .filter(|b| b.get("type").and_then(Value::as_str) == Some("image"))
        .filter_map(|b| {
            let data = b.get("data").and_then(Value::as_str)?;
            let mime = b.get("mimeType").and_then(Value::as_str)?;
            Some(UserImage {
                mime_type: mime.to_owned(),
                data: data.into(),
            })
        })
        .collect()
}

fn blocks_from_pi(content: &[ContentBlock]) -> Vec<Block> {
    content
        .iter()
        .map(|b| match b {
            ContentBlock::Text { text } => Block::Text { text: text.clone() },
            ContentBlock::Thinking { thinking } => Block::Thinking {
                text: thinking.clone(),
            },
            ContentBlock::ToolCall {
                id,
                name,
                arguments,
                ..
            } => Block::ToolCall {
                id: id.clone(),
                name: name.clone(),
                arguments: arguments.clone(),
            },
            ContentBlock::Image { mime_type, .. } => Block::Image {
                mime_type: mime_type.clone(),
            },
        })
        .collect()
}

/// State of a tool call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolStatus {
    Running,
    Done,
    Failed,
}

/// The execution of one tool call. The key is the tool call ID.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolExecution {
    pub name: String,
    pub args: Value,
    pub status: ToolStatus,
    /// The last partial result, or the final result.
    pub output: Value,
    /// Set when another tool made this call. Show nested calls inside the parent.
    pub parent: Option<String>,
}

/// How far the view is in sync with the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SyncStatus {
    /// The view comes from the cache. The client did not sync it yet.
    #[default]
    Cached,
    /// The client loads entries or replays events.
    Syncing,
    /// The view follows live events.
    Live,
    /// A sync failed. The view can miss content. The client tries again at the next connection.
    NeedsSync,
}

/// The view of one session.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct SessionView {
    /// Completed messages in order.
    pub messages: Vec<Message>,
    /// The assistant message that is in progress. `None` when the agent is idle.
    pub streaming: Option<Vec<Block>>,
    /// Tool executions by tool call ID.
    pub tools: BTreeMap<String, ToolExecution>,
    /// `true` between `agent_start` and `agent_end`.
    pub running: bool,
    /// The last event sequence number that the view applied.
    pub last_seq: u64,
    pub sync: SyncStatus,
    /// The last events with a type that is not known. Raw JSON.
    pub unknown_events: Vec<Value>,
    /// The prompts that pi holds in its queue (the last `queue_update` event).
    #[serde(default)]
    pub queue: QueuedPrompts,
    /// The pi parity state: stats, compaction, retry, user bash, extension status.
    #[serde(default)]
    pub parity: ParityView,
    /// The index of the bash message that the client made from a bash answer. A later event of
    /// pi for the same command replaces it. Not stored.
    #[serde(skip)]
    pub bash_answer: Option<usize>,
    /// The cursor of the next older page of the history. `None`: the view starts at the first
    /// entry (or the history is not known to be longer). Not stored.
    #[serde(skip)]
    pub older_before: Option<String>,
    /// The leaf of the active branch for the next older page. Not stored.
    #[serde(skip)]
    pub older_parent: Option<String>,
    /// An older page is on its way.
    #[serde(skip)]
    pub older_loading: bool,
    /// The last request for an older page failed. The user can try again.
    #[serde(skip)]
    pub older_failed: bool,
    /// Counts the loads of the newest page. A request for an older page that started before a
    /// reload must not change the view that the reload made. Not stored.
    #[serde(skip)]
    pub history_gen: u64,
}

pub use perry_protocol::QueuedPrompts;

/// The entries of a side chat after its fork point: drop all entries up to and with the entry
/// that has the id `fork_entry_id`. When `fork_entry_id` is `None`, or no entry has this id,
/// all entries stay (the history is never cut by a guess).
pub fn entries_after_fork(entries: Vec<Value>, fork_entry_id: Option<&str>) -> Vec<Value> {
    cut_at_fork(entries, fork_entry_id).0
}

/// Like [`entries_after_fork`] for one page of the history. The second result is `true` when the
/// page has the fork entry. The older pages are then the history of the parent, and the client
/// must not load them. A page without the fork entry has only entries after the fork, if the
/// fork is on an older page, so it stays whole.
pub fn cut_at_fork(entries: Vec<Value>, fork_entry_id: Option<&str>) -> (Vec<Value>, bool) {
    let Some(fork) = fork_entry_id else {
        return (entries, false);
    };
    match entries
        .iter()
        .position(|e| e.get("id").and_then(Value::as_str) == Some(fork))
    {
        Some(at) => (entries.into_iter().skip(at + 1).collect(), true),
        None => (entries, false),
    }
}

/// The messages of raw pi entries, in order. A user message gets the entry id when the entry
/// is in `active`.
fn messages_from_entries(
    entries: &[Value],
    active: &std::collections::HashSet<String>,
) -> Vec<Message> {
    let mut messages = Vec::new();
    for entry in entries {
        let message = message_from_entry(entry).or_else(|| {
            let raw = match entry.get("type").and_then(Value::as_str) {
                Some("message") => entry.get("message"),
                _ if entry.get("role").is_some() => Some(entry),
                _ => None,
            };
            raw.and_then(|m| serde_json::from_value::<PiMessage>(m.clone()).ok())
                .and_then(|m| Message::from_pi(&m))
        });
        // Entries are the durable history. Keep every message.
        let Some(mut message) = message else { continue };
        if let Message::User { entry_id, .. } = &mut message
            && let Some(id) = entry.get("id").and_then(Value::as_str)
            && active.contains(id)
        {
            *entry_id = Some(id.to_owned());
        }
        messages.push(message);
    }
    messages
}

impl SessionView {
    /// Build a view from raw pi session entries. An entry has `"type": "message"` and a
    /// `message` field. A bare message with a `role` is also accepted. Other entries are skipped.
    /// The view has all the history: it has no older page.
    pub fn from_entries(entries: &[Value]) -> Self {
        Self::from_page(entries, None)
    }

    /// Build a view from the newest page of the history. `next_before` is the cursor of the
    /// next older page, or `None` when the page starts at the first entry. See
    /// [`SessionView::prepend_entries`].
    pub fn from_page(entries: &[Value], next_before: Option<String>) -> Self {
        let (active, exit) = active_branch(entries, None);
        Self {
            messages: messages_from_entries(entries, &active),
            older_before: next_before,
            older_parent: exit,
            ..Self::default()
        }
    }

    /// Add an older page of the history before the messages of the view. `entries` is the page
    /// in file order, and `next_before` is the cursor of the next older page (`None`: the page
    /// starts at the first entry). The live state stays: the streaming message, the tools, the
    /// queue, `last_seq` and the parity state. Replayed events apply by message identity
    /// (`push_unique`), which looks at all messages, so a prepend cannot make a duplicate. The
    /// entry ids of the user messages follow the active branch from the point where the newer
    /// page left it.
    pub fn prepend_entries(&mut self, entries: &[Value], next_before: Option<String>) {
        // `older_parent` is `None` when the active chain reached its root on a newer page. The
        // entries of an older page then belong to abandoned branches: no entry id.
        let (active, exit) = match &self.older_parent {
            Some(parent) => active_branch(entries, Some(parent)),
            None => (std::collections::HashSet::new(), None),
        };
        let mut older = messages_from_entries(entries, &active);
        let count = older.len();
        older.append(&mut self.messages);
        self.messages = older;
        if let Some(at) = &mut self.bash_answer {
            *at += count;
        }
        self.older_before = next_before;
        self.older_parent = exit;
        self.older_loading = false;
        self.older_failed = false;
    }

    /// Give the user messages that came from live events the entry ids of `fresh` (a view made
    /// from the entries of the server). The last user message is matched with the last user
    /// message of `fresh`, and so on back, and only when their texts are the same. Returns true when an id was
    /// set. The fork of a message needs the id (WI-064).
    pub fn adopt_entry_ids(&mut self, fresh: &SessionView) -> bool {
        // `fresh` can be the newest page only, so the two lists align at their ends. The view
        // can end with messages that the server did not store yet (a prompt just sent): skip
        // them to the first one that has the text of the last user message of `fresh`.
        let ids: Vec<(&String, &Option<String>)> = fresh
            .messages
            .iter()
            .rev()
            .filter_map(|m| match m {
                Message::User { text, entry_id, .. } => Some((text, entry_id)),
                _ => None,
            })
            .collect();
        let Some((last_text, _)) = ids.first() else {
            return false;
        };
        let mut mine: Vec<(&String, &mut Option<String>)> = self
            .messages
            .iter_mut()
            .rev()
            .filter_map(|m| match m {
                Message::User { text, entry_id, .. } => Some((&*text, entry_id)),
                _ => None,
            })
            .collect();
        let Some(skip) = mine.iter().position(|(text, _)| text == last_text) else {
            return false;
        };
        let mut changed = false;
        for ((text, entry_id), (fresh_text, fresh_id)) in mine.drain(skip..).zip(ids) {
            if text != fresh_text {
                // The histories differ from here (a branch jump). Do not guess.
                break;
            }
            if entry_id.is_none() && fresh_id.is_some() {
                *entry_id = fresh_id.clone();
                changed = true;
            }
        }
        changed
    }

    /// Build a view from the values that [`SessionView::to_cache_entries`] made.
    pub fn from_cache_entries(entries: &[Value]) -> Self {
        let messages = entries
            .iter()
            .filter_map(|e| serde_json::from_value(e.clone()).ok())
            .collect();
        Self {
            messages,
            ..Self::default()
        }
    }

    /// The messages as JSON values for the cache.
    pub fn to_cache_entries(&self) -> Vec<Value> {
        self.messages
            .iter()
            .filter_map(|m| serde_json::to_value(m).ok())
            .collect()
    }

    /// Add a message from a live event. Drop it if the view has it already.
    fn push_unique(&mut self, message: Message) {
        if self.messages.iter().rev().any(|m| m.same_as(&message)) {
            return;
        }
        self.messages.push(message);
    }

    /// A user bash request goes out. A bash message that the client made from an earlier answer
    /// is final from now on.
    pub fn begin_bash(&mut self) -> u64 {
        self.parity.begin_bash();
        self.bash_answer = None;
        self.parity.bash_events
    }

    /// The answer of a user bash request: the command ended. The live output is gone, and the
    /// transcript has the finished message. `events_before` is `parity.bash_events` from before
    /// the request: when it grew, pi sent the message as an event, and nothing is added. Else
    /// the message comes from the answer (time 0), and a later event for it replaces it. Pi does
    /// not send an event for every command in RPC mode, so the answer must end the live state.
    pub fn finish_bash(
        &mut self,
        events_before: u64,
        command: &str,
        output: &str,
        exit_code: Option<i64>,
    ) {
        self.parity.end_bash();
        if self.parity.bash_events > events_before {
            return;
        }
        self.messages.push(Message::Bash {
            command: command.to_owned(),
            output: output.to_owned(),
            exit_code,
            timestamp: 0.0,
        });
        self.bash_answer = Some(self.messages.len() - 1);
    }

    /// A bash message came as an event. It replaces the message that an earlier answer made.
    fn push_bash_event(&mut self, message: Message) {
        self.parity.end_bash();
        self.parity.bash_events += 1;
        if let Some(i) = self.bash_answer.take()
            && let (
                Some(Message::Bash {
                    command: old,
                    timestamp,
                    ..
                }),
                Message::Bash { command, .. },
            ) = (self.messages.get(i), &message)
            && *timestamp == 0.0
            && old == command
        {
            self.messages[i] = message;
            return;
        }
        self.push_unique(message);
    }

    /// Apply one raw pi event. `seq` is the sequence number of the event.
    pub fn apply_event(&mut self, seq: u64, raw: &Value) {
        self.last_seq = seq;
        // `pi-codes` does not know the roles `custom`, `compactionSummary` and `branchSummary`.
        if matches!(
            raw.get("type").and_then(Value::as_str),
            Some("message_start" | "message_end")
        ) && let Some(message) = raw.get("message").and_then(message_from_raw)
        {
            if raw["type"] == "message_end" {
                self.push_unique(message);
            }
            return;
        }
        // These events list messages. A message with a role that `pi-codes` does not know (for
        // example `custom`) makes the typed parse fail. The turn state must not depend on it.
        match raw.get("type").and_then(Value::as_str) {
            Some("agent_start") => {
                self.running = true;
                return;
            }
            Some("agent_end") => {
                self.running = false;
                self.streaming = None;
                return;
            }
            _ => {}
        }
        let event = match PiEvent::from_value(raw.clone()) {
            Ok(event) => event,
            Err(_) => {
                self.keep_unknown(raw);
                return;
            }
        };
        match event {
            PiEvent::AgentStart => self.running = true,
            PiEvent::AgentEnd { .. } => {
                self.running = false;
                self.streaming = None;
            }
            PiEvent::TurnStart | PiEvent::TurnEnd { .. } => {}
            PiEvent::MessageStart { message } => {
                if let PiMessage::Assistant { content, .. } = *message {
                    self.streaming = Some(blocks_from_pi(&content));
                }
            }
            PiEvent::MessageUpdate {
                message,
                assistant_message_event,
                ..
            } => match message.as_deref() {
                Some(PiMessage::Assistant { content, .. }) => {
                    self.streaming = Some(blocks_from_pi(content));
                }
                _ => self.apply_delta(&assistant_message_event),
            },
            PiEvent::MessageEnd { message } => {
                if let Some(msg) = Message::from_pi(&message) {
                    if let Message::ToolResult {
                        tool_call_id,
                        text,
                        is_error,
                        details,
                        ..
                    } = &msg
                    {
                        let output = match details {
                            Some(d) => json!({
                                "content": [{"type": "text", "text": text}],
                                "details": d,
                            }),
                            None => Value::String(text.clone()),
                        };
                        self.finish_tool(tool_call_id, output, *is_error);
                    }
                    if matches!(msg, Message::Assistant { .. }) {
                        self.streaming = None;
                    }
                    if matches!(msg, Message::Bash { .. }) {
                        // The command ended. The message has the whole output.
                        self.push_bash_event(msg);
                    } else {
                        self.push_unique(msg);
                    }
                }
            }
            PiEvent::ToolExecutionStart {
                tool_call_id,
                tool_name,
                args,
                parent_tool_call_id,
            } => {
                self.tools.insert(
                    tool_call_id,
                    ToolExecution {
                        name: tool_name,
                        args,
                        status: ToolStatus::Running,
                        output: Value::Null,
                        parent: parent_tool_call_id,
                    },
                );
            }
            PiEvent::ToolExecutionUpdate {
                tool_call_id,
                tool_name,
                args,
                partial_result,
                parent_tool_call_id,
            } => {
                let tool = self.tools.entry(tool_call_id).or_insert(ToolExecution {
                    name: tool_name,
                    args: args.clone(),
                    status: ToolStatus::Running,
                    output: Value::Null,
                    parent: parent_tool_call_id,
                });
                if tool.status == ToolStatus::Running {
                    tool.output = partial_result;
                }
            }
            PiEvent::ToolExecutionEnd {
                tool_call_id,
                tool_name,
                result,
                is_error,
                parent_tool_call_id,
            } => {
                self.tools
                    .entry(tool_call_id.clone())
                    .or_insert(ToolExecution {
                        name: tool_name,
                        args: Value::Null,
                        status: ToolStatus::Running,
                        output: Value::Null,
                        parent: parent_tool_call_id,
                    });
                self.finish_tool(&tool_call_id, result, is_error);
            }
            PiEvent::Unknown { payload, .. } => {
                let kind = payload.get("type").and_then(Value::as_str);
                if kind == Some("queue_update") {
                    self.queue = QueuedPrompts::from_event(&payload);
                } else if kind == Some("perry_session_stopped") {
                    // The pi process and its queue are gone.
                    self.queue = QueuedPrompts::default();
                    self.parity.process_ended();
                    self.keep_unknown(&payload);
                } else {
                    let applied = self.parity.apply(seq, &payload);
                    if let Some(message) = applied.message {
                        self.push_unique(message);
                    }
                    if !applied.handled {
                        self.keep_unknown(&payload);
                    }
                }
            }
        }
    }

    fn finish_tool(&mut self, id: &str, output: Value, is_error: bool) {
        if let Some(tool) = self.tools.get_mut(id) {
            tool.status = if is_error {
                ToolStatus::Failed
            } else {
                ToolStatus::Done
            };
            tool.output = output;
        }
    }

    fn keep_unknown(&mut self, raw: &Value) {
        if self.unknown_events.len() >= UNKNOWN_LIMIT {
            self.unknown_events.remove(0);
        }
        self.unknown_events.push(raw.clone());
    }

    /// Apply a streaming delta (`assistantMessageEvent`) when the event has no full snapshot.
    fn apply_delta(&mut self, delta: &Value) {
        let Some(kind) = delta.get("type").and_then(Value::as_str) else {
            return;
        };
        let text = delta.get("delta").and_then(Value::as_str).unwrap_or("");
        let blocks = self.streaming.get_or_insert_with(Vec::new);
        match kind {
            "text_start" if !matches!(blocks.last(), Some(Block::Text { .. })) => {
                blocks.push(Block::Text {
                    text: String::new(),
                });
            }
            "thinking_start" if !matches!(blocks.last(), Some(Block::Thinking { .. })) => {
                blocks.push(Block::Thinking {
                    text: String::new(),
                });
            }
            "text_delta" => match blocks.last_mut() {
                Some(Block::Text { text: t }) => t.push_str(text),
                _ => blocks.push(Block::Text {
                    text: text.to_owned(),
                }),
            },
            "thinking_delta" => match blocks.last_mut() {
                Some(Block::Thinking { text: t }) => t.push_str(text),
                _ => blocks.push(Block::Thinking {
                    text: text.to_owned(),
                }),
            },
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bash_update(id: &str, delta: &str) -> Value {
        json!({"type": "bash_execution_update", "id": id, "delta": delta})
    }

    fn bash_message(ts: f64, output: &str) -> Value {
        json!({"type": "message_end", "message": {"role": "bashExecution", "command": "ls",
            "output": output, "exitCode": 0, "cancelled": false, "truncated": false,
            "timestamp": ts}})
    }

    #[test]
    fn a_user_message_keeps_its_images() {
        let content = json!([
            {"type": "text", "text": "look"},
            {"type": "image", "data": "AAAA", "mimeType": "image/png"},
            {"type": "image", "mimeType": "image/png"}
        ]);
        let images = content_images(&content);
        assert_eq!(images.len(), 1);
        assert_eq!(images[0].mime_type, "image/png");
        assert_eq!(&*images[0].data, "AAAA");
        assert_eq!(content_text(&content), "look");
        assert!(content_images(&json!("plain")).is_empty());
        // An old cached message has no `images`.
        let old: Message =
            serde_json::from_value(json!({"role": "user", "text": "a", "timestamp": 1.0})).unwrap();
        assert!(matches!(old, Message::User { images, .. } if images.is_empty()));
    }

    #[test]
    fn the_bash_answer_ends_the_live_output_and_adds_the_message() {
        let mut v = SessionView::default();
        v.apply_event(1, &bash_update("b1", "a\n"));
        assert!(v.parity.bash.is_some());
        v.finish_bash(0, "ls", "a\n", Some(0));
        assert!(v.parity.bash.is_none());
        assert_eq!(v.messages.len(), 1);
        // A late update of the same command does not start a live row again.
        v.apply_event(2, &bash_update("b1", "late"));
        assert!(v.parity.bash.is_none());
        // The event of pi for the same command is the same message, and it keeps its time.
        v.apply_event(3, &bash_message(77.0, "a\n"));
        assert_eq!(v.messages.len(), 1);
        assert!(matches!(&v.messages[0], Message::Bash { timestamp, .. } if *timestamp == 77.0));
        // A second run of the same command (answer without an event) is a new message.
        let before = v.begin_bash();
        v.finish_bash(before, "ls", "a\n", Some(0));
        assert_eq!(v.messages.len(), 2);
        // A third run with the same output: the event comes before the answer.
        let before = v.begin_bash();
        v.apply_event(4, &bash_message(90.0, "a\n"));
        v.finish_bash(before, "ls", "a\n", Some(0));
        assert_eq!(v.messages.len(), 3, "the third run has its own row");
        assert!(matches!(&v.messages[1], Message::Bash { timestamp, .. } if *timestamp == 0.0));
    }

    #[test]
    fn the_bash_answer_adds_nothing_when_the_event_came_first() {
        let mut v = SessionView::default();
        v.apply_event(1, &bash_update("b1", "a\n"));
        v.apply_event(2, &bash_message(5.0, "a\n"));
        assert!(v.parity.bash.is_none());
        v.finish_bash(0, "ls", "a\n", Some(0));
        assert_eq!(v.messages.len(), 1);
    }

    #[test]
    fn a_late_update_without_an_id_does_not_open_a_live_row() {
        let mut v = SessionView::default();
        v.apply_event(1, &json!({"type": "bash_execution_update", "delta": "a"}));
        v.finish_bash(0, "ls", "a", Some(0));
        v.apply_event(
            2,
            &json!({"type": "bash_execution_update", "delta": "late"}),
        );
        assert!(v.parity.bash.is_none());
        // The next request opens the gate again.
        v.begin_bash();
        v.apply_event(3, &json!({"type": "bash_execution_update", "delta": "new"}));
        assert!(v.parity.bash.is_some());
    }

    fn assistant(ts: f64, text: &str) -> Value {
        json!({"role": "assistant", "content": [{"type": "text", "text": text}],
               "model": "m", "stopReason": "stop", "timestamp": ts})
    }

    #[test]
    fn streams_text_then_completes() {
        let mut v = SessionView::default();
        v.apply_event(1, &json!({"type": "agent_start"}));
        v.apply_event(
            2,
            &json!({"type": "message_start", "message": assistant(5.0, "")}),
        );
        v.apply_event(
            3,
            &json!({"type": "message_update", "assistantMessageEvent": {"type": "text_delta", "delta": "Hel"}}),
        );
        v.apply_event(
            4,
            &json!({"type": "message_update", "assistantMessageEvent": {"type": "text_delta", "delta": "lo"}}),
        );
        assert_eq!(
            v.streaming,
            Some(vec![Block::Text {
                text: "Hello".into()
            }])
        );
        v.apply_event(
            5,
            &json!({"type": "message_end", "message": assistant(5.0, "Hello")}),
        );
        assert!(v.streaming.is_none());
        assert_eq!(v.messages.len(), 1);
        assert!(v.running);
        v.apply_event(6, &json!({"type": "agent_end", "messages": []}));
        assert!(!v.running);
        assert_eq!(v.last_seq, 6);
    }

    #[test]
    fn tool_calls_track_status() {
        let mut v = SessionView::default();
        v.apply_event(
            1,
            &json!({"type": "tool_execution_start", "toolCallId": "t1", "toolName": "bash", "args": {"command": "ls"}}),
        );
        v.apply_event(
            2,
            &json!({"type": "tool_execution_update", "toolCallId": "t1", "toolName": "bash", "args": {}, "partialResult": "a"}),
        );
        assert_eq!(v.tools["t1"].status, ToolStatus::Running);
        assert_eq!(v.tools["t1"].output, json!("a"));
        v.apply_event(
            3,
            &json!({"type": "tool_execution_end", "toolCallId": "t1", "toolName": "bash", "result": "done", "isError": false}),
        );
        assert_eq!(v.tools["t1"].status, ToolStatus::Done);
        assert_eq!(v.tools["t1"].args, json!({"command": "ls"}));
    }

    #[test]
    fn tool_result_keeps_details_and_queue_update_is_read() {
        let mut v = SessionView::default();
        let result = json!({"role": "toolResult", "toolCallId": "e1", "toolName": "edit",
            "content": [{"type": "text", "text": "ok"}], "isError": false, "timestamp": 5.0,
            "details": {"diff": "-1 a\n+1 b", "firstChangedLine": 1}});
        v.apply_event(1, &json!({"type": "message_end", "message": result}));
        let Message::ToolResult { details, .. } = &v.messages[0] else {
            panic!()
        };
        assert_eq!(details.as_ref().unwrap()["diff"], "-1 a\n+1 b");
        v.apply_event(
            2,
            &json!({"type": "queue_update", "steering": ["s"], "followUp": ["a", "b"]}),
        );
        assert_eq!(v.queue.steering, vec!["s"]);
        assert_eq!(v.queue.follow_up, vec!["a", "b"]);
        assert!(v.unknown_events.is_empty());
        v.apply_event(
            3,
            &json!({"type": "queue_update", "steering": [], "followUp": []}),
        );
        assert!(v.queue.is_empty());
    }

    #[test]
    fn unknown_events_are_kept_and_duplicates_dropped() {
        let mut v = SessionView::default();
        v.apply_event(1, &json!({"type": "brand_new_event", "x": 1}));
        assert_eq!(v.unknown_events.len(), 1);
        let end = json!({"type": "message_end", "message": assistant(9.0, "a")});
        v.apply_event(2, &end);
        v.apply_event(3, &end);
        assert_eq!(v.messages.len(), 1);
    }

    #[test]
    fn user_messages_on_the_active_branch_keep_their_entry_id() {
        let user = |id: &str, parent: Option<&str>, text: &str| {
            json!({"type": "message", "id": id, "parentId": parent,
                   "message": {"role": "user", "content": text, "timestamp": 1.0}})
        };
        let assistant = |id: &str, parent: &str| {
            json!({"type": "message", "id": id, "parentId": parent,
                   "message": {"role": "assistant", "content": [], "model": "m",
                               "stopReason": "stop", "timestamp": 2.0}})
        };
        // u1 - a1 - u2 - a2 is the old branch. A jump back to a1 made u3 (the active leaf).
        let entries = vec![
            user("u1", None, "one"),
            assistant("a1", "u1"),
            user("u2", Some("a1"), "old"),
            assistant("a2", "u2"),
            user("u3", Some("a1"), "new"),
        ];
        let ids: Vec<Option<String>> = SessionView::from_entries(&entries)
            .messages
            .iter()
            .filter_map(|m| match m {
                Message::User { entry_id, .. } => Some(entry_id.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(ids, [Some("u1".to_owned()), None, Some("u3".to_owned())]);
        // Entries without ids give no entry id. A live message has none.
        let bare =
            SessionView::from_entries(&[json!({"role": "user", "content": "x", "timestamp": 1.0})]);
        assert!(matches!(
            &bare.messages[0],
            Message::User { entry_id: None, .. }
        ));
        // The cache keeps the id.
        let view = SessionView::from_entries(&entries);
        let back = SessionView::from_cache_entries(&view.to_cache_entries());
        assert_eq!(back.messages, view.messages);
    }

    #[test]
    fn live_user_messages_adopt_the_entry_ids_of_the_server() {
        let live = |text: &str| Message::User {
            text: text.into(),
            images: vec![],
            timestamp: 1.0,
            entry_id: None,
        };
        let entry = |id: &str, parent: Option<&str>, text: &str| {
            json!({"type": "message", "id": id, "parentId": parent,
                   "message": {"role": "user", "content": text, "timestamp": 1.0}})
        };
        let fresh =
            SessionView::from_entries(&[entry("e1", None, "one"), entry("e2", Some("e1"), "two")]);
        let mut view = SessionView {
            messages: vec![live("one"), live("two"), live("three")],
            ..Default::default()
        };
        assert!(view.adopt_entry_ids(&fresh));
        let ids: Vec<Option<&str>> = view
            .messages
            .iter()
            .map(|m| match m {
                Message::User { entry_id, .. } => entry_id.as_deref(),
                _ => None,
            })
            .collect();
        assert_eq!(ids, [Some("e1"), Some("e2"), None]);
        // A second call changes nothing. A text that differs stops the match.
        assert!(!view.adopt_entry_ids(&fresh));
        // The lists align at their ends: `fresh` can be only the newest page. A text that
        // differs stops the match there.
        let mut other = SessionView {
            messages: vec![live("one"), live("zero"), live("two")],
            ..Default::default()
        };
        assert!(other.adopt_entry_ids(&fresh));
        let ids: Vec<Option<&str>> = other
            .messages
            .iter()
            .map(|m| match m {
                Message::User { entry_id, .. } => entry_id.as_deref(),
                _ => None,
            })
            .collect();
        assert_eq!(ids, [None, None, Some("e2")]);
        // A view with older messages than the page: the page matches the end.
        let mut longer = SessionView {
            messages: vec![live("old"), live("one"), live("two")],
            ..Default::default()
        };
        assert!(longer.adopt_entry_ids(&fresh));
        assert!(!longer.adopt_entry_ids(&SessionView::default()));
    }

    fn user_entry(id: &str, parent: Option<&str>, text: &str, ts: f64) -> Value {
        json!({"type": "message", "id": id, "parentId": parent,
               "message": {"role": "user", "content": text, "timestamp": ts}})
    }

    fn user_ids(view: &SessionView) -> Vec<Option<String>> {
        view.messages
            .iter()
            .map(|m| match m {
                Message::User { entry_id, .. } => entry_id.clone(),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_prepend_keeps_the_live_state_and_follows_the_active_branch() {
        // The file: e1 - e2 - e3 (dead branch) and e2 - e4 - e5 (active). Page 1 has e4 and e5,
        // page 2 has e1 to e3.
        let page1 = [
            user_entry("e4", Some("e2"), "four", 4.0),
            user_entry("e5", Some("e4"), "five", 5.0),
        ];
        let page2 = [
            user_entry("e1", None, "one", 1.0),
            user_entry("e2", Some("e1"), "two", 2.0),
            user_entry("e3", Some("e2"), "dead", 3.0),
        ];
        let mut view = SessionView::from_page(&page1, Some("e4".into()));
        assert_eq!(view.older_before.as_deref(), Some("e4"));
        assert_eq!(view.older_parent.as_deref(), Some("e2"));
        // The state of a running turn and a bash answer index.
        view.running = true;
        view.last_seq = 7;
        view.streaming = Some(vec![]);
        view.messages.push(Message::Bash {
            command: "ls".into(),
            output: String::new(),
            exit_code: Some(0),
            timestamp: 0.0,
        });
        view.bash_answer = Some(2);
        view.older_loading = true;
        view.prepend_entries(&page2, None);
        assert_eq!(view.messages.len(), 6);
        assert_eq!(view.older_before, None);
        assert!(!view.older_loading);
        assert_eq!(view.bash_answer, Some(5));
        assert!(matches!(&view.messages[5], Message::Bash { .. }));
        assert!(view.running && view.last_seq == 7 && view.streaming.is_some());
        // The dead branch has no entry id.
        let ids = user_ids(&view);
        let some = |s: &str| Some(s.to_owned());
        assert_eq!(
            ids[..5],
            [some("e1"), some("e2"), None, some("e4"), some("e5")]
        );
        // The same message from a replayed event is not added again.
        view.apply_event(
            8,
            &json!({"type": "message_end", "message":
                {"role": "user", "content": "five", "timestamp": 5.0}}),
        );
        assert_eq!(view.messages.len(), 6);
    }

    #[test]
    fn an_older_page_after_the_root_has_no_active_entries() {
        // The newest page holds the root of the active chain. An older page holds an abandoned
        // branch: its user messages cannot fork.
        let page1 = [user_entry("r", None, "root", 1.0)];
        let older = [user_entry("x", Some("r"), "dead", 0.5)];
        let mut view = SessionView::from_page(&page1, Some("r".into()));
        assert_eq!(view.older_parent, None);
        view.prepend_entries(&older, None);
        assert_eq!(user_ids(&view), [None, Some("r".to_owned())]);
    }

    #[test]
    fn the_fork_cut_works_for_a_page() {
        let page = vec![json!({"id": "a"}), json!({"id": "b"}), json!({"id": "c"})];
        let (cut, found) = cut_at_fork(page.clone(), Some("b"));
        assert!(found);
        assert_eq!(cut, vec![json!({"id": "c"})]);
        // A page without the fork entry is whole, and the history goes on.
        let (whole, found) = cut_at_fork(page.clone(), Some("zz"));
        assert!(!found);
        assert_eq!(whole, page);
        assert!(!cut_at_fork(page, None).1);
    }

    #[test]
    fn entries_and_cache_round_trip() {
        let entries = vec![
            json!({"type": "session", "id": "x"}),
            json!({"type": "message", "message": {"role": "user", "content": "hi", "timestamp": 1.0}}),
            json!({"type": "message", "message": assistant(2.0, "yo")}),
        ];
        let v = SessionView::from_entries(&entries);
        assert_eq!(v.messages.len(), 2);
        let cached = SessionView::from_cache_entries(&v.to_cache_entries());
        assert_eq!(cached.messages, v.messages);
    }

    #[test]
    fn agent_end_with_a_custom_message_ends_the_turn() {
        let mut v = SessionView::default();
        v.apply_event(1, &json!({"type": "agent_start"}));
        assert!(v.running);
        let custom = json!({"role": "custom", "customType": "perry-side-chat-context",
            "content": "x", "display": true, "timestamp": 1});
        v.apply_event(2, &json!({"type": "agent_end", "messages": [custom]}));
        assert!(!v.running);
        assert!(v.unknown_events.is_empty());
    }

    #[test]
    fn the_entries_of_a_side_chat_start_after_the_fork_point() {
        let e = |id: &str| json!({"id": id, "type": "message"});
        let all = vec![e("a"), e("b"), e("c"), e("d")];
        let ids = |v: Vec<Value>| -> Vec<String> {
            v.iter()
                .map(|x| x["id"].as_str().unwrap().to_owned())
                .collect()
        };
        assert_eq!(ids(entries_after_fork(all.clone(), Some("b"))), ["c", "d"]);
        assert_eq!(ids(entries_after_fork(all.clone(), Some("d"))).len(), 0);
        // No fork point, or an unknown one: nothing is cut.
        assert_eq!(entries_after_fork(all.clone(), None).len(), 4);
        assert_eq!(entries_after_fork(all, Some("zz")).len(), 4);
    }
}
