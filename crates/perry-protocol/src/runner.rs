//! Runner protocol: the WebSocket from the server to a workspace runner (design sections 9 and 14).
//!
//! Each message is one JSON text frame with a `type` field.
//!
//! - Every server request has an `id` ([`RequestId`]). The server makes it unique per connection.
//! - Each response to a request echoes the `id`.
//! - `hello` and `hello_ack` are the handshake. They have no `id`.
//! - `session_event`, `session_state` and `ui_request` are not responses. They have no `id`.
//! - A `session_event` that the runner sends for a `resync` has `replay_of` set to the `id` of that request.
//! - `error` has an optional `id`. It is set when the error answers a request.
//!
//! Pi commands, pi events and pi UI requests are raw JSON ([`serde_json::Value`]).
//!
//! # Remote commands and executors (protocol 6, design-v6)
//!
//! The home runner (this protocol's runner) sends remote commands to *executors* through the
//! server. The executor protocol is in [`crate::executor`]. The ids of the runner side are
//! these: the runner makes an `exec_id` (any text, unique for the runner connection, for
//! example a UUID). The server makes its own [`RequestId`] for the executor and keeps the map.
//!
//! ## Targets and the bundle base
//!
//! A target has one of three forms. The server tries them in this order:
//!
//! 1. `id:<executor id>`: the executor with this id.
//! 2. A selector with `=`, for example `os=linux,arch=arm64`: the first online match that the
//!    workspace can use, sorted by name (see [`crate::executor::selector_matches`]).
//! 3. A name: the executor with exactly this name.
//!
//! The base of an incremental bundle depends on the executor. So the runner first sends
//! `request resolve_executor {session_id, target}` and gets `response executor {executor}` (or
//! `error` with the code `no_match`, `offline`, `forbidden` or `invalid_input`). Then it makes
//! the snapshot and the bundle for that executor, and sends `exec_start` with
//! `target: "id:<executor id>"`. The server checks again at `exec_start` (the executor can go
//! offline between the two requests). An `exec_start` with a name or a selector is valid,
//! but the runner must then send a full bundle (`base` is `null`).
//!
//! ## A command (`run_on`)
//!
//! 1. The runner sends `request {rid, body: exec_start {...}}` and then `bundle_chunks`
//!    messages `exec_bundle_chunk {exec_id, index, data}` (index from 0, no gap, at most
//!    [`crate::executor::CHUNK_SIZE`] decoded bytes each). It sends the chunks right after the
//!    request, and it does not wait for the response.
//! 2. The server checks the target. It answers `response {rid, result: exec_accepted}` with the
//!    executor, or `response {rid, result: error}` with the code `no_match`, `offline`,
//!    `forbidden` or `invalid_input`. After an error the server ignores the chunks of that
//!    `exec_id`. After `exec_accepted` the server relays the exec to the executor.
//! 3. The server sends `exec_output {exec_id, seq, data}` messages, then one `exec_exit`, and
//!    then `exec_result_chunk` messages when the exit has `result_chunks`. The exec is complete
//!    after the last result chunk (see the executor docs, "Execs").
//! 4. `exec_failed {exec_id, code, message}` is the other way to end: the exec failed in the
//!    server (code `executor_lost`, `bundle_incomplete`, `internal`), or the runner cancelled it
//!    before `exec_accepted` (code `cancelled`). It is the last message of the `exec_id`. No
//!    `exec_exit` follows it. It can follow an `exec_exit` only when result chunks are missing
//!    (code `executor_lost`): the runner then drops the result.
//! 5. `exec_cancel {exec_id}` from the runner makes the server send `exec_cancel` to the
//!    executor. The exec still ends with an `exec_exit` (with `error: "cancelled"`). A cancel
//!    before `exec_accepted` ends the exec with `exec_failed` code `cancelled`. A cancel after
//!    the `exec_exit` has no effect.
//!
//! `exec_exit.snapshot_applied` tells that the executor has the snapshot. The runner keeps the
//! snapshot as the base of the next bundle for (session, executor). The runner never uses a
//! base that the executor did not acknowledge. When an exec fails with `bundle_incomplete` or
//! an `error` that tells a missing base, the runner sends the call again with a full bundle.
//!
//! The server closes the exec of a runner connection that closes: it sends `exec_cancel` to the
//! executors. Messages for an unknown `exec_id` are ignored.
//!
//! ## Terminals on executors
//!
//! A terminal on an executor needs a checkout with the code of the session. The server asks
//! the home runner for it:
//!
//! 1. A user opens a terminal with an `executor` (`POST /sessions/{s}/terminals`).
//! 2. The server sends `executor_sync {id, session_id, executor_id}` to the home runner.
//! 3. The runner makes a snapshot of the session (no forced files). It sends its own
//!    `request exec_start` with `target: "id:<executor id>"` (no `resolve_executor` needed), `command: null` and
//!    `sync_back: false`, and the bundle chunks. It waits for `exec_exit`.
//! 4. The runner answers the `executor_sync` with `ack {id}` when `exec_exit` has
//!    `snapshot_applied: true`. Else it answers `error {id, code, message}`. The codes of the
//!    server (`offline`, `forbidden`, `executor_lost`) pass through, and the runner adds
//!    `snapshot_failed` (git failed in the runner) and `sync_failed` (the executor could not
//!    apply the bundle).
//! 5. On `ack` the server sends `terminal_open` to the executor and relays the terminal
//!    messages. On `error` it answers the REST call with the error. The server needs no
//!    `executor_sync` for a terminal that exists: the executor keeps the checkout.
//!
//! The server sends `executor_sync` to the runner only. A runner that does not know the request
//! answers `error` with the code `unsupported`.

use crate::Timestamp;
use crate::ids::*;
use crate::model::*;
use crate::rest::UiResponse;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

/// The JSON Schema files of the pi package in a runner (the content of `pi_schemas_result`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PiSchemas {
    pub pi_version: String,
    pub settings: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub models: Option<Value>,
}

/// An API key on the wire. It is a plain JSON string. `Debug` never shows the value, so a log
/// line with `{:?}` of a message does not leak it.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ApiKey(pub String);

impl std::fmt::Debug for ApiKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ApiKey(<redacted>)")
    }
}

/// The parent of a side chat, as the server gives it with `start_session`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SideChatOf {
    pub parent_session_id: SessionId,
    /// The pi session file of the parent now. `None` when the parent has no file yet. The
    /// runner reads it when the parent has no live process.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_pi_session_file: Option<String>,
    /// The fork point that the server stored (`Session.fork_entry_id`). `None` at the first
    /// start, and for a side chat of a parent that had no entries.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fork_entry_id: Option<String>,
}

/// The largest message that one side of the runner link sends (WI-136). The default limit of
/// a frame is 16 MiB, and an older peer keeps it. A larger message would close the link, so the
/// sender refuses it with an error and the link stays open.
pub const MAX_LINK_MESSAGE_BYTES: usize = 15 * 1024 * 1024;

