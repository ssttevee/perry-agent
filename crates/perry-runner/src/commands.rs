//! Builders for common pi RPC commands. They use the `pi-codes` types.

use pi_codes::{RpcCommand, StreamingBehavior};
use serde_json::{Value, json};

fn to_value(command: RpcCommand) -> Value {
    serde_json::to_value(command).expect("an RpcCommand always serializes")
}

/// How a prompt queues when the agent is busy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Behavior {
    Steer,
    FollowUp,
}

/// A `prompt` command. Set `behavior` when the agent is busy.
pub fn prompt(message: impl Into<String>, behavior: Option<Behavior>) -> Value {
    to_value(RpcCommand::Prompt {
        id: None,
        message: message.into(),
        images: None,
        streaming_behavior: behavior.map(|b| match b {
            Behavior::Steer => StreamingBehavior::Steer,
            Behavior::FollowUp => StreamingBehavior::FollowUp,
        }),
    })
}

/// An `abort` command.
pub fn abort() -> Value {
    to_value(RpcCommand::Abort { id: None })
}

/// A `get_state` command.
pub fn get_state() -> Value {
    to_value(RpcCommand::GetState { id: None })
}

/// An `extension_ui_response` that answers a `select`, `input` or `editor` request.
pub fn ui_value(request_id: &str, value: &str) -> Value {
    json!({"type": "extension_ui_response", "id": request_id, "value": value})
}

/// An `extension_ui_response` that answers a `confirm` request.
pub fn ui_confirmed(request_id: &str, confirmed: bool) -> Value {
    json!({"type": "extension_ui_response", "id": request_id, "confirmed": confirmed})
}

/// An `extension_ui_response` that cancels any dialog.
pub fn ui_cancelled(request_id: &str) -> Value {
    json!({"type": "extension_ui_response", "id": request_id, "cancelled": true})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompt_has_wire_shape() {
        assert_eq!(
            prompt("hi", Some(Behavior::FollowUp)),
            json!({"type": "prompt", "message": "hi", "streamingBehavior": "followUp"})
        );
        assert_eq!(
            prompt("hi", None),
            json!({"type": "prompt", "message": "hi"})
        );
    }

    #[test]
    fn simple_commands() {
        assert_eq!(abort(), json!({"type": "abort"}));
        assert_eq!(get_state(), json!({"type": "get_state"}));
    }
}
