//! Multi-select (design v5 section 13.1). "Select" in the thread menu starts the select mode.
//! In this mode each row shows a check box. A click toggles a row and Shift-click selects a
//! range. A bar at the bottom of the sidebar shows the count and the bulk actions. Archive and
//! Delete ask once for all rows. Escape and "Cancel" end the mode.

use crate::model::tree::TreeThread;
use crate::theme::{Theme, theme};
use crate::views::dialogs::ConfirmDialog;
use crate::views::shell::PerryApp;
use crate::widgets::icon;
use gpui::{
    AnyElement, AppContext as _, ClickEvent, Context, IntoElement, SharedString, Window, div,
    prelude::*, px,
};
use perry_client_core::SessionKey;
use perry_protocol::rest::PutSessionMarks;
use std::collections::HashSet;

/// A command of the bottom bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BulkAction {
    Settle,
    Unsettle,
    Archive,
    Delete,
}

impl BulkAction {
    fn label(self) -> &'static str {
        match self {
            Self::Settle => "Settle",
            Self::Unsettle => "Unsettle",
            Self::Archive => "Archive",
            Self::Delete => "Delete",
        }
    }

    fn what(self) -> &'static str {
        match self {
            Self::Settle => "settle",
            Self::Unsettle => "unsettle",
            Self::Archive => "archive",
            Self::Delete => "delete",
        }
    }
}

/// The state of the select mode.
#[derive(Default)]
pub(crate) struct SelectState {
    pub(super) active: bool,
    pub(super) selected: HashSet<SessionKey>,
    /// The row of the last plain click. A Shift-click selects from it.
    pub(super) anchor: Option<SessionKey>,
    /// Archive or Delete that waits for the confirm, with the rows that it applies to.
    pub(super) pending: Option<(BulkAction, Vec<SessionKey>)>,
    /// A bulk action runs. The bar and the rows wait for it.
    pub(super) busy: bool,
    /// Counts the clears. A running action clears only the state that it started with.
    generation: u64,
}

impl SelectState {
    pub(super) fn clear(&mut self) {
        let generation = self.generation + 1;
        *self = Self {
            generation,
            ..Self::default()
        };
    }
}