/// A key in the pi command `get_entries` that the server sets to ask for one page of the
/// history (WI-136). The value is the size of a page in bytes. The runner removes it before it
/// sends the command to pi. The answer of a runner that pages has `"paged": true` in `data`.
pub const ENTRIES_PAGE_BYTES_KEY: &str = "perry_page_bytes";

/// The key in a `prompt` command (`ServerToRunner::Rpc`) that carries the links of the prompt
/// (WI-072). The value is a [`ThreadLinksContext`]. The runner removes the key before it sends
/// the command to pi, keeps the context for the session until the prompt ends, and hands it to
/// the Perry extension on the loopback.
pub const THREAD_LINKS_COMMAND_KEY: &str = "perry_thread_links";

/// The `customType` of the custom message that holds the links of a prompt in the pi
/// transcript. The message has `details.delivery_id`.
pub const THREAD_LINKS_CUSTOM_TYPE: &str = "perry-thread-links";

/// The links of one prompt, as the extension tells pi about them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadLinksContext {
    pub delivery_id: String,
    pub links: Vec<ThreadInfo>,
}

/// One thread that a session can read with the `read_thread` tool.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadInfo {
    pub id: SessionId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// `main`, `delegate` or `side_chat`.
    pub kind: String,
    /// The status of the thread: `idle`, `running`, `stopped`, `error` and so on.
    pub status: String,
    #[serde(default)]
    pub archived: bool,
    /// How the asking session relates to the thread: `parent`, `ancestor`, `child`, `linked` or
    /// `linked_parent`. Only the response to `readable_threads` sets it.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub relation: String,
    /// The pi session file of the thread, when the server knows it. Only the response to
    /// `readable_threads` sets it. The runner uses it when the thread has no live process.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_file: Option<String>,
    /// The workspace of the thread. Set only for a linked thread in another workspace
    /// (WI-147, design-v9 section 10). An old runner or extension ignores it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<WorkspaceId>,
    /// The name of that workspace. Set together with `workspace_id`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_name: Option<String>,
}

// ---- workspace links (WI-143, design-v9 sections 4 and 5) ----

/// The key in a `prompt` command (`ServerToRunner::Rpc`) that carries a message from a session of
/// a linked workspace. The value is a [`WorkspaceMessageContext`]. The runner removes the key
/// before it sends the command to pi, keeps the context under its `delivery_id`, and hands it to
/// the Perry extension on the loopback. The `message` of the command is then
/// `/perry-workspace-message <delivery_id>`.
pub const WORKSPACE_MESSAGE_COMMAND_KEY: &str = "perry_workspace_message";

/// The name of the extension command that the prompt of a workspace message runs.
pub const WORKSPACE_MESSAGE_COMMAND: &str = "perry-workspace-message";

pub use crate::workspace_links::{WORKSPACE_MESSAGE_CUSTOM_TYPE, WorkspaceMessageDetails};

/// One message from a linked workspace, as the extension tells pi about it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkspaceMessageContext {
    /// Unique for each message. The extension command names the context with it.
    pub delivery_id: String,
    /// The text for the model (the header, the text of the sender and the answer hint).
    pub content: String,
    pub details: WorkspaceMessageDetails,
    /// `steer` or `follow_up` when the target runs. Missing: start a turn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deliver_as: Option<WorkspaceMessageDelivery>,
}

/// How a message reaches a target that runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkspaceMessageDelivery {
    Steer,
    FollowUp,
}

/// The `mode` of the `message_session` tool.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageMode {
    /// A normal prompt for an idle target, a follow-up for a running one.
    #[default]
    Auto,
    FollowUp,
    /// A steering message for a running target, else a normal prompt.
    Steer,
}

/// A session of a linked workspace, as `list_linked_sessions` shows it. It has no transcript.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkedSession {
    pub id: SessionId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// `session`, `chat`, `delegate`, `side_chat` or `fork`.
    pub kind: String,
    pub status: String,
    pub last_activity_at: String,
    /// The name of the project. Missing for a chat.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
}

/// A linked workspace and its sessions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkedWorkspaceSessions {
    pub id: WorkspaceId,
    pub name: String,
    pub slug: String,
    pub sessions: Vec<LinkedSession>,
}

// ---- read and search across linked workspaces (WI-146, design-v9 section 9) ----

/// One session file that the server asks a runner to search. The server takes the path from its
/// database. The runner reads it only when it is inside its session directory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchFile {
    pub thread_id: SessionId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub file: String,
}

/// One hit of a search in session files. `position` is the position that `read_thread` uses.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadFileHit {
    pub thread_id: SessionId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub position: usize,
    /// `user`, `assistant` or `tool_result`.
    pub role: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timestamp: Option<String>,
    pub snippet: String,
}

/// The thread of a search hit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadRef {
    pub id: SessionId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
}

/// One hit of `read_thread` in search mode, with its workspace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadSearchHit {
    pub workspace: crate::workspace_links::LinkedWorkspace,
    pub thread: ThreadRef,
    pub position: usize,
    pub role: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timestamp: Option<String>,
    pub snippet: String,
}

/// A note about a workspace that a search did not cover (completely).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchNote {
    pub workspace: crate::workspace_links::LinkedWorkspace,
    /// `forbidden` (no `View` right), `timeout`, `unsupported` (an old runner), `incomplete`
    /// (the runner or the server cut the search short) or `failed`.
    pub code: String,
    pub message: String,
}

