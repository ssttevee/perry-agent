//! The model of the tree view of the sidebar (design v5 section 5.2): projects, then threads,
//! then the children of a thread (delegates and side chats), and so on. It does not use GPUI.
//!
//! Order:
//!
//! - Projects: by name (case ignored). The "Chats" node (threads with no project) is last.
//! - Top-level threads of a project: newest activity first.
//! - Children of a thread: oldest first, so they read in the order that they started.
//!
//! Archived threads are not in the tree.

use super::mailbox::{WorkspaceKey, chats_id, workspace_projects};
use super::snapshot::{Snapshot, session_title};
use perry_client_core::mailbox::parse_time_ms;
use perry_client_core::{MailboxGroup, SessionKey, mailbox_state};
use perry_protocol::{ProjectId, Session, SessionStatus};
use std::collections::{HashMap, HashSet};

/// The activity state of a thread. It decides the dot of the row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DotState {
    /// The agent runs: an accent dot that pulses.
    Running,
    /// The thread waits for the user (a request or a question): amber.
    Waiting,
    /// The last run failed: red.
    Error,
    /// New output that the user has not seen: a filled accent dot.
    Unread,
    /// Idle and read: a dim hollow dot.
    Idle,
    /// Settled: no dot, and the text is dim.
    Settled,
}

/// The dot state from the status of the session and the mailbox state. Settled wins, then the
/// run state, then the unread mark.
pub fn dot_state(status: SessionStatus, group: MailboxGroup, done_unread: bool) -> DotState {
    if group == MailboxGroup::Settled {
        return DotState::Settled;
    }
    match status {
        SessionStatus::Running => DotState::Running,
        SessionStatus::WaitingUi => DotState::Waiting,
        SessionStatus::Error => DotState::Error,
        _ if done_unread => DotState::Unread,
        _ => DotState::Idle,
    }
}

/// One thread of the tree.
#[derive(Debug, Clone, PartialEq)]
pub struct TreeThread {
    pub key: SessionKey,
    pub title: String,
    pub dot: DotState,
    pub settled: bool,
    /// The session is private: only its owner sees it. The row shows a lock.
    pub private: bool,
    /// The number of children that the server counts. It can be larger than `children.len()`
    /// while the client has not loaded all of them.
    pub child_count: u64,
    pub children: Vec<TreeThread>,
    /// A child (a delegate or a side chat) has no project node of its own.
    pub project_id: Option<ProjectId>,
    activity_ms: i64,
    created_ms: i64,
}

impl TreeThread {
    /// `true` if the row has a chevron: it has children, loaded or not.
    pub fn expandable(&self) -> bool {
        self.child_count > 0 || !self.children.is_empty()
    }

    /// The time of the latest activity, in milliseconds.
    pub fn activity_ms(&self) -> i64 {
        self.activity_ms
    }

    /// The number of threads in this subtree, this one included.
    pub fn count(&self) -> usize {
        1 + self.children.iter().map(TreeThread::count).sum::<usize>()
    }
}

/// One project node of the tree.
#[derive(Debug, Clone, PartialEq)]
pub struct TreeProject {
    /// `None` is the "Chats" node.
    pub id: Option<ProjectId>,
    pub name: String,
    pub threads: Vec<TreeThread>,
}

impl TreeProject {
    /// The ID that the project filter uses for this node.
    pub fn filter_id(&self) -> ProjectId {
        self.id.unwrap_or_else(chats_id)
    }
}

fn time(text: &Option<String>) -> Option<i64> {
    text.as_deref().and_then(parse_time_ms)
}

fn make_thread(
    snap: &Snapshot,
    key: WorkspaceKey,
    s: &Session,
    by_parent: &HashMap<perry_protocol::SessionId, Vec<&Session>>,
    now_ms: i64,
    depth: usize,
) -> TreeThread {
    let server = snap.server(key.server).expect("the server exists");
    let marks = server.marks.get(&s.id);
    let state = mailbox_state(s, marks, now_ms);
    let created_ms = parse_time_ms(&s.created_at).unwrap_or(0);
    let activity_ms = [
        Some(created_ms),
        time(&s.last_prompt_at),
        time(&s.last_run_ended_at),
        marks.and_then(|m| time(&m.unsettled_at)),
    ]
    .into_iter()
    .flatten()
    .max()
    .unwrap_or(created_ms);
    let mut children: Vec<TreeThread> = Vec::new();
    // A depth limit protects against a parent loop in bad data.
    if depth < 32
        && let Some(list) = by_parent.get(&s.id)
    {
        children = list
            .iter()
            .map(|c| make_thread(snap, key, c, by_parent, now_ms, depth + 1))
            .collect();
        children.sort_by(|a, b| {
            a.created_ms
                .cmp(&b.created_ms)
                .then(a.key.id.cmp(&b.key.id))
        });
    }
    TreeThread {
        key: SessionKey::new(key.server, s.id),
        title: session_title(s),
        dot: dot_state(s.status, state.group, state.done_unread),
        settled: state.group == MailboxGroup::Settled,
        private: s.private,
        child_count: s.child_count,
        children,
        project_id: s.project_id,
        activity_ms,
        created_ms,
    }
}

