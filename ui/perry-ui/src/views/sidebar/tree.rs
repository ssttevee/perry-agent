//! The tree view of the sidebar (design v5 section 5.2): projects, threads, children and so on.
//! The model is `model::tree`. The rows are compact (28 px). A thin line at each level shows
//! the nesting, a chevron expands and collapses, and a dot shows the activity state.

use super::mailbox::{action_button, action_slot};
use super::select::checkbox;
use crate::model::mailbox::relative_time;
use crate::model::tree::{DotState, TreeProject, TreeThread, build_tree};
use crate::theme::{Theme, theme};
use crate::views::shell::PerryApp;
use crate::widgets::{chevron, icon};
use gpui::{AnyElement, Context, IntoElement, SharedString, div, prelude::*, px};
use perry_client_core::SessionKey;

const ROW_HEIGHT: f32 = 28.;
/// The indent of one level.
const INDENT: f32 = 14.;
const DOT_SIZE: f32 = 8.;

/// The dot of a thread. `pulse` is the phase of the clock (the running dot changes with it).
/// The lock of a private session: a small icon after the title (design v10 section 2.3).
pub(crate) fn private_lock(t: &Theme) -> gpui::Stateful<gpui::Div> {
    div()
        .id("private-lock")
        .debug_selector(|| "private-lock".to_owned())
        .flex_none()
        .child(crate::widgets::icon("lock", t.muted).size(px(12.)))
}

pub(crate) fn dot(state: DotState, pulse: bool, t: &Theme) -> gpui::Div {
    let base = div()
        .size(px(DOT_SIZE))
        .flex_none()
        .rounded_full()
        .debug_selector(move || format!("dot-{state:?}"));
    match state {
        DotState::Running => base.bg(t.info).opacity(if pulse { 1. } else { 0.4 }),
        DotState::Waiting => base.bg(t.warn),
        DotState::Error => base.bg(t.error),
        DotState::Unread => base.bg(t.info),
        DotState::Idle => base.border_1().border_color(t.muted).opacity(0.7),
        // A settled thread has no dot. The slot stays, so the titles align.
        DotState::Settled => div().size(px(DOT_SIZE)).flex_none(),
    }
}

impl PerryApp {
    /// The tree of the current workspace, with the project filter and the search applied.
    pub(crate) fn current_tree(&self, cx: &gpui::App) -> Vec<TreeProject> {
        self.tree_with_settled(self.sidebar.show_settled, cx)
    }

    /// The tree with or without the settled threads, whatever the toggle says.
    fn tree_with_settled(&self, show_settled: bool, cx: &gpui::App) -> Vec<TreeProject> {
        let Some(ws) = self.sidebar.current else {
            return Vec::new();
        };
        let query = self.sidebar.search.read(cx).text().to_owned();
        build_tree(
            &self.model.read(cx).snapshot,
            ws,
            &self.sidebar.filter,
            &query,
            show_settled,
            self.now_ms(cx),
        )
    }

    /// The numbers that the project rows show (a test helper).
    #[cfg(test)]
    pub(crate) fn test_project_counts(&self, cx: &gpui::App) -> Vec<usize> {
        self.current_tree(cx)
            .iter()
            .map(|p| p.threads.len())
            .collect()
    }

    /// A thread is open: a search opens all, so does "Expand all".
    pub(super) fn thread_open(&self, key: SessionKey, searching: bool) -> bool {
        searching || self.sidebar.tree_expand_all || self.sidebar.tree_open.contains(&key)
    }

    /// Every project of the tree is open and every thread with children is open.
    pub(crate) fn tree_all_expanded(&self, cx: &gpui::App) -> bool {
        let tree = self.current_tree(cx);
        !tree.is_empty()
            && tree.iter().all(|p| {
                !self.sidebar.tree_closed.contains(&p.filter_id())
                    && crate::model::tree::flatten(&p.threads)
                        .iter()
                        .filter(|t| t.expandable())
                        .all(|t| self.thread_open(t.key, false))
            })
    }

    /// Open all projects and threads, or close them all. An open loads the children that the
    /// client does not have yet.
    pub(crate) fn set_tree_expanded(&mut self, expand: bool, cx: &mut Context<Self>) {
        let tree = self.current_tree(cx);
        if expand {
            self.sidebar.tree_closed.clear();
            self.sidebar.tree_expand_all = true;
            self.sidebar.tree_open.clear();
            self.load_missing_children(cx);
        } else {
            self.sidebar.tree_expand_all = false;
            self.sidebar.tree_open.clear();
            for project in &tree {
                self.sidebar.tree_closed.insert(project.filter_id());
            }
        }
        cx.notify();
    }