/// Message from server to runner.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerToRunner {
    /// Read one page of a session file (WI-146). The runner starts no pi process. Response:
    /// `thread_file_result`, or `error` with the code `not_found` (no such file) or
    /// `invalid_input` (the file is outside the session directory). A runner that does not
    /// know this request answers `error` with the code `unsupported`.
    ReadThreadFile {
        id: RequestId,
        file: String,
        /// `running` or `idle`: the status that the page shows.
        status: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        before: Option<usize>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limit: Option<usize>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_chars_per_item: Option<usize>,
    },
    /// Search session files (WI-146). Response: `thread_files_search_result`. A file that is
    /// missing or outside the session directory is skipped. A runner that does not know this
    /// request answers `error` with the code `unsupported`.
    SearchThreadFiles {
        id: RequestId,
        query: String,
        files: Vec<SearchFile>,
        /// The most hits that the answer has.
        limit: u32,
    },
    /// Read or search files under a root (WI-154, design-v9 section 12.1). The server names
    /// `root` from its database (a worktree or a project checkout); `path` is the relative
    /// path that the model gave. `query` makes a search of the files under `path`. Response:
    /// `workspace_files_result`, or `error` with the code `invalid_input` (a bad path, a path
    /// outside the root or a bad query) or `not_found`. A runner that does not know this
    /// request answers `error` with the code `unsupported`.
    ReadWorkspaceFiles {
        id: RequestId,
        root: String,
        path: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        offset: Option<usize>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limit: Option<usize>,
    },
    /// The first message. The runner closes the connection if the token is wrong.
    /// Response: `hello_ack`.
    Hello { token: String, protocol: u32 },
    /// Start or resume a pi process. Response: `session_started`.
    StartSession {
        id: RequestId,
        session_id: SessionId,
        /// Working directory (project checkout or worktree).
        cwd: String,
        /// Pi session file to resume. `None` starts a new pi session.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pi_session_file: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
        /// Extra environment for the pi process (provider keys from secrets).
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        env: BTreeMap<String, String>,
        /// `true` for a delegate session. The delegate has no `delegate` tool (depth 1).
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        delegate: bool,
        /// Start the session as a fork of this pi session file (a side chat, design-v3
        /// section 5). The runner uses the Perry session id as the pi session id. A file
        /// of that id in the session directory wins: the runner resumes it and does not fork.
        /// Ignored when `pi_session_file` is set.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        fork_from: Option<String>,
        /// Set for each start of a side chat (the first fork and each later resume). The runner
        /// gives the side chat its parent for the context hook and the read tool.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        side_chat_of: Option<SideChatOf>,
    },
    /// Stop the pi process of a session. Response: `ack`.
    StopSession {
        id: RequestId,
        session_id: SessionId,
    },
    /// Send a pi RPC command. `command` is the raw pi JSON. Response: `rpc_result`.
    Rpc {
        id: RequestId,
        session_id: SessionId,
        command: Value,
    },
    /// Answer an extension UI request. Response: `ack`.
    UiResponse {
        id: RequestId,
        session_id: SessionId,
        request_id: String,
        response: UiResponse,
    },
    /// Replay the events after `since_seq`. The runner sends them as `session_event` messages
    /// with `replay_of` set. Response: `resync_result`, after the replayed events.
    ///
    /// `epoch` is the epoch that the caller knows. When it differs from the epoch of the
    /// session in the runner, the `seq` numbers do not match. The runner then answers with
    /// `gap` and does not replay events.
    Resync {
        id: RequestId,
        session_id: SessionId,
        since_seq: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        epoch: Option<String>,
    },
    /// Forget a session: stop its process and drop its event buffer. Response: `ack`.
    /// An unknown session is not an error. The runner answers `ack` too.
    RemoveSession {
        id: RequestId,
        session_id: SessionId,
    },
    /// Run a git operation. Response: `git_result`.
    Git { id: RequestId, op: GitOp },
    /// Make or remove the directory of a chat (WI-046). Response: `ack`.
    ChatDir { id: RequestId, op: ChatDirOp },
    /// Store or remove an uploaded file of a workspace (WI-071). Response: `ack`.
    Attachment { id: RequestId, op: AttachmentOp },
    /// Install an imported session file (WI-129). Response: `ack` for `put` and `abort`,
    /// `session_imported` for `commit`. A runner that does not know this request answers
    /// `error` with the code `unsupported`.
    ImportSession { id: RequestId, op: ImportOp },
    /// Read the file system of a session `cwd` (design-v2 section 8.2). Response: `fs_result`.
    ///
    /// `cwd` is the working directory of the session. The runner needs no pi process.
    Fs {
        id: RequestId,
        cwd: String,
        op: FsOp,
    },
    /// Write layer files and build the agent dir again. Response: `ack`.
    WriteLayers {
        id: RequestId,
        files: Vec<LayerFile>,
    },
    /// Replace both layers and the secrets in one step. Response: `ack`.
    ///
    /// `layers` is the full state. Each file has `content`. The runner removes every layer file
    /// that the list does not have. The runner writes `auth.json` and the git credentials from
    /// `secrets` and builds the agent dir in one plan.
    ///
    /// `env` is the effective environment of the workspace (design-v9 section 11): the instance
    /// and workspace settings after the server replaced `{WORKSPACE}`. `${NAME}` is still in the
    /// values; the runner expands it. The runner applies it to each new pi process and each new
    /// terminal. `None` (a server that is older than WI-149) leaves the environment as it is.
    /// `Some` of an empty map clears it. An older runner ignores the field.
    SyncConfig {
        id: RequestId,
        layers: Vec<LayerFile>,
        secrets: RunnerSecrets,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        env: Option<BTreeMap<String, String>>,
    },
    /// Replace the dotfiles of the workspace (design-v11 section 4). Response: `ack`.
    ///
    /// `files` is the full effective set: the instance files and the workspace files after the
    /// merge, with no `unset` entry. The runner writes the files under `$HOME` (mode 0600 under
    /// `.ssh/`, 0644 else) and removes the files that it wrote earlier and that the list does
    /// not have. It never touches other files. A server sends it after `sync_config`. An older
    /// runner answers `error` with the code `unsupported`.
    SyncDotfiles {
        id: RequestId,
        files: Vec<crate::dotfiles::DotfileEntry>,
    },
    /// List the models that pi offers in `cwd`, with the thinking levels of each model. The
    /// runner starts a short, separate pi process for this. It never uses a live session.
    /// Response: `models_result`.
    Models { id: RequestId, cwd: String },
    /// List the slash commands that pi offers in `cwd` (`get_commands`). The runner uses a
    /// short, separate pi process, like for `models`. Response: `commands_result`.
    Commands { id: RequestId, cwd: String },
    /// Describe the pi extensions and packages that a pi session in `cwd` loads (WI-059). The
    /// runner runs the SDK introspection script and caches the answer for each `cwd`.
    /// Response: `extensions_result`. A runner that does not know this request answers `error`
    /// with the code `unsupported`.
    Extensions { id: RequestId, cwd: String },
    /// Read the HTML export of a session (`<ws>/.perry/exports/<session>.html`, at most 8 MiB).
    /// Response: `export_result`, or `error` with the code `not_found`.
    ReadExport {
        id: RequestId,
        session_id: SessionId,
    },
    /// Restart the idle pi process of a session on the same session file, so that pi reads the
    /// layers, the packages and the extensions again. Response: `ack`, or `error` with the
    /// code `busy` when the agent runs, compacts or waits for a dialog answer.
    ReloadSession {
        id: RequestId,
        session_id: SessionId,
    },
    /// Make a new pi session from a user message of an existing pi session file (WI-064). The
    /// runner starts pi on `parent_pi_session_file`, sends the pi `fork` command for
    /// `entry_id`, and keeps the process as the process of the new session. It does not change
    /// the parent file. Response: `session_forked`, or `error` with the code `fork_cancelled`
    /// (an extension cancelled the fork), `invalid_input` (pi does not accept the entry) or
    /// `not_found` (the parent file is missing). A runner that does not know this request
    /// answers `error` with the code `unsupported`.
    ForkSession {
        id: RequestId,
        session_id: SessionId,
        /// Working directory of the new session.
        cwd: String,
        parent_pi_session_file: String,
        entry_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        env: BTreeMap<String, String>,
    },
    /// Read the JSON Schema files of the installed pi package (`pi_schemas`). The runner reads
    /// files only and starts no pi process. Response: `pi_schemas_result`. A runner that does
    /// not know this request answers `error` with the code `unsupported`.
    PiSchemas { id: RequestId },
    /// Ask a model endpoint for its model ids (`GET <base_url>/models`, WI-139). The runner
    /// does the request, because the workspace container can reach hosts that the browser
    /// cannot. It follows no redirect, uses no proxy, waits 10 seconds at most and reads
    /// 1 MiB at most. `api_key` is sent as a bearer token only when it is set. Response:
    /// `list_provider_models_result`. A runner that does not know this request answers
    /// `error` with the code `unsupported`. A failed request answers `error` with the code
    /// `provider_models_failed`.
    ListProviderModels {
        id: RequestId,
        base_url: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        api_key: Option<ApiKey>,
    },
    /// Replace the SSH keys of the workspace agent (WI-164, design-v11 section 3.2). `keys` are
    /// the instance and workspace keys, merged by name (the workspace key wins). The runner
    /// keeps the keys in memory and in files of a private directory, and loads the keys without
    /// a passphrase into the ssh-agent of the workspace. A key that was loaded and is still in
    /// the list stays as it is (an unlock stays). `unlock_ttl_secs` is the time that an
    /// unlocked key stays in an agent. Response: `ack`. An old runner answers `error` with the
    /// code `unsupported`.
    SetSshKeys {
        id: RequestId,
        keys: Vec<RunnerSshKey>,
        unlock_ttl_secs: u64,
    },
    /// Replace the user keys of a private session (WI-164). The server sends it only for a
    /// private session, and only the keys of its owner. The session then has its own agent with
    /// the workspace keys and these keys. An empty list removes the agent of the session: the
    /// runner stops it and deletes its files, and the processes of the session use the workspace
    /// agent after their next start. Response: `ack`.
    SetSessionSshKeys {
        id: RequestId,
        session_id: SessionId,
        keys: Vec<RunnerSshKey>,
    },
    /// Response: `pong`.
    Ping { id: RequestId },
    /// Make the home runner sync a snapshot of a session to an executor, so that the server can
    /// open a terminal there (design-v6 section 6.2). The runner makes a snapshot, sends it
    /// with a sync-only `exec_start` (see the module docs) and answers when the executor has
    /// applied it. Response: `ack`, or `error` with the code of the failure.
    ExecutorSync {
        id: RequestId,
        session_id: SessionId,
        executor_id: ExecutorId,
    },
    /// Not a response. The exec was refused or failed in the server (see the module docs).
    /// It is the last message of the `exec_id`.
    ExecFailed {
        exec_id: String,
        /// `executor_lost`, `bundle_incomplete`, `cancelled` or `internal`.
        code: String,
        message: String,
    },
    /// Not a response. Output of a command. `seq` is the byte offset of the first byte of
    /// `data` in the combined stdout and stderr stream. `data` is base64.
    ExecOutput {
        exec_id: String,
        seq: u64,
        data: String,
    },
    /// Not a response. The end of an exec. `exec_result_chunk` messages follow when
    /// `result_chunks` is set.
    ExecExit {
        exec_id: String,
        /// The exit status of the command. `null` after a signal, a timeout or a cancel, when
        /// there was no command, and when `error` is set.
        #[serde(default)]
        code: Option<i32>,
        duration_ms: u64,
        /// `true` when the executor checked out the snapshot.
        #[serde(default)]
        snapshot_applied: bool,
        /// The commit of the changed tracked files (a child of the snapshot).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        result_commit: Option<String>,
        /// The number of `exec_result_chunk` messages that follow.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        result_chunks: Option<u32>,
        /// `timeout`, `cancelled` or another text of the executor.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    /// Not a response. One chunk of the result bundle (base64, at most
    /// [`crate::executor::CHUNK_SIZE`] decoded bytes). `index` counts from 0.
    ExecResultChunk {
        exec_id: String,
        index: u32,
        data: String,
    },
    /// Start a shell on a PTY in `cwd`. The runner keeps the output. Response: `ack`.
    /// The `session_id` ties the terminal to a session: `remove_session` ends it.
    TerminalOpen {
        id: RequestId,
        terminal_id: TerminalId,
        session_id: SessionId,
        cwd: String,
        cols: u16,
        rows: u16,
        /// The title, the creator and the creation time that the server gave. The runner keeps
        /// them for `terminal_list`. An older server omits them.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        created_by: Option<UserId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        created_at: Option<Timestamp>,
    },
    /// List the terminals that the runner holds. Response: `terminal_list_result`. The server
    /// uses it to rebuild its registry after a server restart.
    TerminalList { id: RequestId },
    /// Write bytes to the PTY. `data` is base64 text. There is no response (an unknown
    /// terminal is ignored).
    TerminalInput {
        terminal_id: TerminalId,
        data: String,
    },
    /// Set the PTY size. There is no response. The runner ignores sizes outside the limits.
    TerminalResize {
        terminal_id: TerminalId,
        cols: u16,
        rows: u16,
    },
    /// End a terminal: stop the shell. Response: `ack`. An unknown terminal is not an error.
    TerminalClose {
        id: RequestId,
        terminal_id: TerminalId,
    },
    /// Watch a terminal on this connection and get its replay. Response: `terminal_replay`
    /// (or `error` with the code `unknown_terminal`).
    ///
    /// The first subscribe of a connection also starts the live `terminal_output` messages.
    /// A later subscribe only asks for a new replay. The live messages continue without a
    /// break, so the receiver uses the offsets to skip the bytes that the replay holds. After
    /// each replay the runner sends `SIGWINCH` to the shell.
    TerminalSubscribe {
        id: RequestId,
        terminal_id: TerminalId,
    },
    /// Stop the live output of a terminal on this connection. Response: `ack`.
    TerminalUnsubscribe {
        id: RequestId,
        terminal_id: TerminalId,
    },
    /// The answer to a runner request ([`RunnerToServer::Request`]). `rid` is the `rid` of
    /// the request. A result of `error` means that the server refused or failed the request.
    Response { rid: String, result: RunnerResponse },
}

