//! The threads that the "Link thread" popover offers (WI-075, design-v5 section 8).

use super::mailbox::relative_time;
use super::snapshot::{Snapshot, session_title};
use perry_client_core::ServerId;
use perry_client_core::mailbox::parse_time_ms;
use perry_protocol::{SessionId, SessionStatus, SessionTrigger, WorkspaceId};

/// One thread in the popover.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadOption {
    pub id: SessionId,
    pub title: String,
    /// The project name. `None` for a chat.
    pub project: Option<String>,
    pub status: SessionStatus,
    pub archived: bool,
    /// A short age: "5m", "3d".
    pub age: String,
    /// The time of the last activity, in milliseconds. The list is in this order.
    pub activity_ms: i64,
}

/// The threads of a workspace that a prompt can link. The list leaves out the session itself
/// (`exclude`), the delegates and the threads in `skip` (links that are already chosen). Open
/// threads come first, newest first. Archived threads come last. `query` matches the title and
/// the project name, ignoring case.
pub fn thread_options(
    snap: &Snapshot,
    server: ServerId,
    workspace: WorkspaceId,
    exclude: Option<SessionId>,
    skip: &[SessionId],
    query: &str,
    now_ms: i64,
) -> Vec<ThreadOption> {
    let Some(s) = snap.server(server) else {
        return Vec::new();
    };
    let q = query.trim().to_lowercase();
    let mut out: Vec<ThreadOption> = s
        .sessions
        .iter()
        .chain(
            s.children
                .iter()
                .filter(|c| c.trigger == SessionTrigger::SideChat),
        )
        .filter(|x| {
            x.workspace_id == workspace
                && Some(x.id) != exclude
                && !skip.contains(&x.id)
                && x.trigger != SessionTrigger::Delegate
        })
        .map(|x| {
            let project = x.project_id.and_then(|id| {
                s.projects
                    .iter()
                    .find(|p| p.id == id)
                    .map(|p| p.name.clone())
            });
            let at =
                parse_time_ms(x.last_activity_at.as_ref().unwrap_or(&x.created_at)).unwrap_or(0);
            ThreadOption {
                id: x.id,
                title: session_title(x),
                project,
                status: x.status,
                archived: x.archived_at.is_some(),
                age: relative_time(now_ms, at),
                activity_ms: at,
            }
        })
        .filter(|o| {
            q.is_empty()
                || o.title.to_lowercase().contains(&q)
                || o.project
                    .as_ref()
                    .is_some_and(|p| p.to_lowercase().contains(&q))
        })
        .collect();
    out.sort_by(|a, b| {
        a.archived
            .cmp(&b.archived)
            .then(b.activity_ms.cmp(&a.activity_ms))
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::testutil::*;
    use perry_client_core::mailbox::parse_time_ms;

    fn sid(n: u64) -> SessionId {
        id(n).parse().unwrap()
    }

    #[test]
    fn open_threads_come_first_newest_first_and_archived_last() {
        let mut snap = two_servers();
        let now = parse_time_ms("2026-03-10T00:00:00Z").unwrap();
        snap.servers[0].sessions[0].archived_at = Some("2026-03-05T00:00:00Z".to_owned());
        // Session 10 is archived but 11 and 12 are open. 11 is the newest.
        let list = thread_options(&snap, ServerId(1), sid_ws(1), None, &[], "", now);
        let ids: Vec<_> = list.iter().map(|o| o.id).collect();
        assert_eq!(ids, vec![sid(11), sid(12), sid(10)]);
        assert!(list[2].archived && !list[0].archived);
        assert_eq!(list[0].project.as_deref(), Some("api"));
        assert_eq!(list[0].age, "1w");
    }

    fn sid_ws(n: u64) -> WorkspaceId {
        id(n).parse().unwrap()
    }

    #[test]
    fn the_list_leaves_out_the_session_the_chosen_links_and_delegates() {
        let mut snap = two_servers();
        let mut delegate = session(13, 1, 1, "idle", "2026-03-04T00:00:00Z");
        delegate.trigger = SessionTrigger::Delegate;
        snap.servers[0].sessions.push(delegate);
        let list = thread_options(
            &snap,
            ServerId(1),
            sid_ws(1),
            Some(sid(10)),
            &[sid(12)],
            "",
            0,
        );
        let ids: Vec<_> = list.iter().map(|o| o.id).collect();
        assert_eq!(ids, vec![sid(11)]);
    }

    #[test]
    fn the_query_matches_the_title_and_the_project() {
        let mut snap = two_servers();
        snap.servers[0].sessions[0].title = Some("Fix the login".to_owned());
        let by_title = thread_options(&snap, ServerId(1), sid_ws(1), None, &[], "LOGIN", 0);
        assert_eq!(by_title.len(), 1);
        let by_project = thread_options(&snap, ServerId(1), sid_ws(1), None, &[], "web", 0);
        assert_eq!(by_project.len(), 1);
        assert_eq!(by_project[0].id, sid(12));
    }
}
