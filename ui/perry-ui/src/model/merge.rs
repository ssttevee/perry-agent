//! The rules of "Merge back" for the side chat tab, and the titles of the custom message rows
//! (design-v4 section 5.5, design-v5 section 7.3). "Merge back" now adds a link for the next
//! prompt of the parent, so the rules are small: the server checks the links when the prompt
//! goes. It does not use GPUI.

use perry_protocol::Session;

/// Why "Merge back" is off, or `None` when it is allowed. `parent` is `None` while the client
/// does not know the parent.
pub fn merge_back_reason(side: &Session, parent: Option<&Session>) -> Option<String> {
    if side.archived_at.is_some() {
        return Some("This side chat is archived.".to_owned());
    }
    let Some(parent) = parent else {
        return Some("The main session is not loaded yet.".to_owned());
    };
    if parent.archived_at.is_some() {
        return Some("The main session is archived.".to_owned());
    }
    None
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
        // Old transcripts still have this message (WI-066).
        "perry-merge-back" => Some(format!(
            "Context from side chat {}",
            name(side_title, "(not available)")
        )),
        "perry-thread-links" => Some("Linked threads".to_owned()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::testutil::*;
    use serde_json::json;

    fn side(archived: bool) -> Session {
        let mut v = session_value(20, 1, 1, "idle", "2026-11-01T00:00:00Z");
        v["trigger"] = json!("side_chat");
        v["parent_session_id"] = json!(id(10));
        if archived {
            v["archived_at"] = json!("2026-11-02T00:00:00Z");
        }
        serde_json::from_value(v).unwrap()
    }

    fn parent(archived: bool) -> Session {
        let mut v = session_value(10, 1, 1, "running", "2026-11-01T00:00:00Z");
        if archived {
            v["archived_at"] = json!("2026-11-02T00:00:00Z");
        }
        serde_json::from_value(v).unwrap()
    }

    #[test]
    fn the_rules_give_a_reason_or_allow() {
        // A busy parent is fine now: the link goes with a later prompt.
        assert_eq!(merge_back_reason(&side(false), Some(&parent(false))), None);
        assert!(
            merge_back_reason(&side(true), Some(&parent(false)))
                .unwrap()
                .contains("archived")
        );
        assert!(
            merge_back_reason(&side(false), None)
                .unwrap()
                .contains("not loaded")
        );
        assert!(
            merge_back_reason(&side(false), Some(&parent(true)))
                .unwrap()
                .contains("main session is archived")
        );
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
        assert_eq!(
            row_title("perry-thread-links", None, None).unwrap(),
            "Linked threads"
        );
        assert_eq!(row_title("note", None, None), None);
    }
}