/// Message from runner to server.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RunnerToServer {
    HelloAck {
        runner_version: String,
        protocol: u32,
        /// An opaque ID of this runner process. It stays the same while the process runs, and
        /// it changes after a restart. The server uses it to see that terminals are gone. A
        /// missing value means "unknown".
        #[serde(default, skip_serializing_if = "Option::is_none")]
        boot_id: Option<String>,
        /// The build id of the runner (`<version>+<git sha>[.dirty]`). A missing value means
        /// "unknown" (an old runner).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        build: Option<String>,
    },
    /// A request finished and has no data to return.
    Ack {
        id: RequestId,
    },
    SessionStarted {
        id: RequestId,
        session_id: SessionId,
        pi_session_id: Option<String>,
        pi_session_file: Option<String>,
        /// The epoch of the session event stream (see `session_event`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        epoch: Option<String>,
        /// The newest `seq` of the session at this time (0 for none).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        last_seq: Option<u64>,
        /// For a side chat that the runner forked in this start: the id of the last entry that
        /// came from the parent (the fork point). `None` in all other cases.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        fork_entry_id: Option<String>,
    },
    /// The answer to `fork_session`: the new session. `text` is the text of the message that
    /// the session was forked from.
    SessionForked {
        id: RequestId,
        session_id: SessionId,
        pi_session_id: Option<String>,
        pi_session_file: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        epoch: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        last_seq: Option<u64>,
        text: String,
    },
    /// The answer to `import_session` with `commit`.
    SessionImported {
        id: RequestId,
        /// The id in the header of the installed file. It is the id of the thread when no
        /// other session file has it. Else it is a new id.
        pi_session_id: String,
        pi_session_file: String,
    },
    /// The raw pi response to an `rpc` command.
    ///
    /// `epoch` and `last_seq` are the position of the event stream just before the runner
    /// sent the command. Events after `last_seq` can already be in the response.
    RpcResult {
        id: RequestId,
        session_id: SessionId,
        response: Value,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        epoch: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        last_seq: Option<u64>,
        /// The pi queue at `last_seq`. The runner sets it for `get_entries` only.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        queue: Option<QueuedPrompts>,
    },
    /// Not a response. One pi event with its session sequence number.
    ///
    /// `replay_of` is set when the runner sends the event as part of a `resync`.
    /// It holds the `id` of that `resync` request. Live events do not have it.
    ///
    /// `epoch` names the event stream. `seq` is only valid inside one epoch. The runner makes
    /// a new epoch when it creates a session again (a new runner process, or a session that
    /// was removed). A new epoch starts at `seq` 1.
    SessionEvent {
        session_id: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        epoch: Option<String>,
        seq: u64,
        event: Value,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        replay_of: Option<RequestId>,
    },
    /// Not a response. The process state of a session changed.
    SessionState {
        session_id: SessionId,
        status: SessionStatus,
        /// `true` when a pi process is alive for this session.
        process_alive: bool,
        /// Newest `seq` in the ring buffer.
        last_seq: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        epoch: Option<String>,
    },
    /// Not a response. Raw pi `extension_ui_request`.
    UiRequest {
        session_id: SessionId,
        request: Value,
    },
    /// The end of a resync. The runner sent all replayed events first.
    ResyncResult {
        id: RequestId,
        session_id: SessionId,
        status: crate::client_ws::ResyncStatus,
        last_seq: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        epoch: Option<String>,
    },
    GitResult {
        id: RequestId,
        result: GitResult,
    },
    FsResult {
        id: RequestId,
        result: FsResult,
    },
    /// The answer to `models`.
    ModelsResult {
        id: RequestId,
        models: Vec<crate::model::ModelInfo>,
    },
    /// The answer to `commands`.
    CommandsResult {
        id: RequestId,
        commands: Vec<crate::parity::SlashCommand>,
    },
    /// The answer to `extensions`.
    ExtensionsResult {
        id: RequestId,
        info: crate::extensions::ExtensionsInfo,
    },
    /// The answer to `read_export`.
    ExportResult {
        id: RequestId,
        html: String,
    },
    /// The answer to `read_thread_file`: a page in the form of `read_thread`, without `thread`.
    ThreadFileResult {
        id: RequestId,
        page: Value,
    },
    /// The answer to `search_thread_files`. `hits` are newest first. `incomplete` is `true`
    /// when the runner stopped before it had searched all files (its time limit).
    ThreadFilesSearchResult {
        id: RequestId,
        hits: Vec<ThreadFileHit>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        incomplete: bool,
    },
    /// The answer to `read_workspace_files`: a directory, a file page, a binary note or the
    /// hits of a search. The field `kind` of `result` tells which one.
    WorkspaceFilesResult {
        id: RequestId,
        result: Value,
    },
    /// The answer to `pi_schemas`.
    PiSchemasResult {
        id: RequestId,
        /// The version of the installed pi package (from its `package.json`, else `unknown`).
        pi_version: String,
        /// `schemas/settings.schema.json` of the pi package.
        settings: Value,
        /// `schemas/models.schema.json`. It is absent when the package has no such file.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        models: Option<Value>,
    },
    /// The answer to `list_provider_models`: the unique model ids, in the order of the endpoint.
    ListProviderModelsResult {
        id: RequestId,
        model_ids: Vec<String>,
    },
    Error {
        /// Set when the error answers a request.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id: Option<RequestId>,
        code: String,
        message: String,
    },
    Pong {
        id: RequestId,
    },
    /// The answer to `terminal_subscribe`. `data` is the kept output (base64) from `offset`
    /// to the end at this time. When the runner dropped old output, `offset` is after the
    /// next `\n` in the kept bytes.
    TerminalReplay {
        id: RequestId,
        terminal_id: TerminalId,
        offset: u64,
        data: String,
        /// The size at the start of `data`. An older sender omits it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        start_size: Option<crate::terminal::TerminalSize>,
        /// The resizes inside `data`, in order. An older sender omits them.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        resizes: Vec<crate::terminal::TerminalResizeAt>,
    },
    /// The answer to `terminal_list`. The runner forgets an ended terminal, so `exited` is
    /// `false` for each entry.
    TerminalListResult {
        id: RequestId,
        terminals: Vec<Terminal>,
    },
    /// Not a response. Live output. `offset` is the byte offset of the first byte of `data`.
    TerminalOutput {
        terminal_id: TerminalId,
        offset: u64,
        data: String,
    },
    /// Not a response. The PTY size changed. The new size applies before the output byte at
    /// `offset`. It comes in order with `terminal_output`. An older sender never sends it.
    TerminalResized {
        terminal_id: TerminalId,
        offset: u64,
        cols: u16,
        rows: u16,
    },
    /// Not a response. The terminal ended. It is the last message about this terminal.
    TerminalExited {
        terminal_id: TerminalId,
        code: Option<i32>,
        reason: TerminalExitReason,
    },
    /// Not a response. One chunk of the bundle of an exec. It follows the `exec_start` request
    /// with the same `exec_id`. `data` is base64 of at most [`crate::executor::CHUNK_SIZE`]
    /// bytes. `index` counts from 0, with no gap.
    ExecBundleChunk {
        exec_id: String,
        index: u32,
        data: String,
    },
    /// Not a response. Cancel an exec (an abort of pi, or a timeout of the runner). Safe to
    /// repeat. An unknown or ended `exec_id` is ignored.
    ExecCancel {
        exec_id: String,
    },
    /// A request from the runner to the server (design-v2 section 7.2.1). The server answers
    /// with `response` and the same `rid`. `rid` has the prefix `r-`, so it cannot clash with
    /// the numeric ids of the server requests.
    Request {
        rid: String,
        body: RunnerRequest,
    },
}

