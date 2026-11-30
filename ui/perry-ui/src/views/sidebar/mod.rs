//! The sidebar (design v2 section 4). `render` is the one entry point of the shell, and
//! `render_overlay` draws its popovers over the window. The layout is:
//!
//! - the workspace switcher button (`switcher.rs`, with its popover),
//! - the header row: search, project filter and "New session" (`header.rs`),
//! - the mailbox: Active rows, and the Working and Settled shelves at the bottom
//!   (`mailbox.rs`),
//! - the Settings button.
//!
//! The grouping, sorting, search and filter logic is in `model::mailbox` and the rules of the
//! groups are in `perry_client_core::mailbox_state`. This module keeps only the view state
//! (`SidebarState`) and the commands: switch workspace, settle, unsettle and mark seen.
//!
//! Other items use these calls of `PerryApp`:
//!
//! - `settle_open_session` (`mod+shift+s`) and `new_draft` (`mod+n`),
//! - `open_manage_servers`: the one place that opens the server settings from the switcher.

mod header;
mod mailbox;
mod menu;
mod resize;
mod select;
mod switcher;
mod tree;

pub(crate) use menu::ThreadAction;

use crate::host::host;
use crate::model::mailbox::{
    CurrentWorkspaceSetting, Mailbox, ProjectFilterSetting, SettledShelfOpenSetting,
    ShowSettledSetting, SidebarWidthSetting, TreeViewSetting, WorkingShelfOpenSetting,
    WorkspaceKey, build_mailbox, next_after_settle, prune_selection, resolve_workspace,
    store_filter, stored_filter, workspace_projects,
};
use crate::theme::theme;
use crate::views::local_settings;
use crate::views::settings::SettingsTarget;
use crate::views::shell::PerryApp;
use crate::widgets::input::{Changed, Submitted};
use crate::widgets::{TextInput, icon};
use gpui::{
    AnyElement, Context, Entity, FocusHandle, IntoElement, ScrollHandle, Subscription, Task,
    Window, div, prelude::*, px,
};
use perry_client_core::{MailboxGroup, ServerId, SessionKey, mailbox_state};
use perry_protocol::ProjectId;
use perry_protocol::rest::PutSessionMarks;
use std::cell::Cell;
use std::collections::HashSet;
use std::time::Duration;

/// The height of one card row.
const CARD_HEIGHT: f32 = 78.;
/// The height of one slim row and of a shelf header.
const SLIM_HEIGHT: f32 = 36.;
const SHELF_HEADER_HEIGHT: f32 = 32.;
/// The y position of the popover of the switcher and the filter, in the window.
const SWITCHER_POPOVER_TOP: f32 = 44.;
const FILTER_POPOVER_TOP: f32 = 92.;

/// Which popover is open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Popover {
    Switcher,
    ProjectFilter,
}

