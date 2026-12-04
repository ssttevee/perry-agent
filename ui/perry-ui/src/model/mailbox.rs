//! The model of the sidebar: the current workspace, the workspace switcher, the project filter,
//! the search and the mailbox lists. It does not use GPUI.
//!
//! The rules that decide the group of a session are in `perry_client_core::mailbox_state`. This
//! module only calls that function and then sorts, filters and pages the rows
//! (design v2 sections 4.1 to 4.3).

use super::local_settings::SettingKey;
use super::snapshot::{ServerSnapshot, Snapshot, session_title};
use perry_client_core::mailbox::parse_time_ms;
use perry_client_core::{
    ConnectionStatus, MailboxGroup, MailboxState, ServerId, SessionKey, mailbox_state,
};
use perry_protocol::{
    Project, ProjectId, RunnerState, SessionStatus, SessionTrigger, Workspace, WorkspaceId,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// The Settled shelf shows this many rows first.
pub const SETTLED_FIRST_PAGE: usize = 10;
/// "Show more" adds this many rows to the Settled shelf.
pub const SETTLED_NEXT_PAGE: usize = 25;
/// The workspace switcher has a filter field above this number of workspaces.
pub const SWITCHER_FILTER_MIN: usize = 8;

// ---------------------------------------------------------------------------------------------
// Local settings

/// A workspace of a server.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct WorkspaceKey {
    pub server: ServerId,
    pub workspace: WorkspaceId,
}

impl WorkspaceKey {
    /// The text key of the workspace in a map of local settings.
    fn text(&self) -> String {
        format!("{}:{}", self.server.0, self.workspace)
    }
}

/// The workspace that the sidebar shows (`server_id`, `workspace_id`). `None` until the user
/// chooses one.
pub struct CurrentWorkspaceSetting;

impl SettingKey for CurrentWorkspaceSetting {
    type Value = Option<WorkspaceKey>;
    const KEY: &'static str = "sidebar.workspace";
    fn default_value() -> Self::Value {
        None
    }
}

/// The project filter of each workspace. An empty list means "All projects".
pub struct ProjectFilterSetting;

impl SettingKey for ProjectFilterSetting {
    type Value = BTreeMap<String, Vec<ProjectId>>;
    const KEY: &'static str = "sidebar.project_filter";
    fn default_value() -> Self::Value {
        BTreeMap::new()
    }
}

/// The Working shelf is open. The default is collapsed.
pub struct WorkingShelfOpenSetting;

impl SettingKey for WorkingShelfOpenSetting {
    type Value = bool;
    const KEY: &'static str = "sidebar.working_open";
    fn default_value() -> bool {
        false
    }
}

/// The Settled shelf is open. The default is collapsed.
pub struct SettledShelfOpenSetting;

impl SettingKey for SettledShelfOpenSetting {
    type Value = bool;
    const KEY: &'static str = "sidebar.settled_open";
    fn default_value() -> bool {
        false
    }
}

/// The sidebar shows the tree view (projects, threads, children) and not the mailbox. The
/// default is the mailbox.
pub struct TreeViewSetting;

impl SettingKey for TreeViewSetting {
    type Value = bool;
    const KEY: &'static str = "sidebar.tree_view";
    fn default_value() -> bool {
        false
    }
}

/// The tree view shows the settled threads. The default is to hide them.
pub struct ShowSettledSetting;

impl SettingKey for ShowSettledSetting {
    type Value = bool;
    const KEY: &'static str = "sidebar.show_settled";
    fn default_value() -> bool {
        false
    }
}

/// The default width of the sidebar in logical pixels.
pub const SIDEBAR_DEFAULT_WIDTH: f32 = 256.;
/// The smallest width of the sidebar.
pub const SIDEBAR_MIN_WIDTH: f32 = 200.;
/// The largest width of the sidebar, and its largest part of the window.
pub const SIDEBAR_MAX_WIDTH: f32 = 480.;
const SIDEBAR_MAX_FRACTION: f32 = 0.5;

/// The local setting for the width of the sidebar.
pub struct SidebarWidthSetting;

impl SettingKey for SidebarWidthSetting {
    type Value = f32;
    const KEY: &'static str = "sidebar.width";
    fn default_value() -> f32 {
        SIDEBAR_DEFAULT_WIDTH
    }
}

/// Keep the width of the sidebar between the limits. A value that is not a number gives the
/// default width.
pub fn clamp_sidebar_width(width: f32, window_width: f32) -> f32 {
    let width = if width.is_finite() {
        width
    } else {
        SIDEBAR_DEFAULT_WIDTH
    };
    let max = (window_width * SIDEBAR_MAX_FRACTION).clamp(SIDEBAR_MIN_WIDTH, SIDEBAR_MAX_WIDTH);
    width.clamp(SIDEBAR_MIN_WIDTH, max)
}

/// The filter that is stored for a workspace.
pub fn stored_filter(
    all: &BTreeMap<String, Vec<ProjectId>>,
    workspace: WorkspaceKey,
) -> Vec<ProjectId> {
    all.get(&workspace.text()).cloned().unwrap_or_default()
}

/// Store the filter of one workspace. An empty filter removes the entry.
pub fn store_filter(
    all: &mut BTreeMap<String, Vec<ProjectId>>,
    workspace: WorkspaceKey,
    projects: &[ProjectId],
) {
    if projects.is_empty() {
        all.remove(&workspace.text());
    } else {
        all.insert(workspace.text(), projects.to_vec());
    }
}

// ---------------------------------------------------------------------------------------------
// Workspaces and the switcher

fn live_workspaces(server: &ServerSnapshot) -> impl Iterator<Item = &Workspace> {
    server.workspaces.iter().filter(|w| w.archived_at.is_none())
}

