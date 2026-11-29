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
    /// An error for the connection or for one message.
    Error {
        code: String,
        message: String,
    },
    Pong,
}
