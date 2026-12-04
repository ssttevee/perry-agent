//! Messages on the client WebSocket (`GET /api/v1/ws`). See design section 14.
//!
//! Each message is one JSON text frame with a `type` field.

use crate::ids::*;
use crate::model::*;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Message from client to server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientMsg {
    Subscribe {
        topics: Vec<Topic>,
    },
    Unsubscribe {
        topics: Vec<Topic>,
    },
    /// Ask for the events after `last_seq` of one session.
    ///
    /// `epoch` is the epoch of the events that the client applied. Without it, or with a
    /// different epoch, the server answers with `gap`.
    Resync {
        session_id: SessionId,
        last_seq: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        epoch: Option<String>,
    },
    Ping,
    /// Type into a terminal. `data` is base64 text. Needs the `Edit` right.
    TerminalInput {
        terminal_id: TerminalId,
        data: String,
    },
    /// The fit size of this client for a terminal (design-v6 section 12.2). The client sends
    /// it while it shows the terminal, and sends it again when it changes. Needs the `Edit`
    /// right. The server sets the PTY to the smallest fit size of all clients. The limits are
    /// in [`crate::terminal`].
    TerminalResize {
        terminal_id: TerminalId,
        cols: u16,
        rows: u16,
    },
    /// This client does not show the terminal now (hidden tab, closed panel, hidden page).
    /// The server stops to count its fit size. The client stays subscribed.
    TerminalHidden {
        terminal_id: TerminalId,
    },
}

/// Result of a resync request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResyncStatus {
    /// The server sent all missed events as `session_event` messages. Live events follow.
    Replayed,
    /// The ring buffer no longer has the events. Reload with `GET /sessions/{s}/entries`.
    Gap,
}

/// Message from server to client.
// Boxing would make the public API harder to use. The messages are short lived.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerMsg {
    /// One pi event. `event` is the raw pi JSON.
    ///
    /// `seq` is only valid inside one `epoch`. A client that sees a new epoch reloads the
    /// entries and starts its `seq` tracking again.
    SessionEvent {
        session_id: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        epoch: Option<String>,
        seq: u64,
        event: Value,
    },
    SessionUpdated {
        session: Session,
    },
    WorkspaceUpdated {
        workspace: Workspace,
    },
    /// The links of a workspace changed (design v9 section 3). The server sends it to the
    /// members of both workspaces of the link. A client reloads
    /// `GET /workspaces/{workspace_id}/links`. An older client skips the message.
    WorkspaceLinksChanged {
        workspace_id: WorkspaceId,
    },
    /// The environment settings of one level changed (design v9 section 11). `workspace_id` is
    /// the workspace, or `None` for the instance level. The server sends it to the members of
    /// the workspace, or to all users for the instance level (an instance change alters the
    /// inherited values of every workspace). A client reloads `GET /workspaces/{ws}/env` or
    /// `GET /config/global/env`. An older client skips the message.
    EnvSettingsChanged {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        workspace_id: Option<WorkspaceId>,
    },
    /// An extension UI request. `request` is the raw pi `extension_ui_request` JSON.
    UiRequest {
        session_id: SessionId,
        request: Value,
    },
    UiResolved {
        session_id: SessionId,
        request_id: String,
    },
    ScheduleRun {
        run: ScheduleRun,
    },
    /// The marks of one session changed. The server sends it only to the connections of the
    /// user that the marks belong to.
    SessionMarks {
        marks: SessionMarks,
    },
    /// The shared tab list of the right panel of a session changed. The server sends it to all
    /// connections that can see the session. A client ignores a `rev` that is not higher than
    /// the one that it has.
    PanelTabs {
        session_id: SessionId,
        tabs: Vec<PanelTab>,
        rev: u64,
    },
    /// Answer to `resync`. `last_seq` is the newest `seq` that the server knows.
    ResyncResult {
        session_id: SessionId,
        status: ResyncStatus,
        last_seq: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        epoch: Option<String>,
    },
    /// The server dropped events of a session for this connection (the connection was too
    /// slow, or the runner lost events). The client sends `resync` with its last `epoch` and
    /// `seq`. The server sends no more `session_event` for the session until it gets that
    /// `resync`.
    Gap {
        session_id: SessionId,
    },
    /// The kept output of a terminal, sent first after `subscribe` to `terminal:<id>`. The
    /// client resets its terminal and feeds `data`. `seq` is the byte offset of the first byte
    /// of `data`. The next `terminal_output` has `seq` equal to the end of this replay.
    TerminalReplay {
        terminal_id: TerminalId,
        seq: u64,
        data: String,
        /// The PTY size at `seq`. The client sets its grid to this size before it feeds
        /// `data`. Absent for a server that does not send sizes.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        start_size: Option<crate::terminal::TerminalSize>,
        /// The resizes inside `data`. The new size applies before the byte at `offset`.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        resizes: Vec<crate::terminal::TerminalResizeAt>,
    },
    /// Live output of a terminal. `seq` is the byte offset of the first byte of `data`. A
    /// client that sees another `seq` than the one it expects subscribes again.
    TerminalOutput {
        terminal_id: TerminalId,
        seq: u64,
        data: String,
    },
    /// The PTY size of a terminal changed. It comes in order with `terminal_output`. The new
    /// size applies before the byte at `seq`.
    TerminalResized {
        terminal_id: TerminalId,
        seq: u64,
        cols: u16,
        rows: u16,
    },
    /// The server dropped output of a terminal for this connection. The client sends
    /// `unsubscribe` and `subscribe` to get a new replay. The server sends no more output of
    /// the terminal until then.
    TerminalGap {
        terminal_id: TerminalId,
    },
    /// The terminal ended. `code` is the exit status of the shell, or `null`.
    TerminalExited {
        terminal_id: TerminalId,
        code: Option<i32>,
        reason: TerminalExitReason,
    },
    /// The status of an executor changed (design-v6 section 6.3). The server sends it to
    /// instance admins and to the members of the workspaces that can use the executor. The
    /// client does not need to subscribe. It sends `last_seen_at` of the change.
    ExecutorStatus {
        id: ExecutorId,
        status: crate::executor::ExecutorStatus,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        last_seen_at: Option<crate::Timestamp>,
    },
    /// An error for the connection or for one message.
    Error {
        code: String,
        message: String,
    },
    Pong,
}