/// The workspace to show. It is the stored one if it still exists. Otherwise it is the first
/// workspace of the first connected server, or else the first workspace of any server.
pub fn resolve_workspace(snap: &Snapshot, stored: Option<WorkspaceKey>) -> Option<WorkspaceKey> {
    let exists = |key: WorkspaceKey| {
        snap.server(key.server)
            .is_some_and(|s| live_workspaces(s).any(|w| w.id == key.workspace))
    };
    if let Some(key) = stored.filter(|k| exists(*k)) {
        return Some(key);
    }
    let first = |connected_only: bool| {
        snap.servers
            .iter()
            .filter(|s| !connected_only || matches!(s.status, ConnectionStatus::Connected))
            .find_map(|s| {
                live_workspaces(s).next().map(|w| WorkspaceKey {
                    server: s.id,
                    workspace: w.id,
                })
            })
    };
    first(true).or_else(|| first(false))
}

/// The text of the switcher button, for example `Home · nas`.
pub fn workspace_label(snap: &Snapshot, key: WorkspaceKey) -> Option<String> {
    let server = snap.server(key.server)?;
    let ws = server.workspaces.iter().find(|w| w.id == key.workspace)?;
    Some(format!("{} · {}", ws.name, server.name))
}

/// One workspace row of the switcher.
#[derive(Debug, Clone, PartialEq)]
pub struct SwitcherWorkspace {
    pub key: WorkspaceKey,
    pub name: String,
    /// The runner state, when it is not `running`.
    pub runner: Option<RunnerState>,
}

/// One server row of the switcher with its workspaces.
#[derive(Debug, Clone, PartialEq)]
pub struct SwitcherServer {
    pub id: ServerId,
    pub name: String,
    pub status: ConnectionStatus,
    pub workspaces: Vec<SwitcherWorkspace>,
}

/// The number of workspaces of all servers.
pub fn workspace_count(snap: &Snapshot) -> usize {
    snap.servers
        .iter()
        .map(|s| live_workspaces(s).count())
        .sum()
}

/// The tree of the switcher. A non-empty `filter` keeps the workspaces whose name contains it
/// (case ignored). A server with no match is hidden, unless its own name matches: then all its
/// workspaces stay.
pub fn switcher_tree(snap: &Snapshot, filter: &str) -> Vec<SwitcherServer> {
    let needle = filter.trim().to_lowercase();
    snap.servers
        .iter()
        .filter_map(|server| {
            let server_match = !needle.is_empty() && server.name.to_lowercase().contains(&needle);
            let workspaces: Vec<_> = live_workspaces(server)
                .filter(|w| {
                    needle.is_empty() || server_match || w.name.to_lowercase().contains(&needle)
                })
                .map(|w| SwitcherWorkspace {
                    key: WorkspaceKey {
                        server: server.id,
                        workspace: w.id,
                    },
                    name: w.name.clone(),
                    runner: (w.runner_state != RunnerState::Running).then_some(w.runner_state),
                })
                .collect();
            (needle.is_empty() || !workspaces.is_empty()).then(|| SwitcherServer {
                id: server.id,
                name: server.name.clone(),
                status: server.status.clone(),
                workspaces,
            })
        })
        .collect()
}

// ---------------------------------------------------------------------------------------------
// Project filter

/// The projects of a workspace that the filter lists.
pub fn workspace_projects(snap: &Snapshot, key: WorkspaceKey) -> Vec<Project> {
    snap.server(key.server)
        .map(|s| {
            s.projects
                .iter()
                .filter(|p| p.workspace_id == key.workspace && p.archived_at.is_none())
                .cloned()
                .collect()
        })
        .unwrap_or_default()
}

/// The first letter of a name in upper case, for the badge. A name with no letter gives `?`.
pub fn initial(name: &str) -> char {
    name.chars()
        .find(|c| c.is_alphanumeric())
        .and_then(|c| c.to_uppercase().next())
        .unwrap_or('?')
}

/// The filter entry (and draft target) for chats: sessions without a project.
///
/// The project filter holds project IDs, and the stored setting has the same shape. This
/// value is a valid UUID v7 with a timestamp of zero, so no real project has it. A draft
/// target with this value means "No project (chat)".
pub fn chats_id() -> ProjectId {
    "00000000-0000-7000-8000-000000000000"
        .parse()
        .expect("the chats ID is a valid UUID v7")
}

/// A click on a project row. Without `additive`, the project becomes the only selected one.
/// With `additive` (Shift), the project is added or removed.
pub fn toggle_project(selected: &mut Vec<ProjectId>, id: ProjectId, additive: bool) {
    if additive {
        if let Some(at) = selected.iter().position(|p| *p == id) {
            selected.remove(at);
        } else {
            selected.push(id);
        }
    } else {
        *selected = vec![id];
    }
}

/// Remove the projects that do not exist in the workspace any more.
pub fn prune_selection(selected: &mut Vec<ProjectId>, projects: &[Project]) {
    selected.retain(|id| *id == chats_id() || projects.iter().any(|p| p.id == *id));
}

/// The look of the project filter button.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FilterBadge {
    /// "All projects": a folder icon.
    All,
    /// One project: its first letter.
    One(char),
    /// Two or more projects: two stacked letters.
    Many(char, char),
    /// Only chats: a chat icon.
    Chats,
}

pub fn filter_badge(selected: &[ProjectId], projects: &[Project]) -> FilterBadge {
    let letters: Vec<char> = selected
        .iter()
        .filter_map(|id| projects.iter().find(|p| p.id == *id))
        .map(|p| initial(&p.name))
        .collect();
    match letters.as_slice() {
        [] if selected.contains(&chats_id()) => FilterBadge::Chats,
        [] => FilterBadge::All,
        [a] => FilterBadge::One(*a),
        [a, b, ..] => FilterBadge::Many(*a, *b),
    }
}

/// The project rows of the filter popover that match its search text.
pub fn filter_projects<'a>(projects: &'a [Project], query: &str) -> Vec<&'a Project> {
    let needle = query.trim().to_lowercase();
    projects
        .iter()
        .filter(|p| needle.is_empty() || p.name.to_lowercase().contains(&needle))
        .collect()
}