/// The check box of a row.
pub(super) fn checkbox(checked: bool, t: &Theme) -> gpui::Div {
    div()
        .size(px(16.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded_sm()
        .border_1()
        .border_color(if checked { t.primary } else { t.muted })
        .when(checked, |d| d.bg(t.primary))
        .child(div().when(checked, |d| d.child(icon("check", t.on_primary))))
}

impl PerryApp {
    pub(crate) fn in_select_mode(&self) -> bool {
        self.sidebar.select.active
    }

    pub(super) fn is_row_selected(&self, key: SessionKey) -> bool {
        self.sidebar.select.selected.contains(&key)
    }

    /// Start the select mode with this thread selected (the thread menu).
    pub(crate) fn start_select(&mut self, key: SessionKey, cx: &mut Context<Self>) {
        let select = &mut self.sidebar.select;
        select.active = true;
        select.selected.insert(key);
        select.anchor = Some(key);
        cx.notify();
    }

    /// End the select mode (Cancel and Escape). It returns `true` if the mode was on.
    pub(crate) fn end_select(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.sidebar.select.active {
            return false;
        }
        if self.sidebar.select.busy {
            // The action runs. Escape does nothing, but the key is used.
            return true;
        }
        self.sidebar.select.clear();
        cx.notify();
        true
    }

    /// Drop the selected rows that are not in the store any more.
    pub(super) fn prune_selection_keys(&mut self, cx: &mut Context<Self>) {
        if self.sidebar.select.selected.is_empty() {
            return;
        }
        let snap = &self.model.read(cx).snapshot;
        let before = self.sidebar.select.selected.len();
        let gone: Vec<SessionKey> = self
            .sidebar
            .select
            .selected
            .iter()
            .filter(|k| {
                snap.any_session(**k)
                    .is_none_or(|s| s.archived_at.is_some())
            })
            .copied()
            .collect();
        for key in &gone {
            self.sidebar.select.selected.remove(key);
        }
        if self.sidebar.select.selected.is_empty() && !self.sidebar.select.busy {
            self.sidebar.select.clear();
            cx.notify();
        } else if self.sidebar.select.selected.len() != before {
            cx.notify();
        }
    }

    /// The rows that the sidebar shows now, from the top, in the order of the view.
    pub(super) fn visible_keys(&self, cx: &gpui::App) -> Vec<SessionKey> {
        if self.sidebar.tree_view {
            let searching = !self.sidebar.search.read(cx).text().trim().is_empty();
            let mut out = Vec::new();
            for project in self.current_tree(cx) {
                if !searching && self.sidebar.tree_closed.contains(&project.filter_id()) {
                    continue;
                }
                for thread in &project.threads {
                    self.collect_tree_keys(thread, searching, &mut out);
                }
            }
            return out;
        }
        if !self.sidebar.search.read(cx).text().trim().is_empty() {
            return self.search_rows(cx).iter().map(|r| r.key).collect();
        }
        let mailbox = self.current_mailbox(cx);
        let selected = self.selected;
        let working = crate::model::mailbox::shelf_view(
            &mailbox.working,
            self.sidebar.working_open,
            None,
            selected,
        );
        let settled = crate::model::mailbox::shelf_view(
            &mailbox.settled,
            self.sidebar.settled_open,
            Some(crate::model::mailbox::settled_limit(
                self.sidebar.settled_more,
            )),
            selected,
        );
        mailbox
            .active
            .iter()
            .chain(working.rows)
            .chain(settled.rows)
            .map(|r| r.key)
            .collect()
    }

    fn collect_tree_keys(&self, thread: &TreeThread, searching: bool, out: &mut Vec<SessionKey>) {
        out.push(thread.key);
        if self.thread_open(thread.key, searching) && thread.expandable() {
            for child in &thread.children {
                self.collect_tree_keys(child, searching, out);
            }
        }
    }

    /// A click on a row. Outside the select mode it opens the thread. In the select mode it
    /// toggles the row, or with Shift it selects the range from the last clicked row.
    pub(super) fn row_clicked(
        &mut self,
        key: SessionKey,
        event: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.sidebar.select.active {
            self.open_session(key, window, cx);
            return;
        }
        if self.sidebar.select.busy {
            return;
        }
        let order = self.visible_keys(cx);
        let anchor = self.sidebar.select.anchor;
        let select = &mut self.sidebar.select;
        let range = if event.modifiers().shift {
            let from = anchor.and_then(|a| order.iter().position(|k| *k == a));
            let to = order.iter().position(|k| *k == key);
            from.zip(to)
        } else {
            None
        };
        match range {
            Some((from, to)) => {
                let (lo, hi) = (from.min(to), from.max(to));
                select.selected.extend(order[lo..=hi].iter().copied());
            }
            None => {
                if !select.selected.remove(&key) {
                    select.selected.insert(key);
                }
                select.anchor = Some(key);
            }
        }
        // The mode ends when the user deselects the last row.
        if select.selected.is_empty() {
            select.clear();
        }
        cx.notify();
    }

    /// The selected rows, in the order of the view.
    fn selected_in_order(&self, cx: &gpui::App) -> Vec<SessionKey> {
        let mut order = self.visible_keys(cx);
        order.retain(|k| self.sidebar.select.selected.contains(k));
        // A selected row that the view hides (a collapsed row) still counts.
        for key in &self.sidebar.select.selected {
            if !order.contains(key) {
                order.push(*key);
            }
        }
        order
    }

    /// The bar at the bottom of the sidebar. It shows only in the select mode.
    pub(super) fn render_select_bar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.sidebar.select.active {
            return None;
        }
        let t = theme(cx).clone();
        let count = self.sidebar.select.selected.len();
        let none = count == 0 || self.sidebar.select.busy;
        let button =
            |action: BulkAction, cx: &mut Context<Self>| {
                let id: SharedString = format!("bulk-{}", action.what()).into();
                let selector = id.to_string();
                div()
                    .debug_selector(move || selector.clone())
                    .id(id)
                    .h(px(26.))
                    .px_2()
                    .flex()
                    .items_center()
                    .rounded_md()
                    .border_1()
                    .border_color(t.border)
                    .bg(t.card)
                    .text_size(px(12.))
                    .text_color(if none { t.muted } else { t.secondary })
                    .when(!none, |d| d.cursor_pointer().hover(|d| d.bg(t.hover)))
                    .child(action.label())
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.ask_bulk_action(action, window, cx)
                    }))
            };
        Some(
            div()
                .id("select-bar")
                .debug_selector(|| "select-bar".to_owned())
                .flex_none()
                .p_2()
                .flex()
                .flex_col()
                .gap_2()
                .border_t_1()
                .border_color(t.border)
                .bg(t.sidebar)
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(t.secondary)
                        .child(format!("{count} selected")),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .gap_1()
                        .child(button(BulkAction::Settle, cx))
                        .child(button(BulkAction::Unsettle, cx))
                        .child(button(BulkAction::Archive, cx))
                        .child(button(BulkAction::Delete, cx))
                        .child(
                            div()
                                .debug_selector(|| "bulk-cancel".to_owned())
                                .id("bulk-cancel")
                                .h(px(26.))
                                .px_2()
                                .flex()
                                .items_center()
                                .rounded_md()
                                .cursor_pointer()
                                .text_size(px(12.))
                                .text_color(t.secondary)
                                .hover(|d| d.bg(t.hover))
                                .child("Cancel")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.end_select(cx);
                                })),
                        ),
                )
                .into_any_element(),
        )
    }

    /// Run a bar action. Archive and Delete ask once for all rows.
    pub(crate) fn ask_bulk_action(
        &mut self,
        action: BulkAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.sidebar.select.busy {
            return;
        }
        let mut keys = self.selected_in_order(cx);
        if matches!(action, BulkAction::Archive | BulkAction::Delete) {
            // An action on a parent covers its children: do not send them again.
            let snap = &self.model.read(cx).snapshot;
            let all = keys.clone();
            keys.retain(|k| {
                let mut parent = snap.any_session(*k).and_then(|s| s.parent_session_id);
                while let Some(id) = parent {
                    let pk = SessionKey::new(k.server, id);
                    if all.contains(&pk) {
                        return false;
                    }
                    parent = snap.any_session(pk).and_then(|s| s.parent_session_id);
                }
                true
            });
        }
        if keys.is_empty() {
            return;
        }
        match action {
            BulkAction::Settle | BulkAction::Unsettle => {
                self.run_bulk(action, keys, window, cx);
            }
            BulkAction::Archive | BulkAction::Delete => {
                let n = keys.len();
                let things = if n == 1 {
                    "1 thread".to_owned()
                } else {
                    format!("{n} threads")
                };
                let dialog = if action == BulkAction::Archive {
                    ConfirmDialog::new(
                        "Archive the threads",
                        &format!(
                            "Archive {things}? An archive is final: you cannot restore the \
                             threads later."
                        ),
                        "Archive",
                    )
                } else {
                    ConfirmDialog::new(
                        "Delete the threads",
                        &format!("Delete {things} for good? You cannot undo this."),
                        "Delete",
                    )
                }
                .cancel_label("Cancel");
                self.sidebar.select.pending = Some((action, keys));
                let dialog = cx.new(|_| dialog);
                self.show_dialog(dialog, window, cx);
            }
        }
    }

    /// The user confirmed Archive or Delete for the selected rows.
    pub(super) fn run_bulk_action(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((action, keys)) = self.sidebar.select.pending.take() {
            self.run_bulk(action, keys, window, cx);
        }
    }

    fn run_bulk(
        &mut self,
        action: BulkAction,
        keys: Vec<SessionKey>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let store = self.store(cx);
        self.sidebar.select.busy = true;
        let generation = self.sidebar.select.generation;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let mut failed = 0usize;
            let mut last_error = String::new();
            for key in &keys {
                let key = *key;
                let result = match action {
                    BulkAction::Settle | BulkAction::Unsettle => store
                        .put_session_marks(
                            key,
                            PutSessionMarks {
                                settled: Some(action == BulkAction::Settle),
                                seen: None,
                            },
                        )
                        .await
                        .map(|_| ()),
                    BulkAction::Archive => store.archive_session(key, true).await.map(|_| ()),
                    BulkAction::Delete => store.delete_session(key).await,
                };
                if let Err(e) = result {
                    failed += 1;
                    last_error = e.to_string();
                }
            }
            let _ = this.update(cx, |this, cx| {
                if matches!(action, BulkAction::Archive | BulkAction::Delete)
                    && this.selected.is_some_and(|k| keys.contains(&k))
                {
                    this.close_session_view(cx);
                }
                if failed > 0 {
                    this.show_error(
                        format!(
                            "Cannot {} {failed} of {} threads: {last_error}",
                            action.what(),
                            keys.len()
                        ),
                        cx,
                    );
                }
                if this.sidebar.select.generation == generation {
                    this.sidebar.select.clear();
                }
                this.model.update(cx, |m, cx| m.refresh(cx));
                cx.notify();
            });
        })
        .detach();
    }

    #[cfg(test)]
    pub(crate) fn test_selected_keys(&self) -> HashSet<SessionKey> {
        self.sidebar.select.selected.clone()
    }

    #[cfg(test)]
    pub(crate) fn test_visible_keys(&self, cx: &gpui::App) -> Vec<SessionKey> {
        self.visible_keys(cx)
    }

    #[cfg(test)]
    pub(crate) fn test_click_row(
        &mut self,
        key: SessionKey,
        modifiers: gpui::Modifiers,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let event = ClickEvent::Mouse(gpui::MouseClickEvent {
            down: gpui::MouseDownEvent {
                button: gpui::MouseButton::Left,
                position: gpui::point(px(0.), px(0.)),
                modifiers,
                click_count: 1,
                first_mouse: false,
            },
            up: gpui::MouseUpEvent {
                button: gpui::MouseButton::Left,
                position: gpui::point(px(0.), px(0.)),
                modifiers,
                click_count: 1,
            },
        });
        self.row_clicked(key, &event, window, cx);
    }
}