/// The state of the sidebar that is not in the store.
pub(crate) struct SidebarState {
    /// The workspace that the user chose. It is the local setting `sidebar.workspace`.
    stored: Option<WorkspaceKey>,
    /// The workspace that the sidebar shows. It is `stored`, or the fallback of
    /// `resolve_workspace`.
    current: Option<WorkspaceKey>,
    /// The project filter of the current workspace. Empty means "All projects".
    filter: Vec<ProjectId>,
    popover: Option<Popover>,
    popover_focus: FocusHandle,
    switcher_filter: Entity<TextInput>,
    project_search: Entity<TextInput>,
    search: Entity<TextInput>,
    /// The highlighted row of the search results.
    highlight: Option<usize>,
    working_open: bool,
    settled_open: bool,
    /// How many times the user pressed "Show more" on the Settled shelf.
    settled_more: usize,
    list_scroll: ScrollHandle,
    /// The last render had a running session, so the clock must tick every second.
    fast_tick: Cell<bool>,
    /// The last "seen" write: the session and its `activity_rev`. It stops repeated writes.
    seen_requested: Option<(SessionKey, u64)>,
    /// The sidebar shows the tree view. It is the local setting `sidebar.tree_view`.
    tree_view: bool,
    /// The tree view shows the settled threads. It is the local setting `sidebar.show_settled`.
    show_settled: bool,
    /// The threads that are open in the tree. A thread is closed until the user opens it.
    tree_open: HashSet<SessionKey>,
    /// The project nodes that are closed in the tree (the filter ID of the node).
    tree_closed: HashSet<ProjectId>,
    /// "Expand all" is on: every thread with children is open, also the ones that load later.
    tree_expand_all: bool,
    /// The threads whose children the sidebar asked for (the search needs them in the tree).
    children_requested: HashSet<SessionKey>,
    /// Archive or Delete that waits for the confirm.
    pending_action: Option<ThreadAction>,
    /// The select mode (multi-select) and its state.
    select: select::SelectState,
    /// The width of the docked sidebar. It is the local setting `sidebar.width`.
    width: f32,
    /// A drag of the right edge: the x position and the width at the start.
    resize_drag: Option<(f32, f32)>,
    /// The server whose "Remove" button waits for the second click.
    pub(super) confirm_remove: Option<ServerId>,
    _tick: Task<()>,
}

impl SidebarState {
    /// `true` if a popover (the switcher or the project filter) is open.
    pub(crate) fn popover_open(&self) -> bool {
        self.popover.is_some()
    }

    /// Make the state. It returns the subscriptions that the app must keep.
    pub(crate) fn new(
        window: &mut Window,
        cx: &mut Context<PerryApp>,
    ) -> (Self, Vec<Subscription>) {
        let settings = local_settings(cx);
        let search = cx.new(|cx| TextInput::single_line("Search sessions", cx).clearable());
        let switcher_filter =
            cx.new(|cx| TextInput::single_line("Filter workspaces", cx).clearable());
        let project_search = cx.new(|cx| TextInput::single_line("Search projects", cx).clearable());
        let subs = vec![
            cx.subscribe(&search, |this, _, _: &Changed, cx| this.search_changed(cx)),
            cx.subscribe_in(&search, window, |this, _, _: &Submitted, window, cx| {
                this.open_highlighted(window, cx)
            }),
            cx.observe(&switcher_filter, |_, _, cx| cx.notify()),
            cx.observe(&project_search, |_, _, cx| cx.notify()),
        ];
        // A clock that redraws the sidebar for the "Working" time and the relative times.
        // The loop wakes every second. It redraws every second while a session runs (the
        // last render sets `fast_tick`), and every 30 seconds otherwise. So a session that
        // starts to run is seen within one second.
        let tick = cx.spawn(async move |this, cx| {
            let mut seconds = 0u32;
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                seconds = seconds.wrapping_add(1);
                let result = this.update(cx, |this, cx| {
                    if this.sidebar.fast_tick.get() || seconds.is_multiple_of(30) {
                        cx.notify();
                    }
                });
                if result.is_err() {
                    break;
                }
            }
        });
        let state = Self {
            stored: settings.get::<CurrentWorkspaceSetting>(),
            current: None,
            filter: Vec::new(),
            popover: None,
            popover_focus: cx.focus_handle(),
            switcher_filter,
            project_search,
            search,
            highlight: None,
            working_open: settings.get::<WorkingShelfOpenSetting>(),
            settled_open: settings.get::<SettledShelfOpenSetting>(),
            settled_more: 0,
            list_scroll: ScrollHandle::new(),
            fast_tick: Cell::new(false),
            seen_requested: None,
            tree_view: settings.get::<TreeViewSetting>(),
            show_settled: settings.get::<ShowSettledSetting>(),
            tree_open: HashSet::new(),
            tree_closed: HashSet::new(),
            tree_expand_all: false,
            pending_action: None,
            children_requested: HashSet::new(),
            select: select::SelectState::default(),
            width: settings.get::<SidebarWidthSetting>(),
            resize_drag: None,
            confirm_remove: None,
            _tick: tick,
        };
        (state, subs)
    }
}