/// The project for a new draft: the only selected project, if there is exactly one.
pub fn draft_project(selected: &[ProjectId]) -> Option<ProjectId> {
    match selected {
        [one] => Some(*one),
        _ => None,
    }
}

// ---------------------------------------------------------------------------------------------
// The mailbox

/// One row of the mailbox.
#[derive(Debug, Clone, PartialEq)]
pub struct MailboxRow {
    pub key: SessionKey,
    /// `None` for a chat.
    pub project_id: Option<ProjectId>,
    /// The name of the project. "Chat" for a chat.
    pub project: String,
    pub title: String,
    /// The branch of the worktree, if any.
    pub branch: Option<String>,
    pub model: Option<String>,
    /// The session came from a schedule.
    pub scheduled: bool,
    /// The session is private: only its owner sees it. The row shows a lock.
    pub private: bool,
    /// The number of children (delegates and side chats) that are not archived. The server
    /// keeps it (`Session.child_count`), so it is right after a restart.
    pub children: u64,
    pub status: SessionStatus,
    pub state: MailboxState,
    /// The time of the last prompt, if any (for "Working 12s").
    pub last_prompt_ms: Option<i64>,
    /// The latest time of activity (for the relative time).
    pub activity_ms: i64,
}

/// The rows of the three groups. Each list is sorted as design v2 section 4.3 says.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Mailbox {
    pub active: Vec<MailboxRow>,
    pub working: Vec<MailboxRow>,
    pub settled: Vec<MailboxRow>,
}

impl Mailbox {
    pub fn is_empty(&self) -> bool {
        self.active.is_empty() && self.working.is_empty() && self.settled.is_empty()
    }

    /// The group that holds a session.
    pub fn group_of(&self, key: SessionKey) -> Option<MailboxGroup> {
        let has = |rows: &[MailboxRow]| rows.iter().any(|r| r.key == key);
        if has(&self.active) {
            Some(MailboxGroup::Active)
        } else if has(&self.working) {
            Some(MailboxGroup::Working)
        } else if has(&self.settled) {
            Some(MailboxGroup::Settled)
        } else {
            None
        }
    }
}

/// Build the mailbox of a workspace. `projects` is the project filter; empty means all.
/// Archived sessions are left out. `now_ms` is the time in milliseconds since the Unix epoch.
pub fn build_mailbox(
    snap: &Snapshot,
    workspace: WorkspaceKey,
    projects: &[ProjectId],
    now_ms: i64,
) -> Mailbox {
    let Some(server) = snap.server(workspace.server) else {
        return Mailbox::default();
    };
    let mut out = Mailbox::default();
    for s in &server.sessions {
        // A delegate is part of its parent. It is never a row of its own.
        if s.workspace_id != workspace.workspace
            || s.archived_at.is_some()
            || s.parent_session_id.is_some()
        {
            continue;
        }
        let wanted = match s.project_id {
            Some(p) => projects.contains(&p),
            None => projects.contains(&chats_id()),
        };
        if !projects.is_empty() && !wanted {
            continue;
        }
        let marks = server.marks.get(&s.id);
        let state = mailbox_state(s, marks, now_ms);
        let created = parse_time_ms(&s.created_at).unwrap_or(0);
        let time = |t: &Option<String>| t.as_deref().and_then(parse_time_ms);
        let last_prompt_ms = time(&s.last_prompt_at);
        let activity_ms = [
            Some(created),
            last_prompt_ms,
            time(&s.last_run_ended_at),
            marks.and_then(|m| time(&m.unsettled_at)),
        ]
        .into_iter()
        .flatten()
        .max()
        .unwrap_or(created);
        let row = MailboxRow {
            key: SessionKey::new(server.id, s.id),
            project_id: s.project_id,
            project: match s.project_id {
                None => "Chat".to_owned(),
                Some(id) => server
                    .projects
                    .iter()
                    .find(|p| p.id == id)
                    .map_or_else(|| "?".to_owned(), |p| p.name.clone()),
            },
            title: session_title(s),
            branch: s.worktree.as_ref().map(|w| w.branch.clone()),
            model: s.model.clone(),
            scheduled: s.trigger == SessionTrigger::Schedule,
            private: s.private,
            children: s.child_count,
            status: s.status,
            state,
            last_prompt_ms,
            activity_ms,
        };
        match state.group {
            MailboxGroup::Active => out.active.push(row),
            MailboxGroup::Working => out.working.push(row),
            MailboxGroup::Settled => out.settled.push(row),
        }
    }
    // Newest first. The session ID breaks ties, so the order is stable.
    let order = |a: &MailboxRow, b: &MailboxRow| {
        b.state
            .sort_ms
            .cmp(&a.state.sort_ms)
            .then(a.key.id.cmp(&b.key.id))
    };
    out.active.sort_by(order);
    out.working.sort_by(order);
    out.settled.sort_by(order);
    out
}

/// `true` if the row matches the search text: a case-insensitive match in the title, the
/// project name or the branch. An empty text matches all rows.
pub fn matches_query(row: &MailboxRow, query: &str) -> bool {
    let needle = query.trim().to_lowercase();
    needle.is_empty()
        || row.title.to_lowercase().contains(&needle)
        || row.project.to_lowercase().contains(&needle)
        || row
            .branch
            .as_deref()
            .is_some_and(|b| b.to_lowercase().contains(&needle))
}

/// The rows that a search shows. They replace the list and include the settled sessions. The
/// order is newest activity first.
pub fn search_results(mailbox: &Mailbox, query: &str) -> Vec<MailboxRow> {
    let mut rows: Vec<MailboxRow> = mailbox
        .active
        .iter()
        .chain(&mailbox.working)
        .chain(&mailbox.settled)
        .filter(|r| matches_query(r, query))
        .cloned()
        .collect();
    rows.sort_by(|a, b| {
        b.activity_ms
            .cmp(&a.activity_ms)
            .then(a.key.id.cmp(&b.key.id))
    });
    rows
}

