//! The pending merge back of a session (WI-066, design-v4 section 5.3).
//!
//! The server sends the context of a side chat with the next prompt of the parent. The runner
//! keeps it here for the session. The Perry extension (`merge.ts`) asks for it in the hook
//! `before_agent_start` (`GET /context/pending`) and makes the custom message `perry-merge-back`.
//!
//! Rules:
//!
//! - A read does not clear the slot. A hook that runs again in the same turn gets the same text.
//!   The extension sends one message for each merge id.
//! - The slot ends with the prompt: at the `agent_end` that follows the `agent_start` of this
//!   prompt (not for an `agent_end` with `willRetry`), when the prompt fails, and when the
//!   process stops. An `agent_end` that comes before the `agent_start` belongs to an older run
//!   and does not clear a newer slot.
//! - A new context for the session replaces the old one.

use std::collections::HashMap;
use std::sync::Mutex;

use perry_protocol::SessionId;
use perry_protocol::runner::{MERGE_BACK_COMMAND_KEY, MergeBackContext};
use serde_json::Value;

use crate::supervisor::SESSION_STOPPED_EVENT;

struct Slot {
    context: MergeBackContext,
    /// The `agent_start` of the prompt has come.
    started: bool,
}

/// The pending contexts, one for each session.
#[derive(Default)]
pub struct MergeSlots {
    slots: Mutex<HashMap<SessionId, Slot>>,
}

/// Take the context out of a `prompt` command. The key is always removed, so pi never gets it.
/// Returns `None` for a command without the key, and for a key that does not parse.
pub fn take_context(command: &mut Value) -> Option<MergeBackContext> {
    let value = command.as_object_mut()?.remove(MERGE_BACK_COMMAND_KEY)?;
    match serde_json::from_value(value) {
        Ok(context) => Some(context),
        Err(error) => {
            tracing::warn!(%error, "the merge back context of a prompt is not valid");
            None
        }
    }
}

impl MergeSlots {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<SessionId, Slot>> {
        self.slots.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Keep the context for the session. It replaces an older one.
    pub fn set(&self, session: SessionId, context: MergeBackContext) {
        self.lock().insert(
            session,
            Slot {
                context,
                started: false,
            },
        );
    }

    /// The context of the session, or `None`. It does not clear the slot.
    pub fn get(&self, session: SessionId) -> Option<MergeBackContext> {
        self.lock().get(&session).map(|s| s.context.clone())
    }

    /// Clear the slot when it holds this merge. An older prompt cannot clear a newer slot.
    pub fn clear_if(&self, session: SessionId, merge_id: &str) {
        let mut slots = self.lock();
        if slots
            .get(&session)
            .is_some_and(|s| s.context.merge_id == merge_id)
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

    fn context(id: &str) -> MergeBackContext {
        MergeBackContext {
            merge_id: id.to_owned(),
            side_chat_id: SessionId::new(),
            text: format!("text of {id}"),
        }
    }

    #[test]
    fn the_key_is_removed_from_the_command() {
        let ctx = context("m1");
        let mut command = json!({"type": "prompt", "message": "hi", MERGE_BACK_COMMAND_KEY: ctx});
        assert_eq!(take_context(&mut command), Some(ctx));
        assert_eq!(command, json!({"type": "prompt", "message": "hi"}));
        // A key that does not parse is removed too.
        let mut bad = json!({"type": "prompt", MERGE_BACK_COMMAND_KEY: {"merge_id": 3}});
        assert_eq!(take_context(&mut bad), None);
        assert!(bad.get(MERGE_BACK_COMMAND_KEY).is_none());
        let mut none = json!({"type": "prompt"});
        assert_eq!(take_context(&mut none), None);
    }

    #[test]
    fn a_read_keeps_the_slot_until_the_prompt_ends() {
        let slots = MergeSlots::default();
        let sid = SessionId::new();
        slots.set(sid, context("m1"));
        for _ in 0..3 {
            assert_eq!(slots.get(sid).unwrap().merge_id, "m1");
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
        let slots = MergeSlots::default();
        let sid = SessionId::new();
        slots.set(sid, context("m1"));
        slots.observe(sid, &json!({"type": "agent_end", "willRetry": false}));
        assert!(slots.get(sid).is_some());
    }

    #[test]
    fn a_failed_prompt_clears_only_its_own_merge() {
        let slots = MergeSlots::default();
        let sid = SessionId::new();
        slots.set(sid, context("m2"));
        slots.clear_if(sid, "m1");
        assert!(slots.get(sid).is_some());
        slots.clear_if(sid, "m2");
        assert!(slots.get(sid).is_none());
    }

    #[test]
    fn a_stop_and_a_new_context_end_the_old_one() {
        let slots = MergeSlots::default();
        let sid = SessionId::new();
        slots.set(sid, context("m1"));
        slots.set(sid, context("m2"));
        assert_eq!(slots.get(sid).unwrap().merge_id, "m2");
        slots.observe(
            sid,
            &json!({"type": SESSION_STOPPED_EVENT, "reason": "exited"}),
        );
        assert!(slots.get(sid).is_none());
    }
}
