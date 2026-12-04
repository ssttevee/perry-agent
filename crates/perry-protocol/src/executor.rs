//! Executor protocol: the WebSocket from an executor to the server (design-v6 sections 4 and 6).
//!
//! An *executor* is a machine that runs commands for sessions. Its program is `perry-executor`.
//! The UI calls executors "Runners". The *home runner* is the workspace runner that runs pi.
//!
//! # Wire format
//!
//! The executor opens `GET /executor/connect`. Each message is one JSON text frame with a
//! `type` field, like the runner protocol. The enums are [`ServerToExecutor`] and
//! [`ExecutorToServer`]. Binary data (bundles, output, forced files, terminal bytes) is
//! base64 text (standard alphabet, with padding). The `nonce`, `signature` and `public_key`
//! fields are base64 text too.
//!
//! Each request of the server has an `id` ([`RequestId`]). The server makes it unique for the
//! connection. The executor echoes it in the answer. Exec ids are server ids of this kind.
//!
//! # Handshake and liveness
//!
//! 1. The server sends `challenge {nonce}`. The nonce is 32 random bytes.
//! 2. The executor sends `hello`. `signature` is the ed25519 signature of
//!    [`signing_payload`]`(nonce, executor_id)`. The server checks it with the stored key.
//! 3. The server answers `hello_ack`, or closes the socket. The server closes the socket with a
//!    WebSocket close frame when the key is wrong, the executor is revoked, or `protocol` is
//!    not in the range [`EXECUTOR_PROTOCOL_MIN`] to [`EXECUTOR_PROTOCOL_VERSION`]. `hello_ack`
//!    carries the `protocol` of the server. The executor closes the connection when that
//!    number is not in the same range. A `hello_ack` without `protocol` means version 1.
//! 4. The server sends `ping` every [`PING_INTERVAL_SECS`] seconds. The executor answers
//!    `pong`. The server marks the executor offline after [`OFFLINE_AFTER_SECS`] seconds
//!    without any message, and closes the socket.
//!
//! A second connection of the same executor replaces the first one. The server closes the old
//! socket, and it fails the execs and the terminals of the old connection (see "Lost
//! connections").
//!
//! # Execs (remote commands)
//!
//! An exec is the unit of work of one `exec_start`. It sends the code of a session to the
//! executor and can run a command. All execs of one (workspace, session) use the same
//! checkout. The executor runs them one at a time for each checkout, in the order of
//! arrival. This is the lock that keeps two syncs from changing one checkout together.
//!
//! 1. Server: `exec_start {id, ...}`, then `bundle_chunk {id, index, data}` for `index` 0 to
//!    `bundle_chunks - 1`, in order. `snapshot` is the commit to check out. The decoded size of
//!    a chunk is at most [`CHUNK_SIZE`] bytes. The bundle is the concatenation of the decoded
//!    chunks. `bundle_chunks` can be 0 when the executor already has the snapshot commit.
//! 2. The executor applies the bundle, checks out `snapshot`, and writes `forced_files`
//!    (mode `0600`). Then, when `command` is set, it runs the command and streams
//!    `exec_output {id, seq, data}`. `seq` is the byte offset of the first byte of `data`
//!    in one combined stream of stdout and stderr, in the order of arrival. The first offset is 0.
//! 3. When the command ends (or the exec fails), the executor sends exactly one
//!    `exec_exit {id, ...}`.
//!    - `snapshot_applied` is `true` when the executor checked out the snapshot. It is the
//!      acknowledgement of the snapshot, also when the command fails. The home runner uses
//!      it as the base of the next incremental bundle for this (session, executor).
//!    - `code` is the exit status of the command. It is `null` after a signal, a timeout or a
//!      cancel, when there was no command, and when `error` is set.
//!    - `error` is set when the exec failed (bad bundle, a failed git command, a spawn
//!      error, a timeout, a cancel). A timeout has the text `timeout`. A cancel has the text
//!      `cancelled`. A failed exec has `snapshot_applied: false` unless the snapshot was
//!      checked out before the failure.
//!    - With `sync_back` and a command that ran, the executor makes a commit of its changes (changed,
//!      deleted and new files that git does not ignore) as a child of `snapshot`. It sets `result_commit` and `result_bundle_chunks`
//!      in the `exec_exit`, and sends `result_chunk {id, index, data}` for each chunk right
//!      after it. The result bundle contains `result_commit` and has `snapshot` as its
//!      prerequisite. When the command did not change such files, both fields are missing.
//!      A cancel or a timeout gives no result bundle.
//! 4. The exec is *complete* when `exec_exit` is sent and, if `result_bundle_chunks` is set,
//!    when all result chunks are sent. Until then the executor keeps the exec open for its
//!    checkout lock. `exec_cancel` after the `exec_exit` has no effect: the executor still sends
//!    the result chunks. If the connection closes before the last result chunk, the result is
//!    lost: the server ends the exec with `ExecFailed` (code `executor_lost`) to the home
//!    runner, also when the runner already got the `exec_exit`. The runner then treats the
//!    result as not received. The snapshot stays acknowledged.
//! 5. `exec_cancel {id}` stops a running exec: the executor kills the process group, then sends
//!    the `exec_exit` with `error: "cancelled"`. A cancel of an unknown or complete exec is
//!    ignored. The timeout (`timeout_s`, 0 means [`DEFAULT_TIMEOUT_SECS`]) ends an exec in the
//!    same way, with `error: "timeout"`.
//!
//! A *sync only* exec has `command: null`, no forced files and `sync_back: false`. The
//! executor applies the bundle and answers `exec_exit` with `snapshot_applied: true` and no
//! output. The server uses it for terminals (see the runner protocol, "Terminals on
//! executors").
//!
//! # Terminals on an executor
//!
//! The terminal messages reuse the shapes of the runner protocol, with the same fields and the
//! same answers (see [`crate::runner`] and [`crate::terminal`]). The differences are:
//!
//! - `terminal_open` has no `cwd`. It has `workspace_id` and `session_id`, and the executor
//!   opens the PTY in the checkout of that pair. The checkout must exist (an exec synced it).
//!   The executor answers `error` with the code `no_checkout` when it does not.
//! - The `id` of a request is a [`RequestId`]. The `terminal_id` comes from the server.
//!
//! The executor keeps the output of a terminal and answers `terminal_subscribe` with
//! `terminal_replay`, like a runner.
//!
//! A terminal lives only as long as the connection of the executor. There is no recovery:
//!
//! - When the executor loses the connection to the server, it kills all its terminals (and
//!   its running execs). It keeps the checkouts.
//! - When the server sees the connection close (also when a second connection replaces it,
//!   or an admin revokes the executor), it ends each terminal of the executor at once. It sends
//!   `terminal_exited` to the watchers with the reason `executor_lost`
//!   ([`crate::model::TerminalExitReason::ExecutorLost`]) and `code` `null`.
//! - The server does not send `terminal_list` to an executor. The executor answers it with an
//!   empty `terminal_list_result`. The message exists for symmetry with the runner protocol.
//!
//! # Checkout clean-up
//!
//! `checkout_remove {id, workspace_id, session_id}` makes the executor remove the checkout and
//! stop the terminals of that pair. The executor answers `ack`. A missing checkout is a
//! success. The server sends it to each executor that ran an exec for the session, when the
//! session is archived or deleted.
//!
//! # Lost connections
//!
//! - The executor connection closes: the server ends every incomplete exec of that executor
//!   with `ExecFailed` (code `executor_lost`) to its home runner, and ends the terminals as
//!   above. A `sync_back` result that did not arrive in full is not a success.
//! - The executor loses the server: it kills its running processes, terminals and execs, and
//!   keeps the checkouts. It connects again with backoff.
//! - The home runner connection closes: the server sends `exec_cancel` for each exec of it.
//! - Messages for a complete exec, or for an unknown exec, are ignored.
//!
//! # Signing
//!
//! [`signing_payload`] builds the bytes that the executor signs. Build the payload the same way
//! on both sides. This crate does not sign: the server and the executor use `ed25519-dalek`.

