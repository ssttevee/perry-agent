//! The rules of "Merge back" for the side chat tab, and the texts of the merge chip and the
//! merge rows (design-v4 section 5.3 and 5.5). The server is the authority. These rules only
//! show a reason early, from what the snapshot knows. It does not use GPUI.

use perry_client_core::mailbox::parse_time_ms;
use perry_protocol::{Session, SessionStatus};

/// The text that the server and the UI show when a steer or a follow-up meets a pending merge.
pub const PENDING_RULE: &str = "Send a normal prompt to apply the pending context.";

/// The note on the chip after a delivery that did not happen.
pub const NOT_SENT: &str = "The context was not sent. It will go with the next prompt.";

fn quiet(status: SessionStatus) -> bool {
    matches!(status, SessionStatus::Idle | SessionStatus::Stopped)
}

/// Why "Merge back" is off, or `None` when it is allowed. `parent` is `None` while the client
/// does not know the parent.
pub fn merge_back_reason(side: &Session, parent: Option<&Session>) -> Option<String> {
    if side.archived_at.is_some() {
        return Some("This side chat is archived.".to_owned());
    }
    if !quiet(side.status) || side.last_run_ended_at.is_none() {
        return Some("Complete a turn in this side chat before you merge it back.".to_owned());
    }
    let Some(parent) = parent else {
        return Some("The main session is not loaded yet.".to_owned());
    };
    if parent.archived_at.is_some() {
        return Some("The main session is archived.".to_owned());
    }
    if !quiet(parent.status) {
        return Some(
            "Finish or stop the work of the main session and clear its queue before you merge back."
                .to_owned(),
        );
    }
    if let Some(pending) = &parent.pending_merge
        && pending.side_chat_id != side.id
    {
        return Some(
            "The main session already has pending context from another side chat. Send a message there first."
                .to_owned(),
        );
    }
    None
}

/// The chip text: "Context from <title>".
pub fn chip_label(title: &str) -> String {
    format!("Context from {title}")
}

/// The title of a pending merge for display.
pub fn pending_title(title: Option<&str>) -> String {
    match title.map(str::trim) {
        Some(t) if !t.is_empty() => t.to_owned(),
        _ => "a side chat".to_owned(),
    }
}

/// True when a turn of the parent ended after the merge was made and the merge is still
/// pending: the prompt of that turn did not carry it. The check uses only the session, so it
/// also works after a reload and in another client. While the parent works, it is false.
pub fn delivery_failed(parent: &Session) -> bool {
    let Some(pending) = &parent.pending_merge else {
        return false;
    };
    if matches!(
        parent.status,
        SessionStatus::Running | SessionStatus::WaitingUi
    ) {
        return false;
    }
    match (
        parent.last_run_ended_at.as_deref().and_then(parse_time_ms),
        parse_time_ms(&pending.created_at),
    ) {
        (Some(ended), Some(created)) => ended > created,
        _ => false,
    }
}

/// The title of the row "Context from <title>". `kind` is the custom type.
pub fn row_title(
    custom_type: &str,
    parent_title: Option<&str>,
    side_title: Option<&str>,
) -> Option<String> {
    let name = |t: Option<&str>, fallback: &str| match t.map(str::trim) {
        Some(t) if !t.is_empty() => t.to_owned(),
        _ => fallback.to_owned(),
    };
    match custom_type {
        "perry-side-chat-context" => Some(format!(
            "Context from {}",
            name(parent_title, "the main session")
        )),
        "perry-merge-back" => Some(format!(
            "Context from side chat {}",
            name(side_title, "(not available)")
        )),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::testutil::*;
    use serde_json::json;

    fn side(status: &str, ended: bool) -> Session {
        let mut v = session_value(20, 1, 1, status, "2026-11-01T00:00:00Z");
        v["trigger"] = json!("side_chat");
        v["parent_session_id"] = json!(id(10));
        if ended {
            v["last_run_ended_at"] = json!("2026-11-01T00:00:00Z");
        }
        serde_json::from_value(v).unwrap()
    }

    fn parent(status: &str, pending: Option<u64>) -> Session {
        let mut v = session_value(10, 1, 1, status, "2026-11-01T00:00:00Z");
        if let Some(n) = pending {
            v["pending_merge"] =
                json!({"side_chat_id": id(n), "title": "x", "created_at": "2026-11-01T00:00:00Z"});
        }
        serde_json::from_value(v).unwrap()
    }

    #[test]
    fn the_rules_give_a_reason_or_allow() {
        let p = parent("idle", None);
        assert_eq!(merge_back_reason(&side("idle", true), Some(&p)), None);
        assert!(
            merge_back_reason(&side("running", true), Some(&p))
                .unwrap()
                .contains("Complete a turn")
        );
        assert!(
            merge_back_reason(&side("idle", false), Some(&p))
                .unwrap()
                .contains("Complete a turn")
        );
        assert!(
            merge_back_reason(&side("idle", true), None)
                .unwrap()
                .contains("not loaded")
        );
        let busy = parent("running", None);
        assert!(
            merge_back_reason(&side("idle", true), Some(&busy))
                .unwrap()
                .contains("Finish or stop")
        );
        let other = parent("idle", Some(99));
        assert!(
            merge_back_reason(&side("idle", true), Some(&other))
                .unwrap()
                .contains("another side chat")
        );
        // A merge from the same side chat is replaced, so it is allowed.
        let same = parent("idle", Some(20));
        assert_eq!(merge_back_reason(&side("idle", true), Some(&same)), None);
    }

    #[test]
    fn a_delivery_failed_when_a_turn_ended_after_the_merge_and_it_is_still_pending() {
        let mut p = parent("idle", Some(20));
        // No turn ended after the merge.
        assert!(!delivery_failed(&p));
        p.last_run_ended_at = Some("2026-10-31T00:00:00Z".to_owned());
        assert!(!delivery_failed(&p));
        p.last_run_ended_at = Some("2026-11-01T00:05:00Z".to_owned());
        assert!(delivery_failed(&p));
        // A turn that ended with an error counts too. A running turn does not.
        p.status = SessionStatus::Error;
        assert!(delivery_failed(&p));
        p.status = SessionStatus::Running;
        assert!(!delivery_failed(&p));
        p.status = SessionStatus::Idle;
        p.pending_merge = None;
        assert!(!delivery_failed(&p));
    }

    #[test]
    fn the_row_titles_have_fallbacks() {
        assert_eq!(
            row_title("perry-merge-back", None, Some("Side chat 1")).unwrap(),
            "Context from side chat Side chat 1"
        );
        assert_eq!(
            row_title("perry-merge-back", None, None).unwrap(),
            "Context from side chat (not available)"
        );
        assert_eq!(
            row_title("perry-side-chat-context", Some("Fix"), None).unwrap(),
            "Context from Fix"
        );
        assert_eq!(row_title("note", None, None), None);
    }
}