/// Move the highlight of the search results. With no highlight, Down goes to the first row and
/// Up to the last. The highlight wraps at both ends. It is `None` when there are no rows.
pub fn move_highlight(current: Option<usize>, len: usize, down: bool) -> Option<usize> {
    if len == 0 {
        return None;
    }
    Some(match (current.filter(|i| *i < len), down) {
        (None, true) => 0,
        (None, false) => len - 1,
        (Some(i), true) => (i + 1) % len,
        (Some(i), false) => (i + len - 1) % len,
    })
}

/// The session to open after the user settles the open one. `order` is the Active list at the
/// time of the click. `active_now` is the Active list after the write finished. The answer is
/// the next session of `order` that is still in `active_now`, or else the nearest one before
/// it. A session that left the list in the meantime (settled, archived or filtered out) is
/// skipped. `None` when no row is left, or when `settled` was not in `order`.
pub fn next_after_settle(
    order: &[SessionKey],
    settled: SessionKey,
    active_now: &[SessionKey],
) -> Option<SessionKey> {
    let at = order.iter().position(|k| *k == settled)?;
    order[at + 1..]
        .iter()
        .chain(order[..at].iter().rev())
        .find(|k| **k != settled && active_now.contains(k))
        .copied()
}

/// The rows that a shelf shows.
#[derive(Debug, Clone, PartialEq)]
pub struct ShelfView<'a> {
    pub rows: Vec<&'a MailboxRow>,
    /// The rows that "Show more" can still add (Settled only).
    pub hidden: usize,
}

/// The rows of a shelf. A collapsed shelf shows only the open session. An open shelf shows at
/// most `limit` rows (`None` means all); the rest is counted in `hidden`.
pub fn shelf_view(
    rows: &[MailboxRow],
    open: bool,
    limit: Option<usize>,
    selected: Option<SessionKey>,
) -> ShelfView<'_> {
    if !open {
        return ShelfView {
            rows: rows.iter().filter(|r| Some(r.key) == selected).collect(),
            hidden: 0,
        };
    }
    let shown = limit.map_or(rows.len(), |l| l.min(rows.len()));
    ShelfView {
        rows: rows[..shown].iter().collect(),
        hidden: rows.len() - shown,
    }
}

/// The row limit of the Settled shelf after `more` presses of "Show more".
pub fn settled_limit(more: usize) -> usize {
    SETTLED_FIRST_PAGE + SETTLED_NEXT_PAGE * more
}

// ---------------------------------------------------------------------------------------------
// Row status text

/// The status at the right of line 1 of a card row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RowStatus {
    /// "Working 12s" (info).
    Working(i64),
    /// "Needs input" (warn).
    NeedsInput,
    /// "Failed" (error).
    Failed,
    /// "Done" (ok): the session finished after the user last saw it.
    Done,
    /// The relative time of the last activity.
    Time(String),
}

pub fn row_status(row: &MailboxRow, now_ms: i64) -> RowStatus {
    match row.status {
        SessionStatus::Running => {
            let since = row.last_prompt_ms.unwrap_or(row.activity_ms);
            RowStatus::Working(((now_ms - since) / 1000).max(0))
        }
        SessionStatus::WaitingUi => RowStatus::NeedsInput,
        SessionStatus::Error => RowStatus::Failed,
        _ if row.state.done_unread => RowStatus::Done,
        _ => RowStatus::Time(relative_time(now_ms, row.activity_ms)),
    }
}

/// The text of a status.
pub fn status_text(status: &RowStatus) -> String {
    match status {
        RowStatus::Working(secs) => format!("Working {}", duration_text(*secs)),
        RowStatus::NeedsInput => "Needs input".to_owned(),
        RowStatus::Failed => "Failed".to_owned(),
        RowStatus::Done => "Done".to_owned(),
        RowStatus::Time(t) => t.clone(),
    }
}

/// A short duration: `12s`, `3m 05s`, `2h 10m`.
pub fn duration_text(secs: i64) -> String {
    let secs = secs.max(0);
    if secs < 60 {
        format!("{secs}s")
    } else if secs < 3600 {
        format!("{}m {:02}s", secs / 60, secs % 60)
    } else {
        format!("{}h {:02}m", secs / 3600, secs % 3600 / 60)
    }
}

/// A short relative time: `now`, `5m`, `3h`, `2d`, `3w`, `4mo`.
pub fn relative_time(now_ms: i64, then_ms: i64) -> String {
    let secs = ((now_ms - then_ms) / 1000).max(0);
    match secs {
        0..=59 => "now".to_owned(),
        60..=3599 => format!("{}m", secs / 60),
        3600..=86_399 => format!("{}h", secs / 3600),
        86_400..=604_799 => format!("{}d", secs / 86_400),
        604_800..=5_183_999 => format!("{}w", secs / 604_800),
        _ => format!("{}mo", secs / 2_592_000),
    }
}