use crate::Timestamp;
use crate::ids::*;
use crate::model::TerminalExitReason;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Version of the executor protocol. The executor sends it in `hello`, and the server sends
/// it in `hello_ack`. It is the newest version that this build speaks.
///
/// # The two-step rule
///
/// The server and the executors do not update at the same time. So each side accepts all
/// versions from [`EXECUTOR_PROTOCOL_MIN`] to [`EXECUTOR_PROTOCOL_VERSION`] of its own build.
/// To make a change that is not compatible, use two releases:
///
/// 1. Release A raises [`EXECUTOR_PROTOCOL_VERSION`] and keeps [`EXECUTOR_PROTOCOL_MIN`].
///    Release A understands the old and the new format. It sends a format that the peer
///    understands (the old format when the peer reports the old version).
/// 2. After all servers and executors run release A or newer, release B raises
///    [`EXECUTOR_PROTOCOL_MIN`] and removes the old format.
///
/// A peer that is too old for the range of the other side is refused with a close frame.
/// Never raise [`EXECUTOR_PROTOCOL_MIN`] in the same release that raises the version.
pub const EXECUTOR_PROTOCOL_VERSION: u32 = 1;

/// The oldest version of the executor protocol that this build still accepts.
pub const EXECUTOR_PROTOCOL_MIN: u32 = 1;