/// The body of a runner request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RunnerRequest {
    /// Make a delegate session of `parent_session_id` and start it with `task` as its prompt.
    /// Response: `delegate_created`.
    ///
    /// `delegate_key` is `<parent_session_id>/<toolCallId>`. A second request with the same key
    /// returns the same session and does not start it again.
    CreateDelegate {
        delegate_key: String,
        parent_session_id: SessionId,
        task: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
    },
    /// The threads that `session_id` can read with `read_thread` (WI-072, design-v5 section
    /// 7.2). The runner asks at each call of the tool, so the answer is never old.
    /// Response: `readable_threads`.
    ReadableThreads { session_id: SessionId },
    /// The sessions of the workspaces that are linked to the workspace of `session_id`
    /// (WI-143, design-v9 section 4). `workspace` limits the answer to one linked workspace
    /// (id, slug or name). `limit` is for each workspace (default 30, at most 100).
    /// Response: `linked_sessions`.
    LinkedSessions {
        session_id: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        workspace: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limit: Option<u32>,
    },
    /// Read a session of a linked workspace for `read_thread` (WI-146, design-v9 section 9).
    /// The runner asks it for a thread that is not in the readable set of its own workspace.
    /// Response: `linked_thread_page`, or `error` with the code `not_found`, `forbidden`,
    /// `conflict`, `rate_limited`, `unsupported` or `unavailable`.
    ReadLinkedThread {
        session_id: SessionId,
        thread_id: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        before: Option<usize>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limit: Option<usize>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_chars_per_item: Option<usize>,
    },
    /// The search mode of `read_thread` (WI-146). `workspace` is an id, a slug, a name or
    /// `own`. `thread` is an id or `parent`. `limit` is for the hits (default 20, at most 50).
    /// Response: `thread_search`, or `error` with the code `invalid_input`, `not_found`,
    /// `forbidden`, `rate_limited`.
    SearchThreads {
        session_id: SessionId,
        query: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        workspace: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        thread: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limit: Option<u32>,
    },
    /// Read or search the files of a session worktree or of a project checkout, in the own
    /// workspace or in a linked workspace (WI-154, design-v9 section 12.1). Give `thread` (an
    /// id or `parent`) or `project` (an id, or a name; `workspace` narrows a name). `path` is
    /// relative to the root (`""` is the root). `query` searches the files under `path`.
    /// Response: `workspace_files`, or `error` with the code `invalid_input`, `not_found`,
    /// `forbidden`, `conflict`, `rate_limited`, `unsupported` or `unavailable`.
    ReadWorkspaceFiles {
        session_id: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        thread: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        project: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        workspace: Option<String>,
        path: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        offset: Option<usize>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limit: Option<usize>,
    },
    /// Send a message from `session_id` to `target_session_id` in a linked workspace (WI-143,
    /// design-v9 section 5). Response: `message_delivered`, or `error` with the code
    /// `not_found`, `invalid_input`, `forbidden`, `conflict` or `rate_limited`.
    ///
    /// WI-155 (design-v9 section 12.2): without `target_session_id`, the request starts a new
    /// top-level session in `project` and sends `text` as its first prompt. `project` is an id,
    /// or a name with `workspace`. `title` is the title of the new session. An older server
    /// cannot decode a request without `target_session_id`.
    MessageSession {
        session_id: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target_session_id: Option<SessionId>,
        text: String,
        #[serde(default)]
        mode: MessageMode,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        project: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        workspace: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
    },
    /// An action of an agent tool: `perry_session`, `perry_config` or `perry_schedule` (WI-158,
    /// design-v10 section 6). The runner adds `session_id` from the token. The server decides
    /// the user, the level, the confirmation and the record. `action` is the name of a row of
    /// the level table of the server. `args` is the JSON of the tool call, without the fields
    /// that `tool` and `action` hold.
    ///
    /// The answer can take 10 minutes, because a confirmation waits for the user. Response:
    /// `agent_action_result`, or `error` with the code `forbidden` (a level or a right
    /// refuses), `denied`, `timeout` or `cancelled` (the confirmation), `invalid_input`,
    /// `not_found`, `conflict`, `unsupported` or `internal`. An older server cannot decode it
    /// and does not answer.
    AgentAction {
        session_id: SessionId,
        tool: String,
        action: String,
        #[serde(default)]
        args: Value,
    },
    /// Ask for the passphrase of a locked SSH key (WI-164, design-v11 section 3.3). The helper
    /// that ssh starts as `SSH_ASKPASS` asks the runner, and the runner sends this request.
    /// `key_id` is the `id` of a [`RunnerSshKey`]. `retry` is `true` for the second try after a
    /// wrong passphrase. The server finds the user of the session (design-v10 section 3), checks
    /// that this session can use the key, shows a password dialog and waits for the answer, at
    /// most 5 minutes. A key of the scope `user` needs a private session of its owner.
    /// Response: `ssh_unlock_answer`, or `error` with the code `forbidden`, `denied` (the user
    /// cancelled), `timeout`, `cancelled`, `not_found` or `unavailable`. An older server cannot
    /// decode it and does not answer.
    SshUnlock {
        session_id: SessionId,
        key_id: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        retry: bool,
    },
    /// Start a self-update of the Perry stack for `session_id` (WI-114, design v8 section 7).
    /// The session must belong to an instance admin. Response: `update_started`, or `error`
    /// with the code `forbidden`, `conflict`, `invalid_request` or `unavailable`.
    StartUpdate { session_id: SessionId, tag: String },
    /// Copy images from the Docker of the workspace of `session_id` into the Docker of the host
    /// (WI-172). The session must belong to an instance admin. The archive does not go through
    /// the link: the server reads it from the workspace container with a Docker exec. The
    /// request waits for the end of the copy, which can take minutes. Response: `images_loaded`,
    /// or `error` with the code `forbidden`, `invalid_request`, `not_found`, `unavailable`,
    /// `no_space` or `failed`. An older server cannot decode it and does not answer.
    LoadImages {
        session_id: SessionId,
        images: Vec<String>,
    },
    /// The executors that the workspace of `session_id` can use (design-v6 section 6.2). The
    /// answer has no revoked executors, and shows offline ones. Response: `executors`.
    ListExecutors { session_id: SessionId },
    /// Choose the executor for a target before the runner builds the bundle (see the module
    /// docs, "Targets and the bundle base"). Response: `executor`, or `error` with the code
    /// `no_match`, `offline`, `forbidden` or `invalid_input`.
    ResolveExecutor {
        session_id: SessionId,
        /// `id:<executor id>`, a label selector or an executor name.
        target: String,
    },
    /// Start a command, or a sync only, on an executor. `bundle_chunks` `exec_bundle_chunk`
    /// messages follow the request. See the module docs. Response: `exec_accepted`, or `error`
    /// with the code `no_match`, `offline`, `forbidden` or `invalid_input`.
    ExecStart {
        session_id: SessionId,
        /// Chosen by the runner. It names the exec in all later messages.
        exec_id: String,
        /// `id:<executor id>`, a label selector or an executor name (see the module docs).
        target: String,
        /// The snapshot commit to check out.
        snapshot: String,
        /// The snapshot that the executor acknowledged before, which the bundle builds on.
        /// For information only: the executor needs only the bundle.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        base: Option<String>,
        /// The number of `exec_bundle_chunk` messages that follow.
        bundle_chunks: u32,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        forced_files: Vec<crate::executor::ForcedFile>,
        /// The shell command line. `null` means a sync only.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        command: Option<String>,
        /// Seconds. 0 means the default. The maximum is [`crate::executor::MAX_TIMEOUT_SECS`].
        timeout_s: u32,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        sync_back: bool,
    },
}

