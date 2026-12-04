//! The threads that the "Link thread" popover offers (WI-075, design-v5 section 8). Since
//! WI-148 the popover has one group for the own workspace and one for each linked workspace
//! (design v9 section 10.4).

use super::mailbox::relative_time;
use super::snapshot::{Snapshot, session_title};
use perry_client_core::mailbox::parse_time_ms;
use perry_client_core::{LinkedGroup, ServerId};
use perry_protocol::workspace_links::LinkedWorkspace;
use perry_protocol::{Project, Session, SessionId, SessionStatus, SessionTrigger, WorkspaceId};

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
    /// The linked workspace of the thread. `None` for a thread of the own workspace.
    pub workspace: Option<LinkedWorkspace>,
}

/// One group of the popover: the threads of one workspace that match the search.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadGroup {
    /// The name of the workspace (the heading).
    pub name: String,
    /// `None` for the own workspace.
    pub workspace: Option<LinkedWorkspace>,
    pub options: Vec<ThreadOption>,
}

/// The text of a chip or a header for a thread of another workspace: "<workspace> / <title>".
/// A thread of the own workspace has the title only.
pub fn link_label(workspace: Option<&str>, title: &str) -> String {
    match workspace {
        Some(w) => format!("{w} / {title}"),
        None => title.to_owned(),
    }
}

fn option_of(
    x: &Session,
    projects: &[Project],
    workspace: Option<&LinkedWorkspace>,
    now_ms: i64,
) -> ThreadOption {
    let project = x
        .project_id
        .and_then(|id| projects.iter().find(|p| p.id == id).map(|p| p.name.clone()));
    let at = parse_time_ms(x.last_activity_at.as_ref().unwrap_or(&x.created_at)).unwrap_or(0);
    ThreadOption {
        id: x.id,
        title: session_title(x),
        project,
        status: x.status,
        archived: x.archived_at.is_some(),
        age: relative_time(now_ms, at),
        activity_ms: at,
        workspace: workspace.cloned(),
    }
}

/// Keep the options that match `query` (title and project name, no case). Open threads come
/// first, newest first. Archived threads come last.
fn finish(mut out: Vec<ThreadOption>, query: &str) -> Vec<ThreadOption> {
    let q = query.trim().to_lowercase();
    out.retain(|o| {
        q.is_empty()
            || o.title.to_lowercase().contains(&q)
            || o.project
                .as_ref()
                .is_some_and(|p| p.to_lowercase().contains(&q))
    });
    out.sort_by(|a, b| {
        a.archived
            .cmp(&b.archived)
            .then(b.activity_ms.cmp(&a.activity_ms))
    });
    out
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
    let out = s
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
        .map(|x| option_of(x, &s.projects, None, now_ms))
        .collect();
    finish(out, query)
}

/// The groups of the popover: the own workspace first, then each linked workspace (`linked`
/// is sorted by name). A group with no match is left out, except that the own group is always
/// the first one when it has a match. The same filters as [`thread_options`] apply to each.
#[allow(clippy::too_many_arguments)]
pub fn thread_groups(
    snap: &Snapshot,
    linked: &[LinkedGroup],
    server: ServerId,
    workspace: WorkspaceId,
    exclude: Option<SessionId>,
    skip: &[SessionId],
    query: &str,
    now_ms: i64,
) -> Vec<ThreadGroup> {
    let mut groups = Vec::new();
    let own = thread_options(snap, server, workspace, exclude, skip, query, now_ms);
    if !own.is_empty() {
        let name = snap
            .server(server)
            .and_then(|s| s.workspaces.iter().find(|w| w.id == workspace))
            .map_or_else(|| "This workspace".to_owned(), |w| w.name.clone());
        groups.push(ThreadGroup {
            name,
            workspace: None,
            options: own,
        });
    }
    let projects: &[Project] = snap.server(server).map_or(&[], |s| s.projects.as_slice());
    for g in linked {
        let out = g
            .sessions
            .iter()
            .filter(|x| {
                Some(x.id) != exclude
                    && !skip.contains(&x.id)
                    && x.trigger != SessionTrigger::Delegate
            })
            .map(|x| {
                let own;
                let list: &[Project] = if g.projects.is_empty() {
                    projects
                } else {
                    own = g.projects.as_slice();
                    own
                };
                option_of(x, list, Some(&g.workspace), now_ms)
            })
            .collect();
        let options = finish(out, query);
        if !options.is_empty() {
            groups.push(ThreadGroup {
                name: g.workspace.name.clone(),
                workspace: Some(g.workspace.clone()),
                options,
            });
        }
    }
    groups
}