/// Is `version` in the range from [`EXECUTOR_PROTOCOL_MIN`] to [`EXECUTOR_PROTOCOL_VERSION`]?
pub fn protocol_supported(version: u32) -> bool {
    (EXECUTOR_PROTOCOL_MIN..=EXECUTOR_PROTOCOL_VERSION).contains(&version)
}

/// Most decoded bytes of the data of one `bundle_chunk`, `result_chunk`, `exec_bundle_chunk` or
/// `exec_result_chunk` message (512 KiB).
pub const CHUNK_SIZE: usize = 512 * 1024;

/// Most bytes of all forced files of one exec together, decoded (10 MiB). The home runner
/// fails the call with a clear error above this.
pub const MAX_FORCED_FILES_BYTES: usize = 10 * 1024 * 1024;

/// Most bytes of a first bundle that the home runner sends (1 GiB). The protocol itself has no
/// limit.
pub const MAX_FIRST_BUNDLE_BYTES: u64 = 1024 * 1024 * 1024;

/// The timeout in seconds when a call gives none (also for `timeout_s` 0).
pub const DEFAULT_TIMEOUT_SECS: u32 = 600;

/// The largest timeout of a call, in seconds.
pub const MAX_TIMEOUT_SECS: u32 = 7200;

/// Seconds between two pings of the server.
pub const PING_INTERVAL_SECS: u64 = 20;

/// Seconds without a message after which the server marks an executor offline.
pub const OFFLINE_AFTER_SECS: u64 = 60;

/// Bytes of the nonce in `challenge` (decoded).
pub const NONCE_BYTES: usize = 32;

/// The fixed prefix of the signing payload.
pub const SIGNING_DOMAIN: &[u8] = b"perry-executor-hello-v1\0";

/// Build the bytes that the executor signs for `hello`.
///
/// The layout is: [`SIGNING_DOMAIN`], then the length of the nonce as `u32` in big endian, the
/// nonce bytes (decoded from base64), the length of the executor id text as `u32` in big
/// endian, and the executor id as lowercase hyphenated text. The length prefixes make the
/// layout unambiguous.
pub fn signing_payload(nonce: &[u8], executor_id: &ExecutorId) -> Vec<u8> {
    let id = executor_id.to_string();
    let mut out = Vec::with_capacity(SIGNING_DOMAIN.len() + 8 + nonce.len() + id.len());
    out.extend_from_slice(SIGNING_DOMAIN);
    out.extend_from_slice(&(nonce.len() as u32).to_be_bytes());
    out.extend_from_slice(nonce);
    out.extend_from_slice(&(id.len() as u32).to_be_bytes());
    out.extend_from_slice(id.as_bytes());
    out
}

