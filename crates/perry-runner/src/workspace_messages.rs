//! Messages from linked workspaces (WI-143, design-v9 sections 4 and 5).
//!
//! The server sends a message as a `prompt` command with the key `perry_workspace_message`. The
//! runner removes the key, so pi never gets it, and keeps the context under its delivery id. The
//! message of the command is `/perry-workspace-message <delivery_id>`: pi runs the extension
//! command of that name at once, also when the agent runs. The extension command reads the
//! context here (`GET /context/workspace-message?id=<delivery_id>`) and makes the custom message
//! with `pi.sendMessage`.
//!
//! Rules:
//!
//! - A read takes the context out. A message is delivered one time.
//! - A prompt that pi refuses drops its context. A stop of the process and a forgotten session
//!   drop all contexts of the session.
//! - One session keeps at most [`MAX_PENDING`] contexts. The oldest goes first.

use std::collections::HashMap;
use std::sync::Mutex;

use perry_protocol::SessionId;
use perry_protocol::runner::{WORKSPACE_MESSAGE_COMMAND_KEY, WorkspaceMessageContext};
use serde_json::Value;

use crate::supervisor::SESSION_STOPPED_EVENT;

/// The most contexts that wait for one session.
pub const MAX_PENDING: usize = 32;

/// The pending contexts, for each session.
#[derive(Default)]
pub struct WorkspaceMessageSlots {
    slots: Mutex<HashMap<SessionId, Vec<WorkspaceMessageContext>>>,
}

/// Take the context out of a `prompt` command. The key is always removed. Returns `None` for a
/// command without the key and for a key that does not parse.
pub fn take_context(command: &mut Value) -> Option<WorkspaceMessageContext> {
    let value = command
        .as_object_mut()?
        .remove(WORKSPACE_MESSAGE_COMMAND_KEY)?;
    match serde_json::from_value(value) {
        Ok(context) => Some(context),
        Err(error) => {
            tracing::warn!(%error, "the workspace message of a prompt is not valid");
            None
        }
    }
}

impl WorkspaceMessageSlots {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<SessionId, Vec<WorkspaceMessageContext>>> {
        self.slots.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Keep a context for the session.
    pub fn set(&self, session: SessionId, context: WorkspaceMessageContext) {
        let mut slots = self.lock();
        let list = slots.entry(session).or_default();
        list.retain(|c| c.delivery_id != context.delivery_id);
        list.push(context);
        if list.len() > MAX_PENDING {
            list.remove(0);
        }
    }

    /// Take the context with this delivery id out of the slots of the session.
    pub fn take(&self, session: SessionId, delivery_id: &str) -> Option<WorkspaceMessageContext> {
        let mut slots = self.lock();
        let list = slots.get_mut(&session)?;
        let at = list.iter().position(|c| c.delivery_id == delivery_id)?;
        let context = list.remove(at);
        if list.is_empty() {
            slots.remove(&session);
        }
        Some(context)
    }

    /// Drop the context of a prompt that pi refused.
    pub fn clear(&self, session: SessionId, delivery_id: &str) {
        let _ = self.take(session, delivery_id);
    }

    /// Drop all contexts of a session that the runner forgets.
    pub fn forget(&self, session: SessionId) {
        self.lock().remove(&session);
    }