/// Render the sidebar with this width.
pub(crate) fn render(
    app: &PerryApp,
    width: gpui::Pixels,
    resizable: bool,
    cx: &mut Context<PerryApp>,
) -> AnyElement {
    app.render_sidebar(width, resizable, cx)
}

/// The popovers of the sidebar. The shell draws them over the whole window, so that a click
/// outside closes them.
pub(crate) fn render_overlay(app: &PerryApp, cx: &mut Context<PerryApp>) -> Option<AnyElement> {
    app.render_popover(cx)
}

impl PerryApp {
    fn render_sidebar(
        &self,
        width: gpui::Pixels,
        resizable: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = theme(cx).clone();
        let no_servers = self.model.read(cx).snapshot.servers.is_empty();
        let searching = !self.sidebar.search.read(cx).text().trim().is_empty();
        let mut body = div().flex_1().min_h_0().flex().flex_col().child(
            if self.sidebar.tree_view && !no_servers {
                self.render_tree(searching, cx)
            } else {
                self.render_mailbox(searching, no_servers, cx)
            },
        );
        if no_servers {
            body = div().flex_1().min_h_0().flex().flex_col().child(
                div()
                    .p_3()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(div().text_color(t.muted).child("No server yet."))
                    .child(
                        crate::widgets::button(
                            "sidebar-add-server",
                            "Add server",
                            crate::widgets::Kind::Primary,
                            cx,
                        )
                        .on_click(
                            cx.listener(|this, _, window, cx| this.open_add_server(window, cx)),
                        ),
                    ),
            );
        }
        div()
            .debug_selector(|| "sidebar".to_owned())
            .relative()
            .w(width)
            .h_full()
            .flex_none()
            .flex()
            .flex_col()
            .bg(t.sidebar)
            .border_r_1()
            .border_color(t.border)
            .child(self.render_switcher_button(cx))
            .child(self.render_header(cx))
            .child(body)
            .children(self.render_select_bar(cx))
            .child(
                div()
                    .flex_none()
                    .p_2()
                    .border_t_1()
                    .border_color(t.border)
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .child(
                        div()
                            .id("sidebar-settings")
                            .h(px(32.))
                            .px_2()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .rounded_md()
                            .cursor_pointer()
                            .text_size(px(13.))
                            .text_color(t.secondary)
                            .hover(|d| d.bg(t.hover))
                            .flex_1()
                            .child(icon("settings", t.secondary))
                            .child("Settings")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_default_settings(window, cx)
                            })),
                    )
                    .child(
                        icon_button("sidebar-view-toggle", &t)
                            .debug_selector(|| "sidebar-view-toggle".to_owned())
                            .child(icon(
                                if self.sidebar.tree_view {
                                    "list"
                                } else {
                                    "list-tree"
                                },
                                t.secondary,
                            ))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.set_tree_view(!this.sidebar.tree_view, cx)
                            })),
                    ),
            )
            .when(resizable, |d| d.child(self.render_resize_handle(cx)))
            .into_any_element()
    }

    fn render_popover(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let popover = self.sidebar.popover?;
        let content = match popover {
            Popover::Switcher => self.render_switcher_popover(cx),
            Popover::ProjectFilter => self.render_filter_popover(cx),
        };
        Some(
            div()
                .absolute()
                .size_full()
                .child(
                    div()
                        .id("sidebar-popover-away")
                        .absolute()
                        .size_full()
                        .on_click(cx.listener(|this, _, _, cx| this.close_popover(cx))),
                )
                .child(content)
                .into_any_element(),
        )
    }

    // -----------------------------------------------------------------------------------------
    // State

    /// The time now, from the host.
    pub(super) fn now_ms(&self, cx: &gpui::App) -> i64 {
        host(cx).now_ms()
    }

    /// The workspace that the sidebar shows.
    pub fn current_workspace(&self) -> Option<WorkspaceKey> {
        self.sidebar.current
    }

    /// The mailbox of the current workspace, with the project filter applied.
    pub(super) fn current_mailbox(&self, cx: &gpui::App) -> Mailbox {
        let Some(ws) = self.sidebar.current else {
            return Mailbox::default();
        };
        let snap = &self.model.read(cx).snapshot;
        build_mailbox(snap, ws, &self.sidebar.filter, self.now_ms(cx))
    }

    /// Update the current workspace and its filter after a change of the lists. The shell calls
    /// it when the store changes.
    pub(crate) fn sync_sidebar(&mut self, cx: &mut Context<Self>) {
        let snap = &self.model.read(cx).snapshot;
        let resolved = resolve_workspace(snap, self.sidebar.stored);
        let changed = resolved != self.sidebar.current;
        let mut filter = if changed {
            resolved
                .map(|ws| stored_filter(&local_settings(cx).get::<ProjectFilterSetting>(), ws))
                .unwrap_or_default()
        } else {
            std::mem::take(&mut self.sidebar.filter)
        };
        if let Some(ws) = resolved {
            let projects = workspace_projects(snap, ws);
            // Before the projects load, keep the stored filter.
            if !projects.is_empty() {
                prune_selection(&mut filter, &projects);
            }
        }
        self.sidebar.filter = filter;
        if changed {
            self.sidebar.current = resolved;
            self.sidebar.settled_more = 0;
            self.sidebar.select.clear();
        } else {
            self.prune_selection_keys(cx);
        }
    }

    /// Show another workspace and keep the choice in the local settings.
    pub(super) fn set_workspace(&mut self, key: WorkspaceKey, cx: &mut Context<Self>) {
        local_settings(cx).set::<CurrentWorkspaceSetting>(&Some(key));
        self.sidebar.stored = Some(key);
        self.sidebar.popover = None;
        self.sidebar.highlight = None;
        self.sidebar.settled_more = 0;
        self.sync_sidebar(cx);
        cx.notify();
    }

    /// The user picks a workspace in the switcher. The open session and the draft close, and
    /// the main view shows the empty state of the new workspace. The settings stay open.
    pub(super) fn pick_workspace(
        &mut self,
        key: WorkspaceKey,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let changed = self.sidebar.current != Some(key);
        self.set_workspace(key, cx);
        if changed {
            self.clear_main_view(cx);
        }
    }

    /// Show the workspace of a session that opens, so that its row is in the list.
    pub(crate) fn follow_session(&mut self, key: SessionKey, cx: &mut Context<Self>) {
        let ws = self
            .model
            .read(cx)
            .snapshot
            .any_session(key)
            .map(|s| WorkspaceKey {
                server: key.server,
                workspace: s.workspace_id,
            });
        if let Some(ws) = ws
            && Some(ws) != self.sidebar.current
        {
            self.set_workspace(ws, cx);
        }
    }

    pub(super) fn open_popover(
        &mut self,
        popover: Popover,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.sidebar.popover = Some(popover);
        match popover {
            Popover::Switcher => self
                .sidebar
                .switcher_filter
                .update(cx, |i, cx| i.set_text("", window, cx)),
            Popover::ProjectFilter => {
                let input = self.sidebar.project_search.clone();
                input.update(cx, |i, cx| i.set_text("", window, cx));
                window.focus(&input.read(cx).focus_handle.clone(), cx);
            }
        }
        if popover == Popover::Switcher {
            window.focus(&self.sidebar.popover_focus, cx);
        }
        cx.notify();
    }

    pub(super) fn close_popover(&mut self, cx: &mut Context<Self>) {
        if self.sidebar.popover.take().is_some() {
            cx.notify();
        }
    }

    /// Switch between the mailbox view and the tree view, and keep the choice.
    /// Show or hide the settled threads of the tree view. The app keeps the choice.
    pub(super) fn set_show_settled(&mut self, show: bool, cx: &mut Context<Self>) {
        self.sidebar.show_settled = show;
        local_settings(cx).set::<ShowSettledSetting>(&show);
        cx.notify();
    }

    pub(super) fn set_tree_view(&mut self, tree: bool, cx: &mut Context<Self>) {
        self.sidebar.tree_view = tree;
        local_settings(cx).set::<TreeViewSetting>(&tree);
        if tree && !self.sidebar.search.read(cx).text().trim().is_empty() {
            self.load_missing_children(cx);
        }
        self.sidebar.highlight = None;
        cx.notify();
    }

    /// Change the project filter of the current workspace and store it.
    pub(super) fn set_filter(&mut self, filter: Vec<ProjectId>, cx: &mut Context<Self>) {
        if let Some(ws) = self.sidebar.current {
            let settings = local_settings(cx);
            let mut all = settings.get::<ProjectFilterSetting>();
            store_filter(&mut all, ws, &filter);
            settings.set::<ProjectFilterSetting>(&all);
        }
        self.sidebar.filter = filter;
        self.sidebar.settled_more = 0;
        self.sidebar.highlight = None;
        cx.notify();
    }

    pub(super) fn set_shelf_open(
        &mut self,
        group: MailboxGroup,
        open: bool,
        cx: &mut Context<Self>,
    ) {
        match group {
            MailboxGroup::Working => {
                self.sidebar.working_open = open;
                local_settings(cx).set::<WorkingShelfOpenSetting>(&open);
            }
            MailboxGroup::Settled => {
                self.sidebar.settled_open = open;
                local_settings(cx).set::<SettledShelfOpenSetting>(&open);
            }
            MailboxGroup::Active => {}
        }
        cx.notify();
    }

    // -----------------------------------------------------------------------------------------
    // Commands

    /// Open a new draft session. With exactly one project in the filter, the draft starts
    /// with it (the button and `mod+n`).
    pub fn new_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_popover(cx);
        let project = self
            .sidebar
            .current
            .zip(crate::model::mailbox::draft_project(&self.sidebar.filter))
            .map(|(ws, p)| (ws.server, p));
        self.open_draft(project, window, cx);
    }

    /// Open the server settings (App > Servers). The switcher calls this for "Manage servers…".
    /// The target stays: the open settings keep their workspace and the Instance group. With
    /// no settings open, the target is the default one (the workspace of the sidebar).
    pub fn open_manage_servers(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_popover(cx);
        let target = self
            .settings()
            .map(|p| p.read(cx).target())
            .or_else(|| self.default_settings_target(cx))
            .unwrap_or(SettingsTarget::App);
        self.open_settings(
            target,
            Some(crate::views::settings::Section::Servers),
            window,
            cx,
        );
    }

    /// Open Settings > Workspace > Projects of the workspace that the sidebar shows. The project
    /// filter calls this for "Manage projects…".
    pub fn open_manage_projects(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_popover(cx);
        let Some(ws) = self.sidebar.current else {
            return;
        };
        self.open_settings(
            SettingsTarget::Workspace(ws.server, ws.workspace),
            Some(crate::views::settings::Section::Projects),
            window,
            cx,
        );
    }

    /// Settle or unsettle the open session (`mod+shift+s`).
    pub fn settle_open_session(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(key) = self.selected else {
            return;
        };
        let snap = &self.model.read(cx).snapshot;
        let Some(session) = snap.session(key) else {
            return;
        };
        let marks = snap.server(key.server).and_then(|s| s.marks.get(&key.id));
        let state = mailbox_state(session, marks, self.now_ms(cx));
        self.set_settled(key, state.group != MailboxGroup::Settled, window, cx);
    }

    /// Settle or unsettle a session. After a settle of the open session, the app opens the
    /// next row of the Active group, or shows the empty state.
    pub(super) fn set_settled(
        &mut self,
        key: SessionKey,
        settled: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The list at the time of the click. After the write, the next row is chosen from the
        // rows that are still active.
        let order: Vec<SessionKey> = self
            .current_mailbox(cx)
            .active
            .iter()
            .map(|r| r.key)
            .collect();
        let was_open = settled && self.selected == Some(key);
        let store = self.store(cx);
        cx.spawn_in(window, async move |this, cx| {
            let request = PutSessionMarks {
                settled: Some(settled),
                seen: None,
            };
            let result = store.put_session_marks(key, request).await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.model.update(cx, |m, cx| m.refresh(cx));
                match result {
                    Ok(_) if was_open && this.selected == Some(key) => {
                        let now: Vec<SessionKey> = this
                            .current_mailbox(cx)
                            .active
                            .iter()
                            .map(|r| r.key)
                            .collect();
                        match next_after_settle(&order, key, &now) {
                            Some(next) => this.open_session(next, window, cx),
                            None => this.close_session_view(cx),
                        }
                    }
                    Ok(_) => {}
                    Err(e) => this.show_error(format!("Cannot change the session: {e}"), cx),
                }
            });
        })
        .detach();
    }

    /// Remove a server from the app. The switcher asks for a second click first.
    pub(super) fn remove_server(&mut self, server: ServerId, cx: &mut Context<Self>) {
        self.sidebar.confirm_remove = None;
        let store = self.store(cx);
        cx.spawn(async move |this, cx| {
            let result = store.remove_server(server).await;
            let _ = this.update(cx, |this, cx| {
                if let Err(e) = result {
                    this.show_error(format!("Cannot remove the server: {e}"), cx);
                }
                this.model.update(cx, |m, cx| m.refresh(cx));
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Tell the server that the user has seen the result of the open session. It writes only
    /// when the session has a result that the user has not seen.
    pub(crate) fn mark_open_seen(&mut self, cx: &mut Context<Self>) {
        let Some(key) = self.selected else {
            return;
        };
        let snap = &self.model.read(cx).snapshot;
        let Some(session) = snap.session(key) else {
            return;
        };
        let marks = snap.server(key.server).and_then(|s| s.marks.get(&key.id));
        let state = mailbox_state(session, marks, self.now_ms(cx));
        let request = (key, session.activity_rev);
        if !state.done_unread || self.sidebar.seen_requested == Some(request) {
            return;
        }
        self.sidebar.seen_requested = Some(request);
        let store = self.store(cx);
        cx.spawn(async move |this, cx| {
            let put = PutSessionMarks {
                settled: None,
                seen: Some(true),
            };
            if let Err(e) = store.put_session_marks(key, put).await {
                tracing::warn!("cannot mark the session as seen: {e}");
                // Let a later change try again.
                let _ = this.update(cx, |this, _| this.sidebar.seen_requested = None);
            }
        })
        .detach();
    }

    // -----------------------------------------------------------------------------------------
    // Search

    fn search_changed(&mut self, cx: &mut Context<Self>) {
        let empty = self.sidebar.search.read(cx).text().trim().is_empty();
        self.sidebar.highlight = (!empty).then_some(0);
        self.sidebar.settled_more = 0;
        if !empty {
            self.load_missing_children(cx);
        }
        cx.notify();
    }

    /// The rows of the search results now.
    pub(super) fn search_rows(&self, cx: &gpui::App) -> Vec<crate::model::mailbox::MailboxRow> {
        let query = self.sidebar.search.read(cx).text().to_owned();
        crate::model::mailbox::search_results(&self.current_mailbox(cx), &query)
    }

    /// Move the highlight of the search results (Up and Down).
    pub(super) fn move_search_highlight(&mut self, down: bool, cx: &mut Context<Self>) {
        let len = self.search_rows(cx).len();
        self.sidebar.highlight =
            crate::model::mailbox::move_highlight(self.sidebar.highlight, len, down);
        if let Some(i) = self.sidebar.highlight {
            self.sidebar.list_scroll.scroll_to_item(i);
        }
        cx.notify();
    }

    /// Clear the search field (Escape).
    pub(super) fn clear_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.sidebar
            .search
            .update(cx, |i, cx| i.set_text("", window, cx));
        self.sidebar.highlight = None;
        cx.notify();
    }

    /// Open the highlighted search result (Enter).
    fn open_highlighted(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.sidebar.tree_view {
            // The tree has no highlight. Enter opens the first thread that matches.
            let needle = self.sidebar.search.read(cx).text().trim().to_lowercase();
            let tree = self.current_tree(cx);
            let first = tree
                .iter()
                .flat_map(|p| crate::model::tree::flatten(&p.threads))
                .find(|t| !needle.is_empty() && t.title.to_lowercase().contains(&needle))
                .map(|t| t.key);
            if let Some(key) = first {
                self.open_session(key, window, cx);
            }
            return;
        }
        let rows = self.search_rows(cx);
        let Some(row) = self.sidebar.highlight.and_then(|i| rows.get(i)) else {
            return;
        };
        self.open_session(row.key, window, cx);
    }

    #[cfg(test)]
    pub(crate) fn test_tree_open_count(&self) -> usize {
        self.sidebar.tree_open.len()
    }

    #[cfg(test)]
    pub(crate) fn test_show_settled(&self) -> bool {
        self.sidebar.show_settled
    }

    #[cfg(test)]
    pub(crate) fn test_tree_view(&self) -> bool {
        self.sidebar.tree_view
    }

    #[cfg(test)]
    pub(crate) fn test_search_input(&self) -> Entity<TextInput> {
        self.sidebar.search.clone()
    }

    #[cfg(test)]
    pub(crate) fn test_sidebar_highlight(&self) -> Option<usize> {
        self.sidebar.highlight
    }

    #[cfg(test)]
    pub(crate) fn test_filter(&self) -> Vec<ProjectId> {
        self.sidebar.filter.clone()
    }

    #[cfg(test)]
    pub(crate) fn test_popover(&self) -> Option<Popover> {
        self.sidebar.popover
    }

    #[cfg(test)]
    pub(crate) fn test_shelves_open(&self) -> (bool, bool) {
        (self.sidebar.working_open, self.sidebar.settled_open)
    }

    #[cfg(test)]
    pub(crate) fn test_fast_tick(&self) -> bool {
        self.sidebar.fast_tick.get()
    }
}

/// The shared look of a sidebar icon button (28 px).
fn icon_button(id: &'static str, t: &crate::theme::Theme) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .size(px(28.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded_md()
        .cursor_pointer()
        .text_color(t.secondary)
        .hover(|d| d.bg(t.hover))
}

/// The badge of a mailbox row: the chat icon for a chat, else the initial of the project.
fn row_badge(
    row: &crate::model::mailbox::MailboxRow,
    dim: bool,
    t: &crate::theme::Theme,
) -> gpui::Div {
    if row.project_id.is_some() {
        return badge(crate::model::mailbox::initial(&row.project), dim, t);
    }
    div()
        .size(px(16.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .child(icon(
            "message-circle",
            if dim { t.muted } else { t.secondary },
        ))
}

/// The badge with the initial of a project.
fn badge(initial: char, dim: bool, t: &crate::theme::Theme) -> gpui::Div {
    div()
        .size(px(16.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded_sm()
        .bg(t.active)
        .text_size(px(10.))
        .text_color(if dim { t.muted } else { t.secondary })
        .opacity(if dim { 0.7 } else { 1. })
        .child(initial.to_string())
}

#[cfg(test)]
mod tests;