/// The number of chunks for `len` bytes of data: 0 for no data, else `ceil(len / CHUNK_SIZE)`.
pub fn chunk_count(len: usize) -> u32 {
    len.div_ceil(CHUNK_SIZE) as u32
}

/// Split data into chunks of at most [`CHUNK_SIZE`] bytes. Empty data gives no chunk.
pub fn split_chunks(data: &[u8]) -> impl Iterator<Item = &[u8]> {
    data.chunks(CHUNK_SIZE)
}

/// The user and reported labels of an executor: free `key=value` pairs.
///
/// A key is 1 to 64 characters of `a-z`, `0-9`, `-`, `_` and `.`. A value has at most 128
/// characters. The reported keys are [`REPORTED_LABEL_KEYS`]. The server derives them from the
/// capabilities and rejects them in user labels.
pub type ExecutorLabels = BTreeMap<String, String>;

/// The label keys that the server derives from the capabilities (`os`, `arch`, `docker`,
/// `hostname`). A user cannot set them.
pub const REPORTED_LABEL_KEYS: [&str; 4] = ["os", "arch", "docker", "hostname"];

/// What an executor reports in `hello` and when it enrolls.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecutorCapabilities {
    /// `linux`, `macos` or `windows` (other values are possible for a future OS).
    pub os: String,
    /// The CPU architecture, for example `x86_64` or `aarch64`.
    pub arch: String,
    pub hostname: String,
    /// The default shell of the user (for example `/bin/zsh`), when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shell: Option<String>,
    /// The output of `git --version` without the prefix (for example `2.47.1`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_version: Option<String>,
    /// `true` when `docker` is on `PATH`.
    #[serde(default)]
    pub docker: bool,
    /// `true` when `mise` is on `PATH`.
    #[serde(default)]
    pub mise: bool,
}

impl ExecutorCapabilities {
    /// The reported labels: `os`, `arch`, `docker` (`true` or `false`) and `hostname`.
    pub fn reported_labels(&self) -> ExecutorLabels {
        ExecutorLabels::from([
            ("os".to_owned(), self.os.clone()),
            ("arch".to_owned(), self.arch.clone()),
            ("docker".to_owned(), self.docker.to_string()),
            ("hostname".to_owned(), self.hostname.clone()),
        ])
    }
}

/// Check the path of a forced file: it is relative, uses `/` as the separator, has no empty,
/// `.` or `..` component, no `.git` component (any case), no NUL or backslash, no drive
/// prefix (`C:`), and has at most 1024 bytes. The home runner and the executor both check it.
pub fn forced_path_is_valid(path: &str) -> bool {
    if path.is_empty() || path.len() > 1024 || path.starts_with('/') {
        return false;
    }
    if path.contains(['\0', '\\']) {
        return false;
    }
    path.split('/').all(|part| {
        !part.is_empty()
            && part != "."
            && part != ".."
            && !part.eq_ignore_ascii_case(".git")
            && !(part.len() == 2 && part.as_bytes()[1] == b':')
    })
}

/// Parse a label selector such as `os=macos` or `os=linux,arch=arm64` into pairs. Returns
/// `None` when a part has no `=` or an empty key. A selector has at least one pair.
pub fn parse_selector(selector: &str) -> Option<Vec<(&str, &str)>> {
    let pairs = selector
        .split(',')
        .map(|part| {
            let (k, v) = part.split_once('=')?;
            let (k, v) = (k.trim(), v.trim());
            (!k.is_empty()).then_some((k, v))
        })
        .collect::<Option<Vec<_>>>()?;
    (!pairs.is_empty()).then_some(pairs)
}

