//! The rows of the children tab: the delegates and side chats of one session. It does not use
//! GPUI.

use super::mailbox::relative_time;
use super::snapshot::{Snapshot, session_title};
use perry_client_core::SessionKey;
use perry_client_core::mailbox::parse_time_ms;
use perry_protocol::{SessionStatus, SessionTrigger};

/// The kind of a child.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChildKind {
    Delegate,
    SideChat,
}

impl ChildKind {
    /// The name of the kind icon.
    pub fn icon(self) -> &'static str {
        match self {
            ChildKind::Delegate => "bot",
            ChildKind::SideChat => "messages-square",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            ChildKind::Delegate => "Delegate",
            ChildKind::SideChat => "Side chat",
        }
    }
}

/// One row of the list.
#[derive(Debug, Clone, PartialEq)]
pub struct ChildRow {
    pub key: SessionKey,
    pub kind: ChildKind,
    pub title: String,
    pub status: SessionStatus,
    /// The model for display (the model of the parent when the child has none).
    pub model: String,
    /// A short relative time (`5m`, `3h`).
    pub age: String,
    pub archived: bool,
}

impl ChildRow {
    /// The word for the status. A side chat that waits for its next prompt is "idle". A
    /// delegate that is done is "finished".
    pub fn status_text(&self) -> &'static str {
        match self.status {
            SessionStatus::Running | SessionStatus::WaitingUi => "running",
            SessionStatus::Error => "error",
            SessionStatus::Idle if self.kind == ChildKind::SideChat => "idle",
            SessionStatus::Idle => "finished",
            SessionStatus::Stopped => "stopped",
        }
    }

    /// The child is running or waits for the user.
    pub fn running(&self) -> bool {
        matches!(
            self.status,
            SessionStatus::Running | SessionStatus::WaitingUi
        )
    }
}

/// The children of a session that the client knows, newest first. Running and finished
/// children are in the list. Archived children are left out.
pub fn child_rows(snap: &Snapshot, parent: SessionKey, now_ms: i64) -> Vec<ChildRow> {
    snap.children_of(parent)
        .into_iter()
        .filter(|s| s.archived_at.is_none())
        .filter_map(|s| {
            let kind = match s.trigger {
                SessionTrigger::Delegate => ChildKind::Delegate,
                SessionTrigger::SideChat => ChildKind::SideChat,
                _ => return None,
            };
            let key = SessionKey::new(parent.server, s.id);
            let created = parse_time_ms(&s.created_at).unwrap_or(now_ms);
            Some(ChildRow {
                key,
                kind,
                title: session_title(s),
                status: s.status,
                model: snap.model_label(key),
                age: relative_time(now_ms, created),
                archived: false,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::testutil::*;
    use perry_client_core::ServerId;
    use serde_json::json;

    fn child(
        n: u64,
        trigger: &str,
        created: &str,
        status: &str,
        archived: bool,
    ) -> perry_protocol::Session {
        let mut v = session_value(n, 1, 1, status, created);
        v["parent_session_id"] = json!(id(10));
        v["trigger"] = json!(trigger);
        v["created_at"] = json!(created);
        if archived {
            v["archived_at"] = json!("2026-11-02T00:00:00Z");
        }
        serde_json::from_value(v).unwrap()
    }

    #[test]
    fn the_rows_have_both_kinds_newest_first_and_skip_archived_children() {
        let mut srv = server(1, "a");
        srv.sessions = vec![session(10, 1, 1, "idle", "2026-01-01T00:00:00Z")];
        srv.children = vec![
            child(20, "delegate", "2026-11-01T00:00:00Z", "running", false),
            child(21, "side_chat", "2026-11-01T01:00:00Z", "idle", false),
            child(22, "side_chat", "2026-11-01T02:00:00Z", "idle", true),
        ];
        let snap = Snapshot { servers: vec![srv] };
        let parent = SessionKey::new(ServerId(1), id(10).parse().unwrap());
        let now = parse_time_ms("2026-11-01T03:00:00Z").unwrap();
        let rows = child_rows(&snap, parent, now);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].kind, ChildKind::SideChat);
        assert_eq!(rows[0].age, "2h");
        assert_eq!(rows[1].kind, ChildKind::Delegate);
        assert!(rows[1].running() && !rows[0].running());
        assert_eq!(rows[1].age, "3h");
        // An idle side chat is "idle". A running delegate is "running".
        assert_eq!(rows[0].status_text(), "idle");
        assert_eq!(rows[1].status_text(), "running");
    }
}
