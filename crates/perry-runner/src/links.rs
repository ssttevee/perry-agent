//! The links of the prompt of a session (WI-072, design-v5 section 7.1; the slot is the one of
//! WI-066 merge back slot).
//!
//! The server sends the links with the prompt. The runner keeps them here for the session. The
//! Perry extension (`links.ts`) asks for them in the hook `before_agent_start`
//! (`GET /context/links`) and makes the custom message `perry-thread-links`.
//!
//! Rules:
//!
//! - A read does not clear the slot. A hook that runs again in the same turn gets the same text.
//!   The extension sends one message for each delivery id.
//! - The slot ends with the prompt: at the `agent_end` that follows the `agent_start` of this
//!   prompt (not for an `agent_end` with `willRetry`), when the prompt fails, and when the
//!   process stops. An `agent_end` that comes before the `agent_start` belongs to an older run
//!   and does not clear a newer slot.
//! - A new context for the session replaces the old one.

use std::collections::HashMap;
use std::sync::Mutex;

use perry_protocol::SessionId;
use perry_protocol::runner::{THREAD_LINKS_COMMAND_KEY, ThreadLinksContext};
use serde_json::Value;

use crate::supervisor::SESSION_STOPPED_EVENT;

struct Slot {
    context: ThreadLinksContext,
    /// The `agent_start` of the prompt has come.
    started: bool,
}

/// The pending contexts, one for each session.
#[derive(Default)]
pub struct LinkSlots {
    slots: Mutex<HashMap<SessionId, Slot>>,
}

/// Take the context out of a `prompt` command. The key is always removed, so pi never gets it.
/// Returns `None` for a command without the key, and for a key that does not parse.
pub fn take_context(command: &mut Value) -> Option<ThreadLinksContext> {
    let value = command.as_object_mut()?.remove(THREAD_LINKS_COMMAND_KEY)?;
    match serde_json::from_value(value) {
        Ok(context) => Some(context),
        Err(error) => {
            tracing::warn!(%error, "the thread links of a prompt is not valid");
            None
        }
    }
}

impl LinkSlots {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<SessionId, Slot>> {
        self.slots.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Keep the context for the session. It replaces an older one.
    pub fn set(&self, session: SessionId, context: ThreadLinksContext) {
        self.lock().insert(
            session,
            Slot {
                context,
                started: false,
            },
        );
    }

    /// The context of the session, or `None`. It does not clear the slot.
    pub fn get(&self, session: SessionId) -> Option<ThreadLinksContext> {
        self.lock().get(&session).map(|s| s.context.clone())
    }

    /// Clear the slot when it holds this delivery. An older prompt cannot clear a newer slot.
    pub fn clear_if(&self, session: SessionId, delivery_id: &str) {
        let mut slots = self.lock();
        if slots
            .get(&session)
            .is_some_and(|s| s.context.delivery_id == delivery_id)
        {
            slots.remove(&session);
        }
    }

    /// Clear the slot of a session that the runner forgets.
    pub fn forget(&self, session: SessionId) {
        self.lock().remove(&session);
    }

    /// Look at one event of the session. It runs under the lock of the session and must not block.
    pub fn observe(&self, session: SessionId, event: &Value) {
        let kind = event
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if !matches!(kind, "agent_start" | "agent_end" | SESSION_STOPPED_EVENT) {
            return;
        }
        let mut slots = self.lock();
        let Some(slot) = slots.get_mut(&session) else {
            return;
        };
        match kind {
            "agent_start" => slot.started = true,
            "agent_end" => {
                // Pi runs again after an `agent_end` with `willRetry`. The prompt goes on.
                let retry = event.get("willRetry").and_then(Value::as_bool) == Some(true);
                if slot.started && !retry {
                    slots.remove(&session);
                }
            }
            _ => {
                slots.remove(&session);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn context(id: &str) -> ThreadLinksContext {
        ThreadLinksContext {
            delivery_id: id.to_owned(),
            links: Vec::new(),
        }
    }

    #[test]
    fn the_key_is_removed_from_the_command() {
        let ctx = context("m1");
        let mut command = json!({"type": "prompt", "message": "hi", THREAD_LINKS_COMMAND_KEY: ctx});
        assert_eq!(take_context(&mut command), Some(ctx));
        assert_eq!(command, json!({"type": "prompt", "message": "hi"}));
        // A key that does not parse is removed too.
        let mut bad = json!({"type": "prompt", THREAD_LINKS_COMMAND_KEY: {"delivery_id": 3}});
        assert_eq!(take_context(&mut bad), None);
        assert!(bad.get(THREAD_LINKS_COMMAND_KEY).is_none());
        let mut none = json!({"type": "prompt"});
        assert_eq!(take_context(&mut none), None);
    }

    #[test]
    fn a_read_keeps_the_slot_until_the_prompt_ends() {
        let slots = LinkSlots::default();
        let sid = SessionId::new();
        slots.set(sid, context("m1"));
        for _ in 0..3 {
            assert_eq!(slots.get(sid).unwrap().delivery_id, "m1");
        }
        slots.observe(sid, &json!({"type": "agent_start"}));
        assert!(slots.get(sid).is_some(), "the hook can run again");
        slots.observe(sid, &json!({"type": "agent_end", "willRetry": true}));
        assert!(slots.get(sid).is_some(), "a retry goes on");
        slots.observe(sid, &json!({"type": "agent_end", "willRetry": false}));
        assert!(slots.get(sid).is_none());
    }

    #[test]
    fn an_old_agent_end_does_not_clear_a_new_slot() {
        let slots = LinkSlots::default();
        let sid = SessionId::new();
        slots.set(sid, context("m1"));
        slots.observe(sid, &json!({"type": "agent_end", "willRetry": false}));
        assert!(slots.get(sid).is_some());
    }

    #[test]
    fn a_failed_prompt_clears_only_its_own_delivery() {
        let slots = LinkSlots::default();
        let sid = SessionId::new();
        slots.set(sid, context("m2"));
        slots.clear_if(sid, "m1");
        assert!(slots.get(sid).is_some());
        slots.clear_if(sid, "m2");
        assert!(slots.get(sid).is_none());
    }

    #[test]
    fn a_stop_and_a_new_context_end_the_old_one() {
        let slots = LinkSlots::default();
        let sid = SessionId::new();
        slots.set(sid, context("m1"));
        slots.set(sid, context("m2"));
        assert_eq!(slots.get(sid).unwrap().delivery_id, "m2");
        slots.observe(
            sid,
            &json!({"type": SESSION_STOPPED_EVENT, "reason": "exited"}),
        );
        assert!(slots.get(sid).is_none());
    }
}