/// Does the selector match the labels? Each pair must equal a label. `false` for a bad selector.
pub fn selector_matches(selector: &str, labels: &ExecutorLabels) -> bool {
    parse_selector(selector).is_some_and(|pairs| {
        pairs
            .iter()
            .all(|(k, v)| labels.get(*k).map(String::as_str) == Some(*v))
    })
}

/// The live state of an executor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecutorStatus {
    Online,
    Offline,
}

/// An executor, as the REST API and the runner protocol show it. It never has the public key
/// or a secret.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecutorInfo {
    pub id: ExecutorId,
    /// The unique name. A command can use it as a target.
    pub name: String,
    /// All labels: the reported labels (from the capabilities) and the user labels. A user
    /// label never replaces a reported one. A selector matches against these.
    pub labels: ExecutorLabels,
    /// Only the user labels. `PATCH` changes these.
    #[serde(default, skip_serializing_if = "ExecutorLabels::is_empty")]
    pub user_labels: ExecutorLabels,
    /// The workspaces that can use the executor. `null` means all workspaces. A workspace
    /// member does not see this field: the server omits it in `GET /workspaces/{ws}/executors`
    /// and in the runner protocol.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspaces: Option<Vec<WorkspaceId>>,
    pub status: ExecutorStatus,
    /// The last reported capabilities. `null` before the first connection.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capabilities: Option<ExecutorCapabilities>,
    pub created_at: Timestamp,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_seen_at: Option<Timestamp>,
    /// The remote address of the last connection. Only instance admins see it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_address: Option<String>,
    /// The `perry-executor` version of the last connection.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// Set after a revoke. The server lists a revoked executor to instance admins only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revoked_at: Option<Timestamp>,
}

/// A file that goes to the executor outside the snapshot commit (an ignored file such as
/// `.env`). The executor writes it with mode `0600`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ForcedFile {
    /// The path relative to the checkout. [`forced_path_is_valid`] must be `true`. The executor
    /// must also not follow a symbolic link when it writes the file: it makes the parent
    /// directories itself, fails when a parent or the file is a symbolic link, and creates the
    /// file with an exclusive open (mode `0600`, replacing an existing regular file). A path
    /// that fails any rule fails the exec with `error` `invalid_forced_file`.
    pub path: String,
    /// The content, in base64.
    pub data_base64: String,
}