/// The result of a runner request.
// Boxing would make the public API harder to use. The messages are short lived.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RunnerResponse {
    DelegateCreated {
        session_id: SessionId,
    },
    ReadableThreads {
        threads: Vec<ThreadInfo>,
    },
    /// The answer to `linked_sessions`.
    LinkedSessions {
        workspaces: Vec<LinkedWorkspaceSessions>,
    },
    /// The answer to `read_linked_thread`: the page, with `thread` (and its workspace) set.
    LinkedThreadPage {
        page: Value,
    },
    /// The answer to `read_workspace_files`: the result of the runner of the files, with the
    /// workspace and the root name added by the server.
    WorkspaceFiles {
        result: Value,
    },
    /// The answer to `search_threads`: the hits, newest first, and a note for each workspace
    /// that the search did not cover completely.
    ThreadSearch {
        hits: Vec<ThreadSearchHit>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        notes: Vec<SearchNote>,
    },
    /// The answer to `message_session`: pi has the message. `status` is the status of the target
    /// before the message.
    ///
    /// `session` is the new session of a start (WI-155). It is absent for a normal message.
    MessageDelivered {
        status: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session: Option<SessionId>,
    },
    /// The answer to `agent_action` (WI-158): the result of the tool action.
    AgentActionResult {
        result: Value,
    },
    /// The answer to `ssh_unlock` (WI-164): the passphrase that the user typed. It is only for
    /// the runner. The runner checks it with `ssh-add`, and never writes it to a file or a log.
    SshUnlockAnswer {
        passphrase: ApiKey,
    },
    /// The answer to `start_update`: the id of the update.
    UpdateStarted {
        update_id: String,
    },
    /// The answer to `load_images`: the images that are now in the Docker of the host.
    ImagesLoaded {
        images: Vec<crate::rest::LoadedImageInfo>,
    },
    /// The answer to `list_executors`.
    Executors {
        executors: Vec<crate::executor::ExecutorInfo>,
    },
    /// The answer to `resolve_executor`: the chosen executor.
    Executor {
        executor: crate::executor::ExecutorInfo,
    },
    /// The answer to `exec_start`: the server accepted the exec and chose this executor. The
    /// command runs on. Output and exit come as `exec_output` and `exec_exit`.
    ExecAccepted {
        executor: crate::executor::ExecutorInfo,
    },
    Error {
        code: String,
        message: String,
    },
}

