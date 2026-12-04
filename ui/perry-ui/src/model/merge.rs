//! The rules of "Merge back" for the side chat tab, and the titles of the custom message rows
//! (design-v4 section 5.5, design-v5 section 7.3). "Merge back" now adds a link for the next
//! prompt of the parent, so the rules are small: the server checks the links when the prompt
//! goes. It does not use GPUI.

use perry_protocol::{Session, SessionId, SessionTrigger};
use serde_json::Value;

/// One link of a `perry-thread-links` message (design-v5 section 7.1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadLink {
    pub id: SessionId,
    /// The title when the message was made. The view uses the live title when it knows it.
    pub title: String,
    pub kind: SessionTrigger,
    pub archived: bool,
    /// The workspace of the target, for a target in another workspace (design v9 section 10.3).
    pub workspace_id: Option<perry_protocol::WorkspaceId>,
    pub workspace_name: Option<String>,
}

/// The links in `details.links` of a `perry-thread-links` message. An entry with no valid id is
/// dropped. A missing kind is a normal thread.
pub fn parse_thread_links(details: Option<&Value>) -> Vec<ThreadLink> {
    details
        .and_then(|d| d.get("links"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|l| {
            let id = l.get("id")?.as_str()?.parse().ok()?;
            let title = l
                .get("title")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .unwrap_or("Untitled")
                .to_owned();
            let kind = l
                .get("kind")
                .and_then(|k| serde_json::from_value(k.clone()).ok())
                .unwrap_or(SessionTrigger::Manual);
            let archived = l.get("archived").and_then(Value::as_bool).unwrap_or(false);
            let workspace_id = l
                .get("workspace_id")
                .and_then(Value::as_str)
                .and_then(|w| w.parse().ok());
            // The name counts only together with a valid workspace id.
            let workspace_name = workspace_id.and_then(|_| {
                l.get("workspace_name")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|n| !n.is_empty())
                    .map(str::to_owned)
            });
            Some(ThreadLink {
                id,
                title,
                kind,
                archived,
                workspace_id,
                workspace_name,
            })
        })
        .collect()
}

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

    #[test]
    fn a_link_in_another_workspace_has_the_workspace_fields() {
        let details = json!({"links": [
            {"id": id(20), "title": "Button", "workspace_id": id(7), "workspace_name": " Fabrum "},
            // A name without a valid workspace id does not count.
            {"id": id(21), "workspace_id": "bad", "workspace_name": "Fabrum"},
            {"id": id(22)},
        ]});
        let links = parse_thread_links(Some(&details));
        assert_eq!(links[0].workspace_id, Some(id(7).parse().unwrap()));
        assert_eq!(links[0].workspace_name.as_deref(), Some("Fabrum"));
        assert_eq!(links[1].workspace_id, None);
        assert_eq!(links[1].workspace_name, None);
        assert_eq!(links[2].workspace_id, None);
    }

    #[test]
    fn thread_links_are_read_from_the_details() {
        let details = json!({"links": [
            {"id": id(20), "title": " Plan ", "kind": "side_chat", "archived": true},
            {"id": "not an id", "title": "x"},
            {"id": id(21)},
        ]});
        let links = parse_thread_links(Some(&details));
        assert_eq!(links.len(), 2);
        assert_eq!(links[0].title, "Plan");
        assert_eq!(links[0].kind, SessionTrigger::SideChat);
        assert!(links[0].archived);
        assert_eq!(links[1].title, "Untitled");
        assert_eq!(links[1].kind, SessionTrigger::Manual);
        assert!(parse_thread_links(None).is_empty());
        assert!(parse_thread_links(Some(&json!({"links": 3}))).is_empty());
    }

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