/// Message from server to executor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerToExecutor {
    /// The first message. `nonce` is [`NONCE_BYTES`] random bytes in base64. Response: `hello`.
    Challenge { nonce: String },
    /// The executor is known and the signature is right.
    HelloAck {
        executor_id: ExecutorId,
        name: String,
        /// The [`EXECUTOR_PROTOCOL_VERSION`] of the server. An old server does not send it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        protocol: Option<u32>,
    },
    /// Start an exec. `bundle_chunks` `bundle_chunk` messages follow. The executor answers
    /// with `exec_output` (only with a command) and one `exec_exit`. See the module docs.
    ExecStart {
        id: RequestId,
        workspace_id: WorkspaceId,
        session_id: SessionId,
        /// The number of `bundle_chunk` messages that follow.
        bundle_chunks: u32,
        /// The commit to check out.
        snapshot: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        forced_files: Vec<ForcedFile>,
        /// The shell command line. `null` means a sync only: no command runs.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        command: Option<String>,
        /// Seconds. 0 means [`DEFAULT_TIMEOUT_SECS`]. The server limits it to
        /// [`MAX_TIMEOUT_SECS`].
        timeout_s: u32,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        sync_back: bool,
        /// The effective environment settings of the workspace (design-v9 section 11.3):
        /// `{WORKSPACE}` is replaced, `${NAME}` is not. The executor expands `${NAME}` with its
        /// own environment and `PERRY_CACHE_DIR`, then applies its `[env]` table, which wins.
        /// An old executor ignores the field. An old server does not send it.
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        env: BTreeMap<String, String>,
    },
    /// One chunk of the bundle of an exec. `data` is base64 of at most [`CHUNK_SIZE`] bytes.
    /// `index` counts from 0, with no gap.
    BundleChunk {
        id: RequestId,
        index: u32,
        data: String,
    },
    /// Stop an exec. No response besides the `exec_exit` of the exec.
    ExecCancel { id: RequestId },
    /// Remove the checkout of a session and end its terminals. Response: `ack`.
    CheckoutRemove {
        id: RequestId,
        workspace_id: WorkspaceId,
        session_id: SessionId,
    },
    /// Response: `pong`.
    Ping { id: RequestId },
    /// Start a shell on a PTY in the checkout of (`workspace_id`, `session_id`). Response:
    /// `ack`, or `error` with the code `no_checkout`. Same as the runner message, but with
    /// no `cwd`.
    TerminalOpen {
        id: RequestId,
        terminal_id: TerminalId,
        workspace_id: WorkspaceId,
        session_id: SessionId,
        cols: u16,
        rows: u16,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        created_by: Option<UserId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        created_at: Option<Timestamp>,
        /// The effective environment settings, as for `exec_start`.
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        env: BTreeMap<String, String>,
    },
    /// List the terminals of the executor. Response: `terminal_list_result`.
    TerminalList { id: RequestId },
    /// Write bytes to the PTY. `data` is base64. No response.
    TerminalInput {
        terminal_id: TerminalId,
        data: String,
    },
    /// Set the PTY size. No response.
    TerminalResize {
        terminal_id: TerminalId,
        cols: u16,
        rows: u16,
    },
    /// End a terminal. Response: `ack`. An unknown terminal is not an error.
    TerminalClose {
        id: RequestId,
        terminal_id: TerminalId,
    },
    /// Watch a terminal and get its replay. Response: `terminal_replay`, or `error` with the
    /// code `unknown_terminal`. Same rules as [`crate::runner::ServerToRunner::TerminalSubscribe`].
    TerminalSubscribe {
        id: RequestId,
        terminal_id: TerminalId,
    },
    /// Stop the live output of a terminal. Response: `ack`.
    TerminalUnsubscribe {
        id: RequestId,
        terminal_id: TerminalId,
    },
}

/// Message from executor to server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ExecutorToServer {
    /// The answer to `challenge`. `signature` is the ed25519 signature of
    /// [`signing_payload`] in base64.
    Hello {
        executor_id: ExecutorId,
        signature: String,
        /// [`EXECUTOR_PROTOCOL_VERSION`].
        protocol: u32,
        /// The `perry-executor` version.
        version: String,
        capabilities: ExecutorCapabilities,
    },
    /// Output of a command. `seq` is the byte offset of the first byte of `data` in the
    /// combined stdout and stderr stream. `data` is base64.
    ExecOutput {
        id: RequestId,
        seq: u64,
        data: String,
    },
    /// The end of an exec. The last message of the exec, except for `result_chunk` messages.
    ExecExit {
        id: RequestId,
        /// The exit status of the command. `null`: see the module docs.
        #[serde(default)]
        code: Option<i32>,
        duration_ms: u64,
        /// `true` when the executor checked out the snapshot of the exec.
        #[serde(default)]
        snapshot_applied: bool,
        /// The number of `result_chunk` messages that follow.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        result_bundle_chunks: Option<u32>,
        /// The commit of the changed and new files (a child of the snapshot).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        result_commit: Option<String>,
        /// Why the exec failed, when it did.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    /// One chunk of the result bundle. Sent after `exec_exit`.
    ResultChunk {
        id: RequestId,
        index: u32,
        data: String,
    },
    /// The answer to `ping`.
    Pong { id: RequestId },
    /// A request finished and has no data to return.
    Ack { id: RequestId },
    /// A request failed. `id` is set when the error answers a request.
    Error {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id: Option<RequestId>,
        code: String,
        message: String,
    },
    /// The answer to `terminal_subscribe`.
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
    /// The answer to `terminal_list`.
    TerminalListResult {
        id: RequestId,
        terminals: Vec<ExecutorTerminal>,
    },
    /// Live output. `offset` is the byte offset of the first byte of `data`.
    TerminalOutput {
        terminal_id: TerminalId,
        offset: u64,
        data: String,
    },
    /// The PTY size changed. The new size applies before the output byte at
    /// `offset`. It comes in order with `terminal_output`. An older executor never sends it.
    TerminalResized {
        terminal_id: TerminalId,
        offset: u64,
        cols: u16,
        rows: u16,
    },
    /// The terminal ended. The last message about this terminal.
    TerminalExited {
        terminal_id: TerminalId,
        code: Option<i32>,
        reason: TerminalExitReason,
    },
}

