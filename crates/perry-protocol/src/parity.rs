//! Types of the pi parity features (design-v4 section 7.1): slash commands, compaction, stats,
//! user bash, queue clear, export and reload.
//!
//! The pi events themselves stay raw JSON. Only the `stats` session event is a Perry event
//! that the runner builds ([`SessionStats`]).

use serde::{Deserialize, Serialize};

/// Where a slash command comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CommandSource {
    Extension,
    Prompt,
    Skill,
    /// An extension that is part of the runner image (the pi `sourceInfo.path` starts with
    /// `builtin:`). Clients can hide it or mark it.
    Builtin,
}

/// One slash command that pi offers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SlashCommand {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub source: CommandSource,
}

/// Response of `GET /workspaces/{ws}/commands`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandsResponse {
    pub items: Vec<SlashCommand>,
}

/// Body of `POST /sessions/{s}/compact`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompactRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instructions: Option<String>,
}

/// Response of `POST /sessions/{s}/compact`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompactResponse {
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens_before: Option<u64>,
}

/// Body of `POST /sessions/{s}/bash`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BashRequest {
    pub command: String,
    /// `true` for `!!cmd`: the output does not go into the context of the model.
    #[serde(default)]
    pub exclude_from_context: bool,
}

/// Response of `POST /sessions/{s}/bash`, after the command ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BashResponse {
    pub output: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    #[serde(default)]
    pub cancelled: bool,
    #[serde(default)]
    pub truncated: bool,
}

/// Token counts of a session.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenStats {
    #[serde(default)]
    pub input: u64,
    #[serde(default)]
    pub output: u64,
    #[serde(default)]
    pub cache_read: u64,
    #[serde(default)]
    pub cache_write: u64,
    #[serde(default)]
    pub total: u64,
}

/// The stats of a session: the Perry form of the answer of pi `get_session_stats`.
///
/// The runner sends it as the session event `{"type": "stats", ...}` after each settled turn.
/// `context_percent` is missing when pi does not know it (for example after a compaction).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SessionStats {
    #[serde(default)]
    pub tokens: TokenStats,
    #[serde(default)]
    pub cost: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_percent: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u64>,
    #[serde(default)]
    pub user_messages: u64,
    #[serde(default)]
    pub assistant_messages: u64,
    #[serde(default)]
    pub tool_calls: u64,
    #[serde(default)]
    pub total_messages: u64,
}

/// Response of `GET /sessions/{s}/stats`. `stats` is missing until the first turn ended.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct StatsResponse {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stats: Option<SessionStats>,
}

/// Response of `POST /sessions/{s}/queue/clear`: the texts that pi removed from its queue.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClearQueueResponse {
    #[serde(default)]
    pub steering: Vec<String>,
    #[serde(default)]
    pub follow_up: Vec<String>,
}

/// Response of `POST /sessions/{s}/export`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportResponse {
    /// The path of the HTML file in the workspace.
    pub path: String,
}

/// Body of `POST /sessions/{s}/fork`: a new top-level session from a user message (WI-064).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ForkSessionRequest {
    /// The pi entry id of a user message on the active branch.
    pub entry_id: String,
}

/// Response of `POST /sessions/{s}/fork`: the new session and the text of the message. The new
/// session ends before that message. "Edit and resend" puts `text` in the prompt box.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ForkSessionResponse {
    #[serde(flatten)]
    pub session: crate::Session,
    pub text: String,
}
