//! Rules for the prompt box (design section 9.3).

use super::command_menu::PerryAction;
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

/// What the text in the prompt box means.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Input<'a> {
    /// An action of Perry, typed in full: `/compact keep the tests`. `args` is the text after
    /// the name.
    Action { action: PerryAction, args: &'a str },
    /// A normal prompt. A slash command of pi is also a normal prompt: pi expands it.
    Prompt(&'a str),
    /// `!cmd` (with the output in the context) or `!!cmd` (`exclude_from_context`).
    Bash {
        command: &'a str,
        exclude_from_context: bool,
    },
}

/// Read the text of the prompt box. A text with the name of a Perry action first (`/compact`)
/// is an action. A text that starts with `!` is a shell command, with one
/// more `!` it is a command that stays out of the context. A `!` with no command is a prompt.
pub fn parse_input(text: &str) -> Input<'_> {
    let trimmed = text.trim();
    if let Some(rest) = trimmed.strip_prefix('/') {
        let (word, args) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
        if let Some(action) = PerryAction::ALL.iter().find(|a| a.name() == word) {
            return Input::Action {
                action: *action,
                args: args.trim(),
            };
        }
    }
    let (rest, exclude) = match trimmed.strip_prefix("!!") {
        Some(rest) => (rest, true),
        None => match trimmed.strip_prefix('!') {
            Some(rest) => (rest, false),
            None => return Input::Prompt(text),
        },
    };
    let command = rest.trim();
    if command.is_empty() {
        return Input::Prompt(text);
    }
    Input::Bash {
        command,
        exclude_from_context: exclude,
    }
}

/// The text for the prompt box after "Clear" of the queue: the cleared texts, then the draft
/// that the user typed. The draft is never lost.
pub fn restore_queue(draft: &str, steering: &[String], follow_up: &[String]) -> String {
    let mut parts: Vec<&str> = steering
        .iter()
        .chain(follow_up)
        .map(String::as_str)
        .filter(|t| !t.trim().is_empty())
        .collect();
    if !draft.trim().is_empty() {
        parts.push(draft);
    }
    parts.join("\n\n")
}

/// The slash word at the start of the text: `Some("com")` for `/com`. The menu shows only while
/// the cursor is in this first word, so a text with a space or a new line has no menu.
pub fn slash_query(text: &str) -> Option<&str> {
    let rest = text.strip_prefix('/')?;
    if rest.chars().any(char::is_whitespace) {
        return None;
    }
    Some(rest)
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
    fn a_bang_is_a_shell_command() {
        assert_eq!(
            parse_input("!ls -la"),
            Input::Bash {
                command: "ls -la",
                exclude_from_context: false
            }
        );
        assert_eq!(
            parse_input("  !!  pwd "),
            Input::Bash {
                command: "pwd",
                exclude_from_context: true
            }
        );
        assert_eq!(parse_input("!"), Input::Prompt("!"));
        assert_eq!(parse_input("!!  "), Input::Prompt("!!  "));
        assert_eq!(parse_input("hello !ls"), Input::Prompt("hello !ls"));
        assert_eq!(
            parse_input("/compact keep tests"),
            Input::Action {
                action: PerryAction::Compact,
                args: "keep tests"
            }
        );
        assert_eq!(
            parse_input(" /stats "),
            Input::Action {
                action: PerryAction::Stats,
                args: ""
            }
        );
        assert_eq!(parse_input("/review x"), Input::Prompt("/review x"));
        assert_eq!(parse_input("/compactly"), Input::Prompt("/compactly"));
    }

    #[test]
    fn the_queue_comes_back_before_the_draft() {
        let steer = vec!["a".to_owned()];
        let follow = vec!["b".to_owned(), " ".to_owned()];
        assert_eq!(restore_queue("", &steer, &follow), "a\n\nb");
        assert_eq!(restore_queue("draft", &steer, &follow), "a\n\nb\n\ndraft");
        assert_eq!(restore_queue("draft", &[], &[]), "draft");
    }

    #[test]
    fn the_menu_shows_only_for_the_first_word() {
        assert_eq!(slash_query("/"), Some(""));
        assert_eq!(slash_query("/comp"), Some("comp"));
        assert_eq!(slash_query("/compact now"), None);
        assert_eq!(slash_query("a /b"), None);
        assert_eq!(slash_query("/a\nb"), None);
    }

    #[test]
    fn empty_text_is_not_sent() {
        assert!(!can_send("  \n\t"));
        assert!(can_send(" a "));
    }
}