/// Keep the threads that match and the ancestors of the threads that match. A thread that
/// matches keeps all its children.
fn prune(threads: Vec<TreeThread>, needle: &str) -> Vec<TreeThread> {
    threads
        .into_iter()
        .filter_map(|mut t| {
            if t.title.to_lowercase().contains(needle) {
                return Some(t);
            }
            t.children = prune(std::mem::take(&mut t.children), needle);
            (!t.children.is_empty()).then_some(t)
        })
        .collect()
}

/// Remove the settled threads that have no visible descendant. A settled thread with an
/// unsettled descendant stays, and so does a settled thread whose children the client has not
/// all loaded (a hidden child could be unsettled).
fn hide_settled(threads: Vec<TreeThread>) -> Vec<TreeThread> {
    threads
        .into_iter()
        .filter_map(|mut t| {
            let loaded = u64::try_from(t.children.len()).unwrap_or(u64::MAX);
            t.children = hide_settled(std::mem::take(&mut t.children));
            let unknown = loaded < t.child_count;
            (!t.settled || !t.children.is_empty() || unknown).then_some(t)
        })
        .collect()
}

/// Build the tree of a workspace.
///
/// - `filter` is the project filter (empty means all projects, `chats_id()` is the chats).
/// - `query` is the search text. With a query, a node that matches stays with its ancestors,
///   and the rest goes away. A query that matches the name of a project keeps all its threads.
/// - `show_settled == false` hides the settled threads that have no unsettled descendant. A
///   query obeys this too: it finds only the threads that stay in the tree.
/// - Archived threads and children are left out.
pub fn build_tree(
    snap: &Snapshot,
    key: WorkspaceKey,
    filter: &[ProjectId],
    query: &str,
    show_settled: bool,
    now_ms: i64,
) -> Vec<TreeProject> {
    let Some(server) = snap.server(key.server) else {
        return Vec::new();
    };
    let live = |s: &&Session| s.workspace_id == key.workspace && s.archived_at.is_none();
    // The children of each thread. A child whose parent is archived or unknown is not shown.
    let mut by_parent: HashMap<perry_protocol::SessionId, Vec<&Session>> = HashMap::new();
    for c in server.children.iter().chain(
        server
            .sessions
            .iter()
            .filter(|s| s.parent_session_id.is_some()),
    ) {
        if let (true, Some(parent)) = (live(&c), c.parent_session_id) {
            let list = by_parent.entry(parent).or_default();
            if !list.iter().any(|x| x.id == c.id) {
                list.push(c);
            }
        }
    }
    let mut roots: HashMap<Option<ProjectId>, Vec<TreeThread>> = HashMap::new();
    for s in server
        .sessions
        .iter()
        .filter(|s| s.parent_session_id.is_none())
        .filter(live)
    {
        roots
            .entry(s.project_id)
            .or_default()
            .push(make_thread(snap, key, s, &by_parent, now_ms, 0));
    }
    let wanted =
        |id: Option<ProjectId>| filter.is_empty() || filter.contains(&id.unwrap_or_else(chats_id));
    let needle = query.trim().to_lowercase();
    let mut out: Vec<TreeProject> = Vec::new();
    let mut projects = workspace_projects(snap, key);
    projects.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then(a.id.cmp(&b.id))
    });
    let mut seen: HashSet<ProjectId> = HashSet::new();
    let mut nodes: Vec<(Option<ProjectId>, String)> = projects
        .iter()
        .map(|p| {
            seen.insert(p.id);
            (Some(p.id), p.name.clone())
        })
        .collect();
    // A thread of a project that is archived or unknown still shows, under its name.
    let mut extra: Vec<ProjectId> = roots
        .keys()
        .flatten()
        .filter(|id| !seen.contains(id))
        .copied()
        .collect();
    extra.sort();
    for id in extra {
        let name = server
            .projects
            .iter()
            .find(|p| p.id == id)
            .map_or_else(|| "?".to_owned(), |p| p.name.clone());
        nodes.push((Some(id), name));
    }
    nodes.push((None, "Chats".to_owned()));
    for (id, name) in nodes {
        if !wanted(id) {
            continue;
        }
        let mut threads = roots.remove(&id).unwrap_or_default();
        threads.sort_by(|a, b| {
            b.activity_ms
                .cmp(&a.activity_ms)
                .then(a.key.id.cmp(&b.key.id))
        });
        if !show_settled {
            threads = hide_settled(threads);
        }
        if !needle.is_empty() && !name.to_lowercase().contains(&needle) {
            threads = prune(threads, &needle);
            if threads.is_empty() {
                continue;
            }
        }
        // Without a query, the "Chats" node shows only when it has threads or the filter asks
        // for it.
        if id.is_none() && threads.is_empty() && filter.is_empty() {
            continue;
        }
        out.push(TreeProject { id, name, threads });
    }
    out
}