/// An operation on a chat directory `<ws_root>/chats/<slug>/`. Both operations are idempotent.
///
/// A `slug` has 1 to 64 characters of `a-z`, `0-9` and `-`, and starts with a letter or a
/// digit. The runner rejects any other value with the code `invalid_slug`: a slug never
/// contains a path separator or a dot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum ChatDirOp {
    /// Make the empty directory (and `<ws_root>/chats/` when it is missing).
    Create { slug: String },
    /// Remove the directory and all that it holds. A missing directory is a success.
    Remove { slug: String },
}

/// An operation on an uploaded file (WI-071). The runner keeps the files in
/// `<ws_root>/.perry/attachments/<attachment_id>/<name>`, outside all worktrees.
///
/// The server sends a file in chunks. The first chunk has `offset` 0. Each next chunk has the
/// offset where the last one ended; else the runner answers `bad_offset`. The runner writes
/// to a temporary file and moves it to `name` when it gets the chunk with `last` set. The
/// runner rejects a name with a path separator or a control character (`invalid_name`) and an
/// id that is not a UUID (`invalid_id`). It never takes a path from the server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum AttachmentOp {
    Put {
        attachment_id: String,
        name: String,
        offset: u64,
        /// The bytes of this chunk, in base64.
        data: String,
        last: bool,
    },
    /// Remove the directory of the file. A missing directory is a success.
    Remove { attachment_id: String },
}

/// The file of an import that a `put` writes. The server never sends a path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ImportFile {
    /// The pi session file of the thread.
    Session,
    /// An attachment of the thread. `name` is one file name (the attachment name rules).
    Attachment { name: String },
}

/// An operation of a session import (WI-129). An import has an `import_id` (a UUID that the
/// server makes). The runner keeps the staged files of an import in
/// `<ws_root>/.perry/imports/<import_id>/`. It never takes a path from the server.
///
/// `put` sends a file in chunks. The first chunk has `offset` 0. Each next chunk has the offset
/// where the last one ended; else the runner answers `bad_offset`. A file is complete when the
/// chunk with `last` is in. A file cannot be sent two times (`exists`).
///
/// `commit` installs the staged files: it rewrites the session file for `cwd`, replaces the
/// references to attachments, moves the attachments to
/// `<ws_root>/.perry/attachments/<import_id>/` and publishes the session file in the session
/// directory. It never overwrites a file. Response: `session_imported`.
///
/// `abort` removes the staged files of the import, the installed attachments and (when
/// `pi_session_file` is set) the installed session file. It is safe to repeat.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum ImportOp {
    Put {
        import_id: String,
        file: ImportFile,
        offset: u64,
        /// The bytes of this chunk, in base64.
        data: String,
        last: bool,
        /// The largest size of the session file, in bytes. The server sets it on each chunk
        /// of a session file when its import limit is above the default. Without it, the
        /// runner uses the default limit (256 MiB). An older runner ignores it. It has no
        /// effect on an attachment.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_session_bytes: Option<u64>,
    },
    Commit {
        import_id: String,
        /// The working directory of the new session. The runner writes it to the header.
        cwd: String,
        /// The installed session file of the parent of a side chat or a fork (WI-130). The
        /// runner writes it as `parentSession` of the header. Without it, the runner removes
        /// `parentSession`. It must be a file in the session directory of the runner.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        parent_session_file: Option<String>,
    },
    /// Like `Commit`, and a reference in the file can name an attachment of an earlier import
    /// (WI-133). `linked` maps the thread key of such a reference to the import id that the
    /// runner staged for that thread. The runner replaces the reference with the installed
    /// path of the attachment of that import, and it never copies the file. A reference with
    /// another key names an attachment of this import, as for `Commit`.
    ///
    /// This is a new operation (and not a new field of `Commit`): a runner that is too old
    /// refuses it with `unsupported`, so it never writes a wrong path.
    CommitLinked {
        import_id: String,
        cwd: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        parent_session_file: Option<String>,
        linked: std::collections::BTreeMap<String, String>,
    },
    Abort {
        import_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pi_session_file: Option<String>,
    },
    /// Replace mode (WI-153). Read only. Compare the session file `pi_session_file` that is
    /// installed now with the staged file of `import_id`. Answer `ack` when the session is
    /// unchanged: each entry of the installed file, except a `compaction` entry, has an entry
    /// with the same `id` and the same `type` in the staged file. Else the runner answers the
    /// error `changed`. A file that does not exist is the error `not_found`.
    ///
    /// This is a new operation: a runner that is too old refuses it with `unsupported`, so the
    /// server changes nothing.
    CheckUnchanged {
        import_id: String,
        pi_session_file: String,
    },
    /// Replace mode (WI-153). Like `Commit`, but the staged file takes the place of the
    /// installed file `pi_session_file`, in one atomic step. The file keeps its name and its
    /// pi session id. The runner checks "unchanged" again before the step (the error
    /// `changed`). The old attachments stay, because other sessions can name them. Response:
    /// `session_imported` with the same id and file name as before.
    Replace {
        import_id: String,
        cwd: String,
        pi_session_file: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        parent_session_file: Option<String>,
        #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
        linked: std::collections::BTreeMap<String, String>,
    },
}