    /// Look at one event of the session. A stop of the process drops the contexts.
    pub fn observe(&self, session: SessionId, event: &Value) {
        if event.get("type").and_then(Value::as_str) == Some(SESSION_STOPPED_EVENT) {
            self.forget(session);
        }
    }
}

/// Decode a percent-encoded value of a query string. `+` is a space.
pub fn decode_query_value(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => out.push(b' '),
            b'%' if bytes.len() >= i + 3 => {
                let hex = std::str::from_utf8(&bytes[i + 1..i + 3])
                    .ok()
                    .and_then(|h| u8::from_str_radix(h, 16).ok());
                match hex {
                    Some(byte) => {
                        out.push(byte);
                        i += 2;
                    }
                    None => out.push(b'%'),
                }
            }
            byte => out.push(byte),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The value of a key in a query string, decoded.
pub fn query_value(query: Option<&str>, key: &str) -> Option<String> {
    query?
        .split('&')
        .filter_map(|pair| pair.split_once('=').or(Some((pair, ""))))
        .find(|(k, _)| *k == key)
        .map(|(_, v)| decode_query_value(v))
}

#[cfg(test)]
mod tests {
    use super::*;
    use perry_protocol::runner::WorkspaceMessageDetails;
    use perry_protocol::{UserId, WorkspaceId};
    use serde_json::json;

    fn context(id: &str) -> WorkspaceMessageContext {
        WorkspaceMessageContext {
            delivery_id: id.to_owned(),
            content: "hello".into(),
            details: WorkspaceMessageDetails {
                from_workspace_id: WorkspaceId::new(),
                from_workspace_name: "Perry".into(),
                from_session_id: SessionId::new(),
                from_title: None,
                sent_by: UserId::new(),
            },
            deliver_as: None,
        }
    }

    #[test]
    fn the_key_is_removed_from_the_command() {
        let ctx = context("m1");
        let mut command =
            json!({"type": "prompt", "message": "/x", WORKSPACE_MESSAGE_COMMAND_KEY: ctx});
        assert_eq!(take_context(&mut command), Some(ctx));
        assert_eq!(command, json!({"type": "prompt", "message": "/x"}));
        let mut bad = json!({"type": "prompt", WORKSPACE_MESSAGE_COMMAND_KEY: {"delivery_id": 3}});
        assert_eq!(take_context(&mut bad), None);
        assert!(bad.get(WORKSPACE_MESSAGE_COMMAND_KEY).is_none());
    }

    #[test]
    fn a_read_takes_the_context_out() {
        let slots = WorkspaceMessageSlots::default();
        let sid = SessionId::new();
        slots.set(sid, context("m1"));
        slots.set(sid, context("m2"));
        assert_eq!(slots.take(sid, "m2").unwrap().delivery_id, "m2");
        assert!(slots.take(sid, "m2").is_none());
        assert!(slots.take(SessionId::new(), "m1").is_none());
        slots.clear(sid, "m1");
        assert!(slots.take(sid, "m1").is_none());
    }

    #[test]
    fn a_session_keeps_a_limited_number_of_contexts() {
        let slots = WorkspaceMessageSlots::default();
        let sid = SessionId::new();
        for i in 0..MAX_PENDING + 3 {
            slots.set(sid, context(&format!("m{i}")));
        }
        assert!(slots.take(sid, "m0").is_none());
        assert!(slots.take(sid, "m2").is_none());
        assert!(slots.take(sid, "m3").is_some());
    }

    #[test]
    fn a_stop_drops_the_contexts() {
        let slots = WorkspaceMessageSlots::default();
        let sid = SessionId::new();
        slots.set(sid, context("m1"));
        slots.observe(sid, &json!({"type": "agent_end"}));
        assert!(slots.take(sid, "m1").is_some());
        slots.set(sid, context("m2"));
        slots.observe(
            sid,
            &json!({"type": SESSION_STOPPED_EVENT, "reason": "exited"}),
        );
        assert!(slots.take(sid, "m2").is_none());
    }

    #[test]
    fn query_values_are_decoded() {
        assert_eq!(decode_query_value("a%20b+c%2Fd"), "a b c/d");
        assert_eq!(decode_query_value("100%"), "100%");
        assert_eq!(decode_query_value("%zz"), "%zz");
        assert_eq!(
            query_value(Some("a=1&workspace=My%20Lib"), "workspace").unwrap(),
            "My Lib"
        );
        assert_eq!(query_value(Some("a=1"), "workspace"), None);
    }
}