    /// The list area of the tree view.
    pub(super) fn render_tree(&self, searching: bool, cx: &mut Context<Self>) -> AnyElement {
        let t = theme(cx).clone();
        let now = self.now_ms(cx);
        let tree = self.current_tree(cx);
        let running = tree
            .iter()
            .flat_map(|p| crate::model::tree::flatten(&p.threads))
            .any(|th| th.dot == DotState::Running);
        self.sidebar.fast_tick.set(running);
        let pulse = (now / 1000) % 2 == 0;
        let mut list = div()
            .id("sidebar-tree")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.sidebar.list_scroll)
            .px_1()
            .flex()
            .flex_col();
        if tree.is_empty() {
            list = list.child(div().p_3().text_size(px(12.)).text_color(t.muted).child(
                if searching {
                    "No session matches."
                } else if self.sidebar.current.is_some() {
                    "No sessions yet."
                } else {
                    "No workspace."
                },
            ));
        }
        for project in &tree {
            let id = project.filter_id();
            let open = searching || !self.sidebar.tree_closed.contains(&id);
            list = list.child(self.tree_project_row(project, open, cx));
            if open {
                for thread in &project.threads {
                    list = list.child(self.tree_thread(thread, 0, now, pulse, searching, cx));
                }
            }
        }
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(list)
            .into_any_element()
    }

    fn tree_project_row(
        &self,
        project: &TreeProject,
        open: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = theme(cx).clone();
        let id = project.filter_id();
        // Only top-level threads count: an expanded child must not change the number.
        let count = project.threads.len();
        let name = project.name.clone();
        div()
            .id(SharedString::from(format!("tree-project-{id}")))
            .debug_selector(move || format!("tree-project-{name}"))
            .h(px(ROW_HEIGHT))
            .flex_none()
            .px_2()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .rounded_md()
            .cursor_pointer()
            .text_size(px(12.))
            .text_color(t.secondary)
            .hover(|d| d.bg(t.hover))
            .child(chevron(open, t.muted))
            .child(icon(
                if project.id.is_some() {
                    "folder"
                } else {
                    "message-circle"
                },
                t.secondary,
            ))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .child(project.name.clone()),
            )
            .child(div().text_color(t.muted).child(count.to_string()))
            .on_click(cx.listener(move |this, _, _, cx| {
                if !this.sidebar.tree_closed.remove(&id) {
                    this.sidebar.tree_closed.insert(id);
                }
                cx.notify();
            }))
            .into_any_element()
    }

    /// One thread row, then its children when it is open. A search opens all the rows.
    fn tree_thread(
        &self,
        thread: &TreeThread,
        depth: usize,
        now: i64,
        pulse: bool,
        searching: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = theme(cx).clone();
        let key = thread.key;
        let open = self.thread_open(key, searching) && thread.expandable();
        let selected = self.selected == Some(key);
        let group: SharedString = format!("tree-{}", key.id).into();
        let touch = crate::host::touch_device(cx);
        let narrow = self.narrow_layout();
        let settled = thread.settled;
        let age = relative_time(now, thread.activity_ms());
        // The nesting lines: one thin line for each level above the row.
        let mut guides = div().h_full().flex_none().flex().flex_row();
        for _ in 0..=depth {
            guides = guides.child(
                div()
                    .w(px(INDENT))
                    .h_full()
                    .flex_none()
                    .flex()
                    .justify_center()
                    .child(div().w(px(1.)).h_full().bg(t.border)),
            );
        }
        let chevron_slot: AnyElement = if thread.expandable() {
            div()
                .debug_selector({
                    let title = thread.title.clone();
                    move || format!("tree-chevron-{title}")
                })
                .id(SharedString::from(format!("tree-chevron-{}", key.id)))
                .size(px(16.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded_sm()
                .hover(|d| d.bg(t.active))
                .child(chevron(open, t.muted))
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.toggle_tree_thread(key, cx);
                }))
                .into_any_element()
        } else {
            div().size(px(16.)).flex_none().into_any_element()
        };
        let action = action_button(
            SharedString::from(format!("tree-settle-{}", key.id)),
            if settled { "Unsettle" } else { "Settle" },
            format!("tree-action-{}", thread.title),
            &t,
        )
        .on_click(cx.listener(move |this, _, window, cx| {
            cx.stop_propagation();
            this.set_settled(key, !settled, window, cx);
        }));
        let row = div()
            .id(SharedString::from(format!("tree-thread-{}", key.id)))
            .debug_selector({
                let title = thread.title.clone();
                move || format!("tree-thread-{title}")
            })
            .group(group.clone())
            .relative()
            .h(px(ROW_HEIGHT))
            .flex_none()
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .pr_2()
            .rounded_md()
            .cursor_pointer()
            .text_size(px(13.))
            .text_color(if settled { t.muted } else { t.text })
            .when(selected, |d| d.bg(t.selected))
            .when(self.is_row_selected(key), |d| d.bg(t.active))
            .hover(|d| d.bg(t.hover))
            .child(guides)
            .child(chevron_slot)
            .when(self.in_select_mode(), |d| {
                d.child(checkbox(self.is_row_selected(key), &t))
            })
            .child(dot(thread.dot, pulse, &t))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .child(thread.title.clone()),
            )
            .when(thread.private, |d| d.child(private_lock(&t)))
            .child(action_slot(
                group,
                touch,
                narrow,
                div().text_size(px(11.)).text_color(t.muted).child(age),
                action,
            ))
            .on_click(cx.listener(move |this, e: &gpui::ClickEvent, window, cx| {
                this.row_clicked(key, e, window, cx)
            }));
        let row = self.with_thread_menu(row, key, cx);
        let mut block = div().flex().flex_col().child(row);
        if open {
            for child in &thread.children {
                block = block.child(self.tree_thread(child, depth + 1, now, pulse, searching, cx));
            }
        }
        block.into_any_element()
    }

    /// Ask the server for the children that the client does not have yet, for each thread of
    /// the current workspace (once for each thread). A search in the tree needs them to find
    /// a child that no one has expanded.
    pub(super) fn load_missing_children(&mut self, cx: &mut Context<Self>) {
        let Some(ws) = self.sidebar.current else {
            return;
        };
        let snap = &self.model.read(cx).snapshot;
        let Some(server) = snap.server(ws.server) else {
            return;
        };
        let all: Vec<&perry_protocol::Session> = server
            .sessions
            .iter()
            .chain(&server.children)
            .filter(|s| s.workspace_id == ws.workspace && s.archived_at.is_none())
            .collect();
        let missing: Vec<SessionKey> = all
            .iter()
            .filter(|s| s.child_count > 0)
            .filter(|s| {
                let known = all
                    .iter()
                    .filter(|c| c.parent_session_id == Some(s.id))
                    .count();
                u64::try_from(known).unwrap_or(u64::MAX) < s.child_count
            })
            .map(|s| SessionKey::new(ws.server, s.id))
            .filter(|k| !self.sidebar.children_requested.contains(k))
            .collect();
        for key in missing {
            self.sidebar.children_requested.insert(key);
            let store = self.store(cx);
            cx.spawn(async move |this, cx| {
                let _ = store.load_children(key, false).await;
                let _ = this.update(cx, |this, cx| {
                    this.model.update(cx, |m, cx| m.refresh(cx));
                });
            })
            .detach();
        }
    }

    /// Expand or collapse a thread. An expand loads the children that the client does not have.
    pub(super) fn toggle_tree_thread(&mut self, key: SessionKey, cx: &mut Context<Self>) {
        if self.sidebar.tree_expand_all {
            // Keep the other threads open and close this one.
            self.sidebar.tree_expand_all = false;
            // Use the full tree: the rows that the toggle hides keep their state.
            let tree = self.tree_with_settled(true, cx);
            for project in &tree {
                for t in crate::model::tree::flatten(&project.threads) {
                    if t.expandable() && t.key != key {
                        self.sidebar.tree_open.insert(t.key);
                    }
                }
            }
            cx.notify();
            return;
        }
        if self.sidebar.tree_open.remove(&key) {
            cx.notify();
            return;
        }
        self.sidebar.tree_open.insert(key);
        let snap = &self.model.read(cx).snapshot;
        let known = snap.server(key.server).map_or(0, |s| {
            s.children
                .iter()
                .chain(&s.sessions)
                .filter(|c| c.parent_session_id == Some(key.id) && c.archived_at.is_none())
                .count()
        });
        let wanted = snap
            .any_session(key)
            .map_or(0, |s| usize::try_from(s.child_count).unwrap_or(usize::MAX));
        if known < wanted {
            let store = self.store(cx);
            cx.spawn(async move |this, cx| {
                let _ = store.load_children(key, false).await;
                let _ = this.update(cx, |this, cx| {
                    this.model.update(cx, |m, cx| m.refresh(cx));
                });
            })
            .detach();
        }
        cx.notify();
    }
}