/// A git operation for the runner. The `op` field selects the operation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum GitOp {
    Clone {
        url: String,
        path: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        branch: Option<String>,
    },
    Init {
        path: String,
        default_branch: String,
    },
    WorktreeAdd {
        repo_path: String,
        worktree_path: String,
        branch: String,
        base_branch: String,
    },
    /// Make the worktree of an archived session again at `worktree_path`. Use the branch if
    /// it exists. Else make it at `base_commit`, or at the tip of `base_branch` when there
    /// is no usable `base_commit`. Safe to repeat.
    WorktreeRestore {
        repo_path: String,
        worktree_path: String,
        branch: String,
        base_branch: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        base_commit: Option<String>,
    },
    /// The runner keeps the branch if it has commits that are not in the base branch.
    WorktreeRemove {
        repo_path: String,
        worktree_path: String,
        branch: String,
        base_branch: String,
    },
    Status {
        worktree_path: String,
        base_branch: String,
    },
    /// Make a worktree and a new branch at the commit of HEAD in the worktree `from_worktree`
    /// (WI-064: a fork from a message). Uncommitted changes do not go with it. Result:
    /// `worktree_add` with the commit.
    WorktreeFork {
        repo_path: String,
        worktree_path: String,
        branch: String,
        from_worktree_path: String,
    },
    /// Make an empty first commit if HEAD of the repository has no commit.
    InitialCommit { repo_path: String },
    /// Check out `branch` in the project checkout at `repo_path`. A branch that only
    /// `origin` has is fetched and tracked. The runner refuses a dirty tree and a branch
    /// of another worktree.
    Checkout { repo_path: String, branch: String },
    /// List the local and remote-tracking branches of the repository (no fetch). `query` keeps
    /// the names that contain the text. The answer has at most `limit` entries.
    ListBranches {
        repo_path: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query: Option<String>,
        limit: u32,
    },
}

/// A file system operation inside a session `cwd`. Paths are relative to the `cwd`.
///
/// The runner rejects absolute paths, `..` components, `.git` components and every path whose
/// resolved target (with all symlinks) is not under the canonical `cwd`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum FsOp {
    /// List a directory (at most 5000 entries). An empty path is the `cwd`.
    List { path: String },
    /// Read a file (at most 1 MiB).
    Read { path: String },
    /// Changed files against `HEAD`, with the untracked files.
    Changes,
    /// Unified diff of one file against `HEAD` (at most 1 MiB).
    Diff { path: String },
}

/// Result of a file system operation. The `op` field names the operation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum FsResult {
    List {
        items: Vec<crate::rest::FileEntry>,
        truncated: bool,
    },
    Read {
        content: crate::rest::FileContent,
    },
    Changes {
        items: Vec<crate::rest::FileChange>,
    },
    Diff {
        diff: crate::rest::FileDiff,
    },
}

/// Result of a git operation. The `op` field names the operation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum GitResult {
    Clone {
        default_branch: String,
    },
    Init,
    /// `base_commit` is the commit that the new branch starts at (missing: an older runner).
    WorktreeAdd {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        base_commit: Option<String>,
    },
    WorktreeRestore {
        restored_from: RestoredFrom,
    },
    WorktreeRemove {
        branch_kept: bool,
    },
    Status {
        status: WorktreeStatus,
    },
    /// `created` is `false` if HEAD already had a commit.
    InitialCommit {
        created: bool,
    },
    /// `commit` is the commit at HEAD after the checkout.
    Checkout {
        commit: String,
    },
    Branches {
        items: Vec<crate::rest::BranchItem>,
    },
}

/// Git state of a worktree (design section 11).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeStatus {
    pub branch: String,
    pub ahead: u32,
    pub behind: u32,
    /// Number of files with uncommitted changes.
    pub changed_files: u32,
}

/// One file of a config layer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LayerFile {
    pub scope: ConfigScope,
    /// Path relative to the layer root.
    pub path: String,
    /// File content. `None` deletes the file.
    pub content: Option<String>,
}

/// The secrets that the runner needs. The server merges the global and the workspace secrets.
///
/// `Debug` does not show the values.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunnerSecrets {
    /// Provider name to API key. The runner writes them to `auth.json`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub provider_keys: BTreeMap<String, String>,
    /// Credentials for git over HTTPS.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub git_credentials: Vec<GitCredential>,
}

impl std::fmt::Debug for RunnerSecrets {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RunnerSecrets")
            .field(
                "provider_keys",
                &self.provider_keys.keys().collect::<Vec<_>>(),
            )
            .field(
                "git_credentials",
                &self
                    .git_credentials
                    .iter()
                    .map(|c| &c.host)
                    .collect::<Vec<_>>(),
            )
            .finish()
    }
}

/// An SSH key for the agents of the runner (WI-164).
///
/// `private_key` is the key in OpenSSH format. It stays encrypted when `has_passphrase` is
/// `true`. `Debug` does not show it.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunnerSshKey {
    /// The id of the key row of the server. The unlock request names the key with it.
    pub id: String,
    /// `global`, `workspace` or `user`.
    pub scope: SecretScope,
    pub name: String,
    pub public_key: String,
    pub fingerprint: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub has_passphrase: bool,
    pub private_key: ApiKey,
}

impl std::fmt::Debug for RunnerSshKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RunnerSshKey")
            .field("id", &self.id)
            .field("scope", &self.scope)
            .field("name", &self.name)
            .field("fingerprint", &self.fingerprint)
            .field("has_passphrase", &self.has_passphrase)
            .finish_non_exhaustive()
    }
}

/// A git credential for one host (HTTPS).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitCredential {
    pub host: String,
    pub username: String,
    pub password: String,
}

impl std::fmt::Debug for GitCredential {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GitCredential")
            .field("host", &self.host)
            .finish_non_exhaustive()
    }
}
