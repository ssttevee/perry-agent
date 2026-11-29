//! The rules of "Merge back" for the side chat tab, and the texts of the merge chip and the
//! merge rows (design-v4 section 5.3 and 5.5). The server is the authority. These rules only
//! show a reason early, from what the snapshot knows. It does not use GPUI.

use perry_protocol::{Session, SessionId, SessionStatus};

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

/// The merge that a normal prompt carried, kept to find a delivery that did not happen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attempt {
    pub side_chat_id: SessionId,
    pub created_at: String,
    /// `last_run_ended_at` of the parent when the prompt was sent.
    pub run_ended_before: Option<String>,
}

/// True when the prompt with the merge ended its turn and the same merge is still pending.
/// While the turn runs, a pending merge does not show a failure.
pub fn delivery_failed(attempt: &Attempt, parent: &Session) -> bool {
    let Some(pending) = &parent.pending_merge else {
        return false;
    };
    pending.side_chat_id == attempt.side_chat_id
        && pending.created_at == attempt.created_at
        && quiet(parent.status)
        && parent.last_run_ended_at != attempt.run_ended_before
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
    fn a_delivery_failed_only_after_the_turn_ended_with_the_same_merge() {
        let attempt = Attempt {
            side_chat_id: id(20).parse().unwrap(),
            created_at: "2026-11-01T00:00:00Z".to_owned(),
            run_ended_before: None,
        };
        let mut p = parent("idle", Some(20));
        // The turn did not end yet.
        assert!(!delivery_failed(&attempt, &p));
        p.last_run_ended_at = Some("2026-11-01T00:05:00Z".to_owned());
        assert!(delivery_failed(&attempt, &p));
        p.status = SessionStatus::Running;
        assert!(!delivery_failed(&attempt, &p));
        p.status = SessionStatus::Idle;
        p.pending_merge = None;
        assert!(!delivery_failed(&attempt, &p));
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