/// The title of a thread that a chip shows: the live title if the client knows the thread, else
/// the title in the linked groups, else a short name from the id.
pub fn chip_title(
    snap: &Snapshot,
    linked: &[LinkedGroup],
    server: ServerId,
    id: SessionId,
) -> String {
    if let Some(s) = snap.any_session(perry_client_core::SessionKey::new(server, id)) {
        return session_title(s);
    }
    if let Some(s) = linked
        .iter()
        .flat_map(|g| g.sessions.iter())
        .find(|s| s.id == id)
    {
        return session_title(s);
    }
    let text = id.to_string();
    format!("Thread {}", &text[text.len().saturating_sub(6)..])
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

    fn fabrum() -> LinkedWorkspace {
        LinkedWorkspace {
            id: sid_ws(7),
            name: "Fabrum".to_owned(),
            slug: "fabrum".to_owned(),
        }
    }

    fn group(sessions: Vec<Session>) -> LinkedGroup {
        LinkedGroup {
            workspace: fabrum(),
            sessions,
            projects: vec![project(9, 7, "widgets")],
        }
    }

    #[test]
    fn the_own_group_comes_first_then_each_linked_group() {
        let snap = two_servers();
        let linked = [group(vec![
            session(40, 7, 9, "idle", "2026-03-01T00:00:00Z"),
            session(41, 7, 9, "idle", "2026-03-05T00:00:00Z"),
        ])];
        let groups = thread_groups(&snap, &linked, ServerId(1), sid_ws(1), None, &[], "", 0);
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].name, "team");
        assert!(groups[0].workspace.is_none());
        assert_eq!(groups[1].name, "Fabrum");
        assert_eq!(groups[1].workspace, Some(fabrum()));
        // Newest first inside a group. Each option knows its workspace.
        let ids: Vec<_> = groups[1].options.iter().map(|o| o.id).collect();
        assert_eq!(ids, vec![sid(41), sid(40)]);
        assert!(groups[1].options.iter().all(|o| o.workspace.is_some()));
        assert!(groups[0].options.iter().all(|o| o.workspace.is_none()));
    }

    #[test]
    fn search_and_skip_apply_to_a_linked_group_and_an_empty_group_goes() {
        let snap = two_servers();
        let mut a = session(40, 7, 9, "idle", "2026-03-01T00:00:00Z");
        a.title = Some("Button spec".to_owned());
        let mut b = session(41, 7, 9, "idle", "2026-03-02T00:00:00Z");
        b.title = Some("Card spec".to_owned());
        let linked = [group(vec![a, b])];
        let by_title = thread_groups(
            &snap,
            &linked,
            ServerId(1),
            sid_ws(1),
            None,
            &[],
            "BUTTON",
            0,
        );
        assert_eq!(by_title.len(), 1);
        assert_eq!(by_title[0].options[0].id, sid(40));
        // The skip list leaves out a chosen link, so the group has one row.
        let skipped = thread_groups(
            &snap,
            &linked,
            ServerId(1),
            sid_ws(1),
            None,
            &[sid(40)],
            "spec",
            0,
        );
        assert_eq!(skipped.len(), 1);
        assert_eq!(skipped[0].options.len(), 1);
        assert_eq!(skipped[0].options[0].id, sid(41));
        // Nothing matches: no group at all.
        assert!(
            thread_groups(&snap, &linked, ServerId(1), sid_ws(1), None, &[], "zzz", 0).is_empty()
        );
    }

    #[test]
    fn the_search_finds_a_linked_thread_by_the_project_of_its_workspace() {
        let snap = two_servers();
        let linked = [group(vec![session(
            40,
            7,
            9,
            "idle",
            "2026-03-01T00:00:00Z",
        )])];
        let groups = thread_groups(
            &snap,
            &linked,
            ServerId(1),
            sid_ws(1),
            None,
            &[],
            "widgets",
            0,
        );
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].options[0].project.as_deref(), Some("widgets"));
    }

    #[test]
    fn a_linked_group_leaves_out_delegates() {
        let snap = two_servers();
        let mut delegate = session(40, 7, 9, "idle", "2026-03-01T00:00:00Z");
        delegate.trigger = SessionTrigger::Delegate;
        let linked = [group(vec![delegate])];
        let groups = thread_groups(&snap, &linked, ServerId(1), sid_ws(1), None, &[], "", 0);
        assert_eq!(groups.len(), 1);
    }

    #[test]
    fn the_label_has_the_workspace_only_for_another_workspace() {
        assert_eq!(
            link_label(Some("Fabrum"), "Button spec"),
            "Fabrum / Button spec"
        );
        assert_eq!(link_label(None, "Button spec"), "Button spec");
    }

    #[test]
    fn the_chip_title_uses_the_live_session_then_the_linked_group_then_the_id() {
        let snap = two_servers();
        let mut t = session(40, 7, 9, "idle", "2026-03-01T00:00:00Z");
        t.title = Some("Button spec".to_owned());
        let linked = [group(vec![t])];
        assert_eq!(
            chip_title(&snap, &linked, ServerId(1), sid(40)),
            "Button spec"
        );
        // A thread in neither list has a short name from its id.
        assert!(chip_title(&snap, &linked, ServerId(1), sid(99)).starts_with("Thread "));
    }
}