/// A terminal that an executor holds, in `terminal_list_result`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecutorTerminal {
    pub id: TerminalId,
    pub workspace_id: WorkspaceId,
    pub session_id: SessionId,
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "018f6b2e-7c3a-7b1e-8a4d-3f2e1d0c9b8a";

    #[test]
    fn signing_payload_layout() {
        let id: ExecutorId = ID.parse().unwrap();
        let p = signing_payload(&[1, 2, 3], &id);
        let mut want = b"perry-executor-hello-v1\0".to_vec();
        want.extend([0, 0, 0, 3, 1, 2, 3, 0, 0, 0, 36]);
        want.extend(ID.as_bytes());
        assert_eq!(p, want);
    }

    #[test]
    fn chunks() {
        assert_eq!(chunk_count(0), 0);
        assert_eq!(chunk_count(1), 1);
        assert_eq!(chunk_count(CHUNK_SIZE), 1);
        assert_eq!(chunk_count(CHUNK_SIZE + 1), 2);
        let data = vec![0u8; CHUNK_SIZE * 2 + 5];
        let sizes: Vec<_> = split_chunks(&data).map(<[u8]>::len).collect();
        assert_eq!(sizes, [CHUNK_SIZE, CHUNK_SIZE, 5]);
        assert_eq!(split_chunks(&[]).count(), 0);
    }

    #[test]
    fn forced_paths() {
        for ok in [
            ".env",
            "a/b/.env.local",
            "dir/file.txt",
            "a.git/x",
            ".gitignore",
        ] {
            assert!(forced_path_is_valid(ok), "{ok}");
        }
        for bad in [
            "",
            "/etc/passwd",
            "../x",
            "a/../x",
            "a//b",
            "./a",
            "a/",
            ".git/config",
            "a/.GIT/x",
            "a\\b",
            "C:/x",
            "a/C:",
            "a\0b",
        ] {
            assert!(!forced_path_is_valid(bad), "{bad:?}");
        }
        assert!(!forced_path_is_valid(&"a".repeat(1025)));
    }

    #[test]
    fn selectors() {
        let labels = ExecutorLabels::from([
            ("os".to_owned(), "linux".to_owned()),
            ("arch".to_owned(), "arm64".to_owned()),
        ]);
        assert!(selector_matches("os=linux", &labels));
        assert!(selector_matches("os=linux, arch=arm64", &labels));
        assert!(!selector_matches("os=macos", &labels));
        assert!(!selector_matches("os", &labels));
        assert!(!selector_matches("", &labels));
        assert!(!selector_matches("=x", &labels));
    }

    #[test]
    fn reported_labels() {
        let caps = ExecutorCapabilities {
            os: "macos".into(),
            arch: "aarch64".into(),
            hostname: "mac".into(),
            shell: None,
            git_version: None,
            docker: true,
            mise: false,
        };
        let l = caps.reported_labels();
        assert_eq!(l["docker"], "true");
        assert_eq!(l.len(), REPORTED_LABEL_KEYS.len());
    }
}