/// All threads in a list of subtrees, in display order.
pub fn flatten(threads: &[TreeThread]) -> Vec<&TreeThread> {
    let mut out = Vec::new();
    for t in threads {
        out.push(t);
        out.extend(flatten(&t.children));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::testutil::*;
    use perry_client_core::ServerId;
    use perry_protocol::SessionMarks;
    use serde_json::json;

    fn ws() -> WorkspaceKey {
        WorkspaceKey {
            server: ServerId(1),
            workspace: id(1).parse().unwrap(),
        }
    }

    const NOW: i64 = 1_800_000_000_000;

    /// A session with a title, a creation time and an optional parent.
    fn thread(n: u64, p: Option<u64>, parent: Option<u64>, title: &str, created: &str) -> Session {
        let mut v = session_value(n, 1, p.unwrap_or(1), "idle", created);
        v["title"] = json!(title);
        v["created_at"] = json!(created);
        v["last_prompt_at"] = json!(created);
        v["last_run_ended_at"] = json!(created);
        if p.is_none() {
            v["project_id"] = json!(null);
        }
        if let Some(parent) = parent {
            v["parent_session_id"] = json!(id(parent));
            v["trigger"] = json!("delegate");
        }
        serde_json::from_value(v).unwrap()
    }

    fn snap(sessions: Vec<Session>, children: Vec<Session>) -> Snapshot {
        let mut a = server(1, "alpha");
        a.workspaces = vec![workspace(1, "team")];
        a.projects = vec![project(1, 1, "web"), project(2, 1, "api")];
        a.sessions = sessions;
        a.children = children;
        Snapshot { servers: vec![a] }
    }

    #[test]
    fn a_tree_nests_to_depth_three() {
        let s = snap(
            vec![thread(10, Some(1), None, "root", "2026-11-01T00:00:00Z")],
            vec![
                thread(11, Some(1), Some(10), "child", "2026-11-01T01:00:00Z"),
                thread(12, Some(1), Some(11), "grandchild", "2026-11-01T02:00:00Z"),
                thread(13, Some(1), Some(12), "great", "2026-11-01T03:00:00Z"),
            ],
        );
        let tree = build_tree(&s, ws(), &[], "", true, NOW);
        let root = &tree.iter().find(|p| p.name == "web").unwrap().threads[0];
        assert_eq!(root.title, "root");
        assert_eq!(root.children[0].title, "child");
        assert_eq!(root.children[0].children[0].children[0].title, "great");
        assert_eq!(root.count(), 4);
    }

    #[test]
    fn projects_sort_by_name_and_chats_come_last() {
        let s = snap(
            vec![
                thread(10, None, None, "a chat", "2026-11-01T00:00:00Z"),
                thread(11, Some(1), None, "in web", "2026-11-01T00:00:00Z"),
                thread(12, Some(2), None, "in api", "2026-11-01T00:00:00Z"),
            ],
            vec![],
        );
        let names: Vec<_> = build_tree(&s, ws(), &[], "", true, NOW)
            .into_iter()
            .map(|p| p.name)
            .collect();
        assert_eq!(names, ["api", "web", "Chats"]);
    }

    #[test]
    fn threads_sort_newest_first_and_children_oldest_first() {
        let s = snap(
            vec![
                thread(10, Some(1), None, "old", "2026-11-01T00:00:00Z"),
                thread(11, Some(1), None, "new", "2026-11-05T00:00:00Z"),
            ],
            vec![
                thread(21, Some(1), Some(11), "second", "2026-11-05T02:00:00Z"),
                thread(20, Some(1), Some(11), "first", "2026-11-05T01:00:00Z"),
            ],
        );
        let tree = build_tree(&s, ws(), &[], "", true, NOW);
        let titles: Vec<_> = tree[1].threads.iter().map(|t| t.title.as_str()).collect();
        assert_eq!(titles, ["new", "old"]);
        let kids: Vec<_> = tree[1].threads[0]
            .children
            .iter()
            .map(|t| t.title.as_str())
            .collect();
        assert_eq!(kids, ["first", "second"]);
    }

    #[test]
    fn a_search_keeps_the_ancestors_of_a_match() {
        let s = snap(
            vec![
                thread(10, Some(1), None, "root", "2026-11-01T00:00:00Z"),
                thread(11, Some(1), None, "other", "2026-11-02T00:00:00Z"),
            ],
            vec![
                thread(12, Some(1), Some(10), "mid", "2026-11-01T01:00:00Z"),
                thread(13, Some(1), Some(12), "needle here", "2026-11-01T02:00:00Z"),
                thread(14, Some(1), Some(12), "sibling", "2026-11-01T03:00:00Z"),
            ],
        );
        let tree = build_tree(&s, ws(), &[], "NEEDLE", true, NOW);
        assert_eq!(tree.len(), 1);
        assert_eq!(tree[0].threads.len(), 1);
        let root = &tree[0].threads[0];
        assert_eq!(root.title, "root");
        assert_eq!(root.children.len(), 1);
        assert_eq!(root.children[0].title, "mid");
        assert_eq!(root.children[0].children.len(), 1);
        assert_eq!(root.children[0].children[0].title, "needle here");
        // A query that matches a project name keeps all its threads.
        assert_eq!(
            build_tree(&s, ws(), &[], "web", true, NOW)[0].threads.len(),
            2
        );
    }

    #[test]
    fn the_filter_and_archive_apply() {
        let mut archived = thread(12, Some(2), None, "gone", "2026-11-01T00:00:00Z");
        archived.archived_at = Some("2026-11-02T00:00:00Z".to_owned());
        let s = snap(
            vec![
                thread(10, Some(1), None, "web one", "2026-11-01T00:00:00Z"),
                thread(11, Some(2), None, "api one", "2026-11-01T00:00:00Z"),
                archived,
            ],
            vec![],
        );
        let only_web = build_tree(&s, ws(), &[id(1).parse().unwrap()], "", true, NOW);
        assert_eq!(only_web.len(), 1);
        assert_eq!(only_web[0].name, "web");
        let all = build_tree(&s, ws(), &[], "", true, NOW);
        let api = all.iter().find(|p| p.name == "api").unwrap();
        assert_eq!(api.threads.len(), 1);
        assert_eq!(api.threads[0].title, "api one");
    }

    #[test]
    fn another_workspace_gives_no_projects_or_threads() {
        let s = snap(
            vec![thread(10, Some(1), None, "x", "2026-11-01T00:00:00Z")],
            vec![],
        );
        let other = WorkspaceKey {
            server: ServerId(1),
            workspace: id(77).parse().unwrap(),
        };
        assert!(build_tree(&s, other, &[], "", true, NOW).is_empty());
    }

    #[test]
    fn the_dot_state_follows_the_activity_state() {
        use MailboxGroup::*;
        use SessionStatus::*;
        assert_eq!(dot_state(Running, Working, false), DotState::Running);
        assert_eq!(dot_state(WaitingUi, Active, false), DotState::Waiting);
        assert_eq!(dot_state(Error, Active, true), DotState::Error);
        assert_eq!(dot_state(Idle, Active, true), DotState::Unread);
        assert_eq!(dot_state(Idle, Active, false), DotState::Idle);
        assert_eq!(dot_state(Stopped, Active, false), DotState::Idle);
        assert_eq!(dot_state(Running, Settled, false), DotState::Settled);
        assert_eq!(dot_state(Idle, Settled, true), DotState::Settled);
    }

    fn settle(s: &mut Snapshot, n: u64) {
        let sid = id(n).parse().unwrap();
        s.servers[0].marks.insert(
            sid,
            SessionMarks {
                session_id: sid,
                settled_rev: Some(0),
                settled_at: Some("2026-11-20T00:00:00Z".to_owned()),
                unsettled_at: None,
                seen_rev: Some(0),
                version: 0,
            },
        );
    }

    fn visible(s: &Snapshot, query: &str, show_settled: bool) -> Vec<String> {
        let tree = build_tree(s, ws(), &[], query, show_settled, NOW);
        tree.iter()
            .flat_map(|p| flatten(&p.threads))
            .map(|t| t.title.clone())
            .collect()
    }

    #[test]
    fn settled_threads_are_hidden_unless_they_have_unsettled_descendants() {
        let mut s = snap(
            vec![
                thread(10, Some(1), None, "done leaf", "2026-11-01T00:00:00Z"),
                thread(20, Some(1), None, "done parent", "2026-11-01T00:00:00Z"),
                thread(30, Some(1), None, "open", "2027-01-15T07:00:00Z"),
                thread(40, Some(1), None, "done tree", "2026-11-01T00:00:00Z"),
            ],
            vec![
                thread(21, Some(1), Some(20), "open child", "2027-01-15T07:00:00Z"),
                thread(41, Some(1), Some(40), "done child", "2026-11-01T01:00:00Z"),
                thread(
                    42,
                    Some(1),
                    Some(41),
                    "done grandchild",
                    "2026-11-01T02:00:00Z",
                ),
            ],
        );
        for n in [10, 20, 40, 41, 42] {
            settle(&mut s, n);
        }
        s.servers[0].sessions[1].child_count = 1;
        s.servers[0].sessions[3].child_count = 1;
        s.servers[0].children[1].child_count = 1;
        let hidden = visible(&s, "", false);
        assert!(hidden.contains(&"open".to_owned()));
        // A settled parent stays for its unsettled child.
        assert!(hidden.contains(&"done parent".to_owned()));
        assert!(hidden.contains(&"open child".to_owned()));
        // A settled subtree goes away as a whole.
        for gone in ["done leaf", "done tree", "done child", "done grandchild"] {
            assert!(!hidden.contains(&gone.to_owned()), "{gone}");
        }
        assert_eq!(visible(&s, "", true).len(), 7);
    }

    #[test]
    fn a_settled_parent_with_unloaded_children_stays_and_a_search_obeys_show_settled() {
        let mut s = snap(
            vec![thread(
                10,
                Some(1),
                None,
                "done parent",
                "2026-11-01T00:00:00Z",
            )],
            vec![],
        );
        settle(&mut s, 10);
        s.servers[0].sessions[0].child_count = 2;
        assert_eq!(visible(&s, "", false), ["done parent"]);
        s.servers[0].sessions[0].child_count = 0;
        assert!(visible(&s, "", false).is_empty());
        // A search obeys the toggle: the settled thread is hidden until the toggle is on.
        assert!(visible(&s, "done", false).is_empty());
        assert_eq!(visible(&s, "done", true), ["done parent"]);
    }

    #[test]
    fn a_search_hides_settled_threads_but_keeps_a_settled_parent_of_a_match() {
        let mut s = snap(
            vec![
                thread(10, Some(1), None, "fix done", "2026-11-01T00:00:00Z"),
                thread(20, Some(1), None, "fix parent", "2026-11-01T00:00:00Z"),
            ],
            vec![thread(
                21,
                Some(1),
                Some(20),
                "fix child",
                "2027-01-15T07:00:00Z",
            )],
        );
        for n in [10, 20] {
            settle(&mut s, n);
        }
        s.servers[0].sessions[1].child_count = 1;
        // The settled leaf is hidden. The settled parent stays for the unsettled match.
        assert_eq!(visible(&s, "fix", false), ["fix parent", "fix child"]);
        assert_eq!(visible(&s, "child", false), ["fix parent", "fix child"]);
        assert_eq!(visible(&s, "fix", true).len(), 3);
    }

    #[test]
    fn a_settled_thread_has_no_dot() {
        let mut s = snap(
            vec![thread(10, Some(1), None, "done", "2026-11-01T00:00:00Z")],
            vec![],
        );
        let sid = id(10).parse().unwrap();
        s.servers[0].marks.insert(
            sid,
            SessionMarks {
                session_id: sid,
                settled_rev: Some(0),
                settled_at: Some("2026-11-20T00:00:00Z".to_owned()),
                unsettled_at: None,
                seen_rev: Some(0),
                version: 0,
            },
        );
        let tree = build_tree(&s, ws(), &[], "", true, NOW);
        let web = tree.iter().find(|p| p.name == "web").unwrap();
        assert_eq!(web.threads[0].dot, DotState::Settled);
        assert!(web.threads[0].settled);
    }
}
