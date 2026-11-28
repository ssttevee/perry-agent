//! The merged "Active" and "Recent" lists across all servers.

use super::snapshot::{Snapshot, session_title};
use perry_client_core::SessionKey;
use perry_protocol::SessionStatus;

#[derive(Debug, Clone, PartialEq)]
pub struct MergedRow {
    pub key: SessionKey,
    pub server_name: String,
    pub context: String,
    pub title: String,
    pub status: SessionStatus,
    pub activity: String,
}

fn rows(snap: &Snapshot, keep: impl Fn(SessionStatus) -> bool) -> Vec<MergedRow> {
    let mut out = Vec::new();
    for server in &snap.servers {
        for s in &server.sessions {
            if s.archived_at.is_some() || !keep(s.status) {
                continue;
            }
            let project = server
                .projects
                .iter()
                .find(|p| p.id == s.project_id)
                .map_or("?", |p| p.name.as_str());
            out.push(MergedRow {
                key: SessionKey::new(server.id, s.id),
                server_name: server.name.clone(),
                context: format!("{} / {}", server.name, project),
                title: session_title(s),
                status: s.status,
                activity: s
                    .last_activity_at
                    .clone()
                    .unwrap_or_else(|| s.created_at.clone()),
            });
        }
    }
    // Newest first. The server and the ID break ties, so the order is stable.
    out.sort_by(|a, b| {
        b.activity
            .cmp(&a.activity)
            .then(a.key.server.cmp(&b.key.server))
            .then(a.key.id.cmp(&b.key.id))
    });
    out
}

/// Sessions that run or wait for an answer.
pub fn active(snap: &Snapshot) -> Vec<MergedRow> {
    // Sessions that wait for the user come first.
    let mut v = rows(snap, |s| {
        matches!(s, SessionStatus::Running | SessionStatus::WaitingUi)
    });
    v.sort_by_key(|r| r.status != SessionStatus::WaitingUi);
    v
}

/// The newest sessions, at most `limit`.
pub fn recent(snap: &Snapshot, limit: usize) -> Vec<MergedRow> {
    let mut v = rows(snap, |_| true);
    v.truncate(limit);
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::testutil::*;

    #[test]
    fn active_has_waiting_first_and_both_servers() {
        let mut snap = two_servers();
        snap.servers[1].sessions[0].status = SessionStatus::Running;
        let v = active(&snap);
        assert_eq!(v.len(), 3);
        assert_eq!(v[0].status, SessionStatus::WaitingUi);
        assert_eq!(v[1].server_name, "beta");
        assert_eq!(v[2].server_name, "alpha");
    }

    #[test]
    fn recent_is_sorted_limited_and_skips_archived() {
        let mut snap = two_servers();
        snap.servers[0].sessions[1].archived_at = Some("2026-05-01T00:00:00Z".into());
        let v = recent(&snap, 2);
        assert_eq!(v.len(), 2);
        assert_eq!(v[0].server_name, "beta");
        assert_eq!(v[1].key.id, id(12).parse().unwrap());
        assert_eq!(v[0].context, "beta / infra");
    }

    #[test]
    fn equal_times_sort_by_server_then_id() {
        let mut snap = two_servers();
        let t = "2026-09-09T00:00:00Z";
        for s in &mut snap.servers {
            for x in &mut s.sessions {
                x.last_activity_at = Some(t.into());
            }
        }
        let v = recent(&snap, 10);
        assert!(
            v.windows(2)
                .all(|w| (w[0].key.server, w[0].key.id) <= (w[1].key.server, w[1].key.id))
        );
    }
}
