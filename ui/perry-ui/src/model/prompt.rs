//! Rules for the prompt box (design section 9.3).

use perry_protocol::PromptBehavior;

/// The thinking levels that pi knows.
pub const THINKING_LEVELS: [&str; 6] = ["off", "minimal", "low", "medium", "high", "xhigh"];

/// The behaviors the user can pick. An idle session takes a plain prompt. A busy session takes
/// a steer or a follow-up.
pub fn allowed(running: bool) -> &'static [PromptBehavior] {
    if running {
        &[PromptBehavior::FollowUp, PromptBehavior::Steer]
    } else {
        &[PromptBehavior::Prompt]
    }
}

pub fn default_behavior(running: bool) -> PromptBehavior {
    allowed(running)[0]
}

/// Keep the choice of the user if it is allowed. Else use the default.
pub fn normalize(chosen: PromptBehavior, running: bool) -> PromptBehavior {
    if allowed(running).contains(&chosen) {
        chosen
    } else {
        default_behavior(running)
    }
}

pub fn label(behavior: PromptBehavior) -> &'static str {
    match behavior {
        PromptBehavior::Prompt => "Prompt",
        PromptBehavior::Steer => "Steer",
        PromptBehavior::FollowUp => "Follow-up",
    }
}

/// A prompt must have some text that is not white space.
pub fn can_send(text: &str) -> bool {
    !text.trim().is_empty()
}

/// The message for a prompt that failed. A network error can mean that the server got the
/// prompt, so the user must check the session before a second try.
pub fn send_failure(error: &perry_client_core::Error) -> String {
    use perry_client_core::Error;
    match error {
        Error::Network(_) | Error::Decode(_) => format!(
            "The result is not known ({error}). The server may have the prompt. \
             Check the session before you send it again."
        ),
        _ => format!("The prompt was not sent: {error}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_network_error_warns_about_a_second_try() {
        let net = send_failure(&perry_client_core::Error::Network("reset".into()));
        assert!(net.contains("not known") && net.contains("before you send it again"));
        let api = send_failure(&perry_client_core::Error::Unauthorized);
        assert!(api.starts_with("The prompt was not sent"));
    }

    #[test]
    fn behaviors_follow_the_run_state() {
        assert_eq!(default_behavior(false), PromptBehavior::Prompt);
        assert_eq!(default_behavior(true), PromptBehavior::FollowUp);
        assert_eq!(
            normalize(PromptBehavior::Steer, true),
            PromptBehavior::Steer
        );
        assert_eq!(
            normalize(PromptBehavior::Steer, false),
            PromptBehavior::Prompt
        );
        assert_eq!(
            normalize(PromptBehavior::Prompt, true),
            PromptBehavior::FollowUp
        );
    }

    #[test]
    fn empty_text_is_not_sent() {
        assert!(!can_send("  \n\t"));
        assert!(can_send(" a "));
    }
}