/// `true` if the sidebar must redraw every second: a session runs, or a "Working" row waits for
/// the grace time to end.
pub fn needs_fast_tick(mailbox: &Mailbox) -> bool {
    !mailbox.working.is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::testutil::*;
    use perry_protocol::SessionMarks;
    use serde_json::json;

    #[test]
    fn the_sidebar_width_stays_between_the_limits() {
        assert_eq!(clamp_sidebar_width(300., 1280.), 300.);
        assert_eq!(clamp_sidebar_width(10., 1280.), SIDEBAR_MIN_WIDTH);
        assert_eq!(clamp_sidebar_width(900., 1280.), SIDEBAR_MAX_WIDTH);
        // A small window: half of it, but never below the minimum.
        assert_eq!(clamp_sidebar_width(900., 800.), 400.);
        assert_eq!(clamp_sidebar_width(900., 300.), SIDEBAR_MIN_WIDTH);
        assert_eq!(clamp_sidebar_width(f32::NAN, 1280.), SIDEBAR_DEFAULT_WIDTH);
    }

    const DAY: i64 = 86_400_000;

    fn at(text: &str) -> i64 {
        parse_time_ms(text).unwrap()
    }

    fn key(server: u64, ws: u64) -> WorkspaceKey {
        WorkspaceKey {
            server: ServerId(server),
            workspace: id(ws).parse().unwrap(),
        }
    }

    fn skey(server: u64, n: u64) -> SessionKey {
        SessionKey::new(ServerId(server), id(n).parse().unwrap())
    }

    /// A snapshot with one server and one workspace. Sessions are added by the tests.
    fn one_workspace(sessions: Vec<perry_protocol::Session>) -> Snapshot {
        let mut a = server(1, "alpha");
        a.workspaces = vec![workspace(1, "team")];
        a.projects = vec![project(1, 1, "api"), project(2, 1, "web")];
        a.sessions = sessions;
        Snapshot { servers: vec![a] }
    }

    /// A session with the mailbox fields set. The times are text, as on the wire.
    fn sess(
        n: u64,
        p: u64,
        status: &str,
        rev: u64,
        prompt: &str,
        ended: &str,
    ) -> perry_protocol::Session {
        let mut v = session_value(n, 1, p, status, "2026-11-01T00:00:00Z");
        v["created_at"] = json!("2026-11-01T00:00:00Z");
        v["activity_rev"] = json!(rev);
        v["last_prompt_at"] = json!(prompt);
        v["last_run_ended_at"] = json!(ended);
        serde_json::from_value(v).unwrap()
    }

    fn marks(n: u64, settled: Option<u64>, seen: Option<u64>) -> SessionMarks {
        SessionMarks {
            session_id: id(n).parse().unwrap(),
            settled_rev: settled,
            settled_at: settled.map(|_| "2026-11-20T00:00:00Z".to_owned()),
            unsettled_at: None,
            seen_rev: seen,
            version: 0,
        }
    }

    const NOW: &str = "2026-11-28T12:00:00Z";

    #[test]
    fn the_stored_workspace_wins_if_it_exists() {
        let snap = two_servers();
        assert_eq!(resolve_workspace(&snap, Some(key(1, 2))), Some(key(1, 2)));
    }

    #[test]
    fn a_gone_workspace_falls_back_to_the_first_connected_server() {
        let mut snap = two_servers();
        snap.servers[0].status = ConnectionStatus::AuthRequired;
        // Server 1 is not connected, so the first workspace of server 2 is the answer.
        assert_eq!(resolve_workspace(&snap, Some(key(1, 99))), Some(key(2, 1)));
        assert_eq!(resolve_workspace(&snap, None), Some(key(2, 1)));
        // With no connected server, the first workspace of any server.
        snap.servers[1].status = ConnectionStatus::AuthRequired;
        assert_eq!(resolve_workspace(&snap, None), Some(key(1, 1)));
        assert_eq!(resolve_workspace(&Snapshot::default(), None), None);
    }

    #[test]
    fn the_same_workspace_id_on_two_servers_is_kept_apart() {
        let snap = two_servers();
        // Both servers have a workspace with the protocol ID 1.
        assert_ne!(key(1, 1), key(2, 1));
        assert_eq!(resolve_workspace(&snap, Some(key(2, 1))), Some(key(2, 1)));
        assert_eq!(workspace_label(&snap, key(2, 1)).unwrap(), "ops · beta");
    }

    #[test]
    fn an_archived_workspace_is_not_current() {
        let mut snap = two_servers();
        snap.servers[0].workspaces[0].archived_at = Some("2026-05-01T00:00:00Z".into());
        assert_eq!(resolve_workspace(&snap, Some(key(1, 1))), Some(key(1, 2)));
    }

    #[test]
    fn the_switcher_lists_servers_and_workspaces_and_filters() {
        let mut snap = two_servers();
        snap.servers[1].workspaces[0].runner_state = RunnerState::Stopped;
        let tree = switcher_tree(&snap, "");
        assert_eq!(tree.len(), 2);
        assert_eq!(tree[0].workspaces.len(), 2);
        assert_eq!(tree[0].workspaces[0].runner, None);
        assert_eq!(tree[1].workspaces[0].runner, Some(RunnerState::Stopped));
        assert_eq!(workspace_count(&snap), 3);
        // A workspace name filter hides servers with no match.
        let tree = switcher_tree(&snap, " SOLO ");
        assert_eq!(tree.len(), 1);
        assert_eq!(tree[0].workspaces[0].name, "solo");
        // A server name that matches keeps all its workspaces.
        assert_eq!(switcher_tree(&snap, "beta")[0].workspaces.len(), 1);
        assert!(switcher_tree(&snap, "zzz").is_empty());
    }

    #[test]
    fn working_has_a_two_second_grace() {
        let now = at(NOW);
        let ended = |ago_ms: i64| {
            let t = now - ago_ms;
            // Milliseconds are part of the text, so the test can use a 1 s offset.
            let secs = t.div_euclid(1000);
            format!(
                "2026-11-28T{:02}:{:02}:{:02}.{:03}Z",
                secs.rem_euclid(86_400) / 3600,
                secs.rem_euclid(3600) / 60,
                secs.rem_euclid(60),
                t.rem_euclid(1000)
            )
        };
        let snap = one_workspace(vec![
            sess(1, 1, "idle", 1, "2026-11-28T11:00:00Z", &ended(1_000)),
            sess(2, 1, "idle", 1, "2026-11-28T11:00:00Z", &ended(2_500)),
            sess(
                3,
                1,
                "running",
                1,
                "2026-11-28T11:59:48Z",
                "2026-11-28T10:00:00Z",
            ),
        ]);
        let mb = build_mailbox(&snap, key(1, 1), &[], now);
        let working: Vec<_> = mb.working.iter().map(|r| r.key).collect();
        // Newest last prompt first: session 3 (11:59:48) before session 1 (11:00).
        assert_eq!(working, vec![skey(1, 3), skey(1, 1)]);
        assert_eq!(mb.active.len(), 1);
        assert_eq!(mb.active[0].key, skey(1, 2));
        assert!(needs_fast_tick(&mb));
        assert_eq!(row_status(&mb.working[0], now), RowStatus::Working(12));
    }

    #[test]
    fn waiting_ui_is_active_even_while_it_just_stopped() {
        let now = at(NOW);
        let snap = one_workspace(vec![sess(
            1,
            1,
            "waiting_ui",
            3,
            "2026-11-28T11:59:59Z",
            "2026-11-28T11:59:59Z",
        )]);
        let mb = build_mailbox(&snap, key(1, 1), &[], now);
        assert!(mb.working.is_empty());
        assert_eq!(mb.active.len(), 1);
        assert_eq!(row_status(&mb.active[0], now), RowStatus::NeedsInput);
    }

    #[test]
    fn a_settled_session_returns_after_new_activity() {
        let now = at(NOW);
        let ended = "2026-11-27T10:00:00Z";
        let mut snap = one_workspace(vec![sess(1, 1, "idle", 2, ended, ended)]);
        snap.servers[0]
            .marks
            .insert(id(1).parse().unwrap(), marks(1, Some(2), Some(2)));
        let mb = build_mailbox(&snap, key(1, 1), &[], now);
        assert_eq!((mb.active.len(), mb.settled.len()), (0, 1));
        // New activity: `activity_rev` goes to 3. No write is needed.
        snap.servers[0].sessions[0].activity_rev = 3;
        let mb = build_mailbox(&snap, key(1, 1), &[], now);
        assert_eq!((mb.active.len(), mb.settled.len()), (1, 0));
        assert!(mb.active[0].state.done_unread);
        assert_eq!(row_status(&mb.active[0], now), RowStatus::Done);
    }

    #[test]
    fn a_quiet_session_settles_by_itself_after_seven_days() {
        let now = at(NOW);
        let old = "2026-11-10T10:00:00Z";
        let snap = one_workspace(vec![
            sess(1, 1, "idle", 1, old, old),
            sess(
                2,
                1,
                "idle",
                1,
                "2026-11-25T10:00:00Z",
                "2026-11-25T10:00:00Z",
            ),
        ]);
        let mut snap = snap;
        // Make the first session older than the creation time of the fixture data.
        snap.servers[0].sessions[0].created_at = "2026-11-01T00:00:00Z".into();
        let mb = build_mailbox(&snap, key(1, 1), &[], now);
        assert_eq!(mb.settled.len(), 1);
        assert!(mb.settled[0].state.auto_settled);
        assert_eq!(mb.settled[0].key, skey(1, 1));
        assert_eq!(mb.active[0].key, skey(1, 2));
    }

    #[test]
    fn active_sorts_newest_return_first_and_settled_by_settle_time() {
        let now = at(NOW);
        let t = |d: u32| format!("2026-11-{d:02}T10:00:00Z");
        let mut snap = one_workspace(vec![
            sess(1, 1, "idle", 1, &t(24), &t(24)),
            sess(2, 1, "idle", 1, &t(26), &t(26)),
            sess(3, 1, "idle", 1, &t(25), &t(25)),
            sess(4, 1, "idle", 1, &t(20), &t(20)),
            sess(5, 1, "idle", 1, &t(21), &t(21)),
        ]);
        let m = &mut snap.servers[0].marks;
        let mut m4 = marks(4, Some(1), Some(1));
        m4.settled_at = Some("2026-11-27T00:00:00Z".into());
        let mut m5 = marks(5, Some(1), Some(1));
        m5.settled_at = Some("2026-11-22T00:00:00Z".into());
        m.insert(id(4).parse().unwrap(), m4);
        m.insert(id(5).parse().unwrap(), m5);
        let mb = build_mailbox(&snap, key(1, 1), &[], now);
        let active: Vec<_> = mb.active.iter().map(|r| r.key).collect();
        assert_eq!(active, vec![skey(1, 2), skey(1, 3), skey(1, 1)]);
        let settled: Vec<_> = mb.settled.iter().map(|r| r.key).collect();
        assert_eq!(settled, vec![skey(1, 4), skey(1, 5)]);
    }

    #[test]
    fn archived_sessions_other_workspaces_and_other_projects_are_left_out() {
        let now = at(NOW);
        let ts = "2026-11-27T10:00:00Z";
        let mut other_ws = sess(3, 1, "idle", 1, ts, ts);
        other_ws.workspace_id = id(2).parse().unwrap();
        let mut archived = sess(4, 1, "idle", 1, ts, ts);
        archived.archived_at = Some(ts.into());
        let snap = one_workspace(vec![
            sess(1, 1, "idle", 1, ts, ts),
            sess(2, 2, "idle", 1, ts, ts),
            other_ws,
            archived,
        ]);
        let all = build_mailbox(&snap, key(1, 1), &[], now);
        assert_eq!(all.active.len(), 2);
        let only_web = build_mailbox(&snap, key(1, 1), &[id(2).parse().unwrap()], now);
        assert_eq!(only_web.active.len(), 1);
        assert_eq!(only_web.active[0].project, "web");
        let none = build_mailbox(&snap, key(2, 1), &[], now);
        assert!(none.is_empty());
    }

    #[test]
    fn a_chat_is_a_row_with_no_project_and_the_chats_entry_filters_it() {
        let now = at(NOW);
        let ts = "2026-11-27T10:00:00Z";
        let mut chat = sess(3, 1, "idle", 1, ts, ts);
        chat.project_id = None;
        chat.cwd = "/ws/chats/s-1".into();
        let snap = one_workspace(vec![sess(1, 1, "idle", 1, ts, ts), chat]);
        let all = build_mailbox(&snap, key(1, 1), &[], now);
        assert_eq!(all.active.len(), 2);
        let row = all.active.iter().find(|r| r.key == skey(1, 3)).unwrap();
        assert_eq!(row.project_id, None);
        assert_eq!(row.project, "Chat");
        // A project filter does not show chats. The chats entry shows only chats.
        let api = build_mailbox(&snap, key(1, 1), &[id(1).parse().unwrap()], now);
        assert_eq!(api.active.len(), 1);
        let only = build_mailbox(&snap, key(1, 1), &[chats_id()], now);
        assert_eq!(only.active.len(), 1);
        assert_eq!(only.active[0].key, skey(1, 3));
        // Both entries together show both.
        let both = build_mailbox(&snap, key(1, 1), &[id(1).parse().unwrap(), chats_id()], now);
        assert_eq!(both.active.len(), 2);
        // The chats entry is not a project: the filter keeps it, and the badge has an icon.
        let projects = vec![project(1, 1, "api")];
        let mut sel = vec![chats_id(), id(9).parse().unwrap()];
        prune_selection(&mut sel, &projects);
        assert_eq!(sel, vec![chats_id()]);
        assert_eq!(filter_badge(&sel, &projects), FilterBadge::Chats);
        assert_eq!(draft_project(&sel), Some(chats_id()));
        assert_ne!(chats_id(), id(1).parse().unwrap());
        // A search for "chat" finds the chat by its project label.
        assert_eq!(search_results(&all, "chat").len(), 1);
    }

    #[test]
    fn search_ignores_case_matches_three_fields_and_includes_settled() {
        let now = at(NOW);
        let ts = "2026-11-27T10:00:00Z";
        let mut a = sess(1, 1, "idle", 1, ts, ts);
        a.title = Some("Fix the Parser".into());
        let mut b = sess(
            2,
            2,
            "idle",
            1,
            "2026-11-26T10:00:00Z",
            "2026-11-26T10:00:00Z",
        );
        b.title = Some("Other".into());
        let mut c = sess(
            3,
            1,
            "idle",
            1,
            "2026-11-25T10:00:00Z",
            "2026-11-25T10:00:00Z",
        );
        c.title = Some("Third".into());
        c.worktree = Some(
            serde_json::from_value(json!({
                "id": id(500), "project_id": id(1), "path": "/w", "branch": "feat/Parser-2",
                "base_branch": "main", "created_at": ts
            }))
            .unwrap(),
        );
        let mut snap = one_workspace(vec![a, b, c]);
        snap.servers[0]
            .marks
            .insert(id(3).parse().unwrap(), marks(3, Some(1), Some(1)));
        let mb = build_mailbox(&snap, key(1, 1), &[], now);
        assert_eq!(mb.settled.len(), 1);
        let hits = |q: &str| -> Vec<SessionKey> {
            search_results(&mb, q).into_iter().map(|r| r.key).collect()
        };
        // Title and branch match. The settled one is in the results.
        assert_eq!(hits("PARSER"), vec![skey(1, 1), skey(1, 3)]);
        // The project name.
        assert_eq!(hits("web"), vec![skey(1, 2)]);
        assert_eq!(hits(""), vec![skey(1, 1), skey(1, 2), skey(1, 3)]);
        assert!(hits("nothing").is_empty());
    }

    #[test]
    fn the_highlight_wraps_and_handles_empty_results() {
        assert_eq!(move_highlight(None, 0, true), None);
        assert_eq!(move_highlight(None, 3, true), Some(0));
        assert_eq!(move_highlight(None, 3, false), Some(2));
        assert_eq!(move_highlight(Some(2), 3, true), Some(0));
        assert_eq!(move_highlight(Some(0), 3, false), Some(2));
        assert_eq!(move_highlight(Some(1), 3, true), Some(2));
        // An old index past the end counts as no highlight.
        assert_eq!(move_highlight(Some(9), 3, true), Some(0));
    }

    #[test]
    fn project_clicks_select_one_and_shift_clicks_toggle() {
        let (a, b) = (id(1).parse().unwrap(), id(2).parse().unwrap());
        let mut sel = vec![];
        toggle_project(&mut sel, a, false);
        assert_eq!(sel, vec![a]);
        toggle_project(&mut sel, b, true);
        assert_eq!(sel, vec![a, b]);
        toggle_project(&mut sel, a, true);
        assert_eq!(sel, vec![b]);
        toggle_project(&mut sel, a, false);
        assert_eq!(sel, vec![a]);
        assert_eq!(draft_project(&sel), Some(a));
        sel.push(b);
        assert_eq!(draft_project(&sel), None);
        assert_eq!(draft_project(&[]), None);
    }

    #[test]
    fn the_filter_badge_and_the_stored_filter() {
        let projects = vec![project(1, 1, "api"), project(2, 1, "web")];
        assert_eq!(filter_badge(&[], &projects), FilterBadge::All);
        assert_eq!(
            filter_badge(&[projects[1].id], &projects),
            FilterBadge::One('W')
        );
        assert_eq!(
            filter_badge(&[projects[1].id, projects[0].id], &projects),
            FilterBadge::Many('W', 'A')
        );
        // A project that is gone is dropped.
        let mut sel = vec![projects[0].id, id(77).parse().unwrap()];
        prune_selection(&mut sel, &projects);
        assert_eq!(sel, vec![projects[0].id]);
        assert_eq!(filter_projects(&projects, "WE").len(), 1);
        assert_eq!(filter_projects(&projects, "").len(), 2);

        // The filter is stored for each workspace and server.
        let mut all = BTreeMap::new();
        store_filter(&mut all, key(1, 1), &[projects[0].id]);
        assert_eq!(stored_filter(&all, key(1, 1)), vec![projects[0].id]);
        assert!(stored_filter(&all, key(2, 1)).is_empty());
        store_filter(&mut all, key(1, 1), &[]);
        assert!(all.is_empty());
    }

    #[test]
    fn the_next_row_after_settle() {
        let ts = "2026-11-27T10:00:00Z";
        let snap = one_workspace(vec![
            sess(1, 1, "idle", 1, "2026-11-27T12:00:00Z", ts),
            sess(2, 1, "idle", 1, "2026-11-27T11:00:00Z", ts),
            sess(3, 1, "idle", 1, "2026-11-27T10:00:00Z", ts),
        ]);
        let mb = build_mailbox(&snap, key(1, 1), &[], at(NOW));
        // Rows: 1, 2, 3 (newest first).
        let order: Vec<_> = mb.active.iter().map(|r| r.key).collect();
        let rest = |gone: &[u64]| -> Vec<SessionKey> {
            order
                .iter()
                .copied()
                .filter(|k| !gone.iter().any(|n| *k == skey(1, *n)))
                .collect()
        };
        assert_eq!(
            next_after_settle(&order, skey(1, 1), &rest(&[1])),
            Some(skey(1, 2))
        );
        assert_eq!(
            next_after_settle(&order, skey(1, 2), &rest(&[2])),
            Some(skey(1, 3))
        );
        // The last row: the one before it.
        assert_eq!(
            next_after_settle(&order, skey(1, 3), &rest(&[3])),
            Some(skey(1, 2))
        );
        // The next row left the list while the write ran: skip it.
        assert_eq!(
            next_after_settle(&order, skey(1, 1), &rest(&[1, 2])),
            Some(skey(1, 3))
        );
        assert_eq!(
            next_after_settle(&order, skey(1, 3), &rest(&[3, 2])),
            Some(skey(1, 1))
        );
        // No row is left, or the session was not in the list.
        assert_eq!(next_after_settle(&order[..1], skey(1, 1), &[]), None);
        assert_eq!(next_after_settle(&order, skey(1, 9), &order), None);
    }

    #[test]
    fn shelves_page_and_keep_the_open_row() {
        let ts = "2026-11-01T10:00:00Z";
        let sessions = (1..=40)
            .map(|n| sess(n, 1, "idle", 1, ts, ts))
            .collect::<Vec<_>>();
        let mut snap = one_workspace(sessions);
        for n in 1..=40u64 {
            let mut m = marks(n, Some(1), Some(1));
            m.settled_at = Some(format!("2026-11-{:02}T00:00:00Z", 1 + n / 2));
            snap.servers[0].marks.insert(id(n).parse().unwrap(), m);
        }
        let mb = build_mailbox(&snap, key(1, 1), &[], at(NOW));
        assert_eq!(mb.settled.len(), 40);
        let first = shelf_view(&mb.settled, true, Some(settled_limit(0)), None);
        assert_eq!((first.rows.len(), first.hidden), (10, 30));
        let more = shelf_view(&mb.settled, true, Some(settled_limit(1)), None);
        assert_eq!((more.rows.len(), more.hidden), (35, 5));
        let all = shelf_view(&mb.settled, true, Some(settled_limit(2)), None);
        assert_eq!((all.rows.len(), all.hidden), (40, 0));
        // A collapsed shelf shows only the open session.
        let open = mb.settled[7].key;
        let closed = shelf_view(&mb.settled, false, Some(10), Some(open));
        assert_eq!(closed.rows.len(), 1);
        assert_eq!(closed.rows[0].key, open);
        assert!(shelf_view(&mb.settled, false, None, None).rows.is_empty());
    }

    #[test]
    fn status_and_time_text() {
        assert_eq!(relative_time(100_000, 99_000), "now");
        assert_eq!(relative_time(10 * 60_000, 0), "10m");
        assert_eq!(relative_time(5 * 3_600_000, 0), "5h");
        assert_eq!(relative_time(3 * DAY, 0), "3d");
        assert_eq!(relative_time(15 * DAY, 0), "2w");
        assert_eq!(relative_time(100 * DAY, 0), "3mo");
        assert_eq!(relative_time(0, 5_000), "now");
        assert_eq!(duration_text(12), "12s");
        assert_eq!(duration_text(185), "3m 05s");
        assert_eq!(duration_text(7_800), "2h 10m");
        assert_eq!(status_text(&RowStatus::Working(12)), "Working 12s");
        assert_eq!(status_text(&RowStatus::NeedsInput), "Needs input");
        assert_eq!(initial("  api"), 'A');
        assert_eq!(initial("--"), '?');
    }

    #[test]
    fn children_are_not_rows_and_the_parent_card_shows_the_server_count() {
        let mut parent = sess(1, 1, "idle", 1, NOW, NOW);
        parent.child_count = 3;
        let other = sess(2, 1, "idle", 1, NOW, NOW);
        let child = |n: u64, trigger: &str| {
            let mut v = session_value(n, 1, 1, "idle", "2026-11-01T00:00:00Z");
            v["parent_session_id"] = json!(id(1));
            v["trigger"] = json!(trigger);
            serde_json::from_value::<perry_protocol::Session>(v).unwrap()
        };
        let mut snap = one_workspace(vec![parent, other]);
        // The cached children do not matter for the count: it is the server value.
        snap.servers[0].children = vec![child(5, "delegate"), child(6, "side_chat")];
        let m = build_mailbox(&snap, key(1, 1), &[], at(NOW));
        let rows: Vec<_> = m
            .active
            .iter()
            .chain(&m.working)
            .chain(&m.settled)
            .collect();
        assert_eq!(rows.len(), 2, "the children are not rows");
        let count = |n: u64| rows.iter().find(|r| r.key == skey(1, n)).unwrap().children;
        assert_eq!(count(1), 3);
        assert_eq!(count(2), 0);
        // A child that reaches the sessions list is still left out.
        let mut snap = one_workspace(vec![child(8, "side_chat")]);
        snap.servers[0].children = vec![];
        let m = build_mailbox(&snap, key(1, 1), &[], at(NOW));
        assert!(m.active.is_empty() && m.working.is_empty() && m.settled.is_empty());
    }
}
