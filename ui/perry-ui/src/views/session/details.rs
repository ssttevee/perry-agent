//! The thread details popover (design-v5 section 4, WI-073). The "Thread details" button in the
//! top bar opens it. It replaces the bar under the title, the "Side chat" button and the
//! panel "Children" tab. It shows the title, the status, the model, the project, the worktree,
//! the git status, the parent and the children (a list that scrolls). It has no action.
//! The actions of the thread are in the "More" menu of the top bar (WI-083). A viewer sees no
//! write action there.
//!
//! The state is in `PerryApp` (`DetailsUi`), because the button is in the top bar. The pane
//! gives the numbers of the session (`SessionPane::details_info`) and runs the actions.

use super::{SessionPane, usage_label};
use crate::model::children::{ChildRow, child_rows};
use crate::model::settings::{Caps, caps};
use crate::model::snapshot::{session_title, status_label};
use crate::model::stats::{MeterLevel, meter_level, percent_label};
use crate::theme::theme;
use crate::views::shell::{PerryApp, TOP_BAR_HEIGHT};
use crate::widgets::button::{Kind, button};
use crate::widgets::context_menu::{ContextMenu, MenuEntry, MenuItem};
use crate::widgets::icon;
use gpui::{
    AnyElement, App, Context, FontWeight, IntoElement, MouseButton, Pixels, Point, SharedString,
    Window, div, prelude::*, px, relative,
};
use perry_client_core::session::SyncStatus;
use perry_client_core::{ServerId, SessionKey};
use perry_protocol::SessionStatus;
use std::collections::HashMap;

/// The width of the popover on a desktop window.
const POPOVER_WIDTH: f32 = 380.;
/// The children list shows at most this height, then it scrolls.
pub(crate) const CHILDREN_MAX_HEIGHT: f32 = 220.;

/// An action that needs a confirm.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Confirm {
    Archive,
    Delete,
}

/// The state of the popover.
#[derive(Debug, Default)]
pub(crate) struct DetailsUi {
    pub(crate) open: bool,
    pub(crate) confirm: Option<Confirm>,
    /// The admin flag of the user for each server (`GET /me`). Unknown means "not an admin".
    pub(crate) admin: HashMap<ServerId, bool>,
    /// A delete call runs.
    pub(crate) busy: bool,
}

/// What the pane tells the popover about its session.
pub(crate) struct DetailsInfo {
    pub status: Option<SessionStatus>,
    pub usage: String,
    pub context_percent: Option<f64>,
    pub has_stats: bool,
    pub sync: &'static str,
    pub server: String,
}

impl SessionPane {
    pub(crate) fn details_info(&self, cx: &App) -> DetailsInfo {
        let snap = &self.model.read(cx).snapshot;
        let session = snap.any_session(self.key);
        let view = self.view(cx);
        let stats = view.as_ref().and_then(|v| v.parity.stats.clone());
        let usage = match (stats.as_ref(), session) {
            // The stats of pi are newer than the totals of the session list (they can be 0).
            (Some(st), _) => usage_label(st.tokens.input, st.tokens.output, st.cost),
            (None, Some(s)) => usage_label(s.tokens_in, s.tokens_out, s.cost_usd),
            (None, None) => String::new(),
        };
        let sync = match view.map(|v| v.sync) {
            Some(SyncStatus::Cached) => "Offline copy",
            Some(SyncStatus::Syncing) => "Syncing…",
            Some(SyncStatus::Live) => "Live",
            Some(SyncStatus::NeedsSync) => "Needs sync",
            None => "",
        };
        DetailsInfo {
            status: session.map(|s| s.status),
            usage,
            context_percent: stats.as_ref().and_then(|s| s.context_percent),
            has_stats: stats.is_some(),
            sync,
            server: snap
                .server(self.key.server)
                .map(|s| status_label(&s.status))
                .unwrap_or_default(),
        }
    }

    /// "Compact now" from the popover.
    pub(crate) fn compact_now(&mut self, cx: &mut Context<Self>) {
        self.error = None;
        self.compact(None, cx);
    }

    /// "Reload pi" from the popover.
    pub(crate) fn reload_now(&mut self, cx: &mut Context<Self>) {
        self.error = None;
        self.reload(cx);
    }
}

fn status_text(status: Option<SessionStatus>) -> &'static str {
    match status {
        Some(SessionStatus::Idle) => "idle",
        Some(SessionStatus::Running) => "running",
        Some(SessionStatus::WaitingUi) => "waiting for you",
        Some(SessionStatus::Error) => "error",
        Some(SessionStatus::Stopped) => "stopped",
        None => "unknown",
    }
}

impl PerryApp {
    /// The rights of the user in the workspace of a session. Unknown data gives no rights.
    pub(crate) fn details_caps(&self, key: SessionKey, cx: &App) -> Caps {
        let snap = &self.model.read(cx).snapshot;
        match snap.locate(key) {
            Some((workspace, _)) => caps(
                workspace,
                self.details
                    .admin
                    .get(&key.server)
                    .copied()
                    .unwrap_or(false),
            ),
            None => Caps::NONE,
        }
    }

    #[cfg(test)]
    pub(crate) fn details_is_open(&self) -> bool {
        self.details.open
    }

    /// Open or close the popover (the button).
    pub(crate) fn toggle_details(&mut self, cx: &mut Context<Self>) {
        if self.details.open {
            self.close_details(cx);
            return;
        }
        let Some(key) = self.panel_session(cx) else {
            return;
        };
        self.context_menu = None;
        self.details.open = true;
        self.details.confirm = None;
        self.refresh_children(key, cx);
        self.ensure_admin_flag(key.server, cx);
        cx.notify();
    }

    /// Close the popover or the confirm (`Escape`, the button, a click outside). Returns `true`
    /// if one was open.
    pub(crate) fn close_details(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.details.open && self.details.confirm.is_none() {
            return false;
        }
        self.details.open = false;
        self.details.confirm = None;
        cx.notify();
        true
    }

    /// Ask the server if the user is an instance admin. A test build skips the call (see the
    /// note in `select`): a test sets `details.admin`.
    #[cfg(not(test))]
    fn ensure_admin_flag(&mut self, server: ServerId, cx: &mut Context<Self>) {
        if self.details.admin.contains_key(&server) {
            return;
        }
        let store = self.store(cx);
        cx.spawn(async move |this, cx| {
            let admin = store.me(server).await.map(|u| u.is_admin).unwrap_or(false);
            let _ = this.update(cx, |this, cx| {
                let changed = this.details.admin.insert(server, admin) != Some(admin);
                // The rights can change the entries of an open More menu.
                if changed
                    && this.more_menu_open
                    && let Some(anchor) = this.context_menu.as_ref().map(|m| m.anchor)
                {
                    this.build_more_menu(anchor, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    #[cfg(test)]
    fn ensure_admin_flag(&mut self, _: ServerId, _: &mut Context<Self>) {}

    /// Delete the archived session of the popover. The view closes when the call succeeds.
    fn delete_open_session(&mut self, key: SessionKey, cx: &mut Context<Self>) {
        if self.details.busy {
            return;
        }
        self.details.busy = true;
        let store = self.store(cx);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = store.delete_session(key).await;
            let _ = this.update(cx, |this, cx| {
                this.details.busy = false;
                this.details.confirm = None;
                match result {
                    Ok(()) => {
                        // The user can open another session while the call runs.
                        if this.selected == Some(key) {
                            this.details.open = false;
                            this.close_session_view(cx);
                        }
                    }
                    Err(e) => {
                        if this.selected == Some(key) {
                            this.details.open = false;
                        }
                        this.show_error(format!("Cannot delete the session: {e}"), cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// The "Thread details" button of the top bar.
    pub(crate) fn render_details_button(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = theme(cx).clone();
        let open = self.details.open;
        div()
            .debug_selector(|| "details-button".to_owned())
            .id("details-button")
            .flex_none()
            .size(px(crate::views::shell::TOP_BAR_BUTTON))
            .flex()
            .items_center()
            .justify_center()
            .rounded_md()
            .cursor_pointer()
            .when(open, |d| d.bg(t.active))
            .hover(|d| d.bg(t.hover))
            .child(icon("info", if open { t.text } else { t.secondary }))
            .on_click(cx.listener(|this, _, _, cx| this.toggle_details(cx)))
            .into_any_element()
    }

    /// The "More" button of the top bar. It opens the menu with the actions of the thread.
    pub(crate) fn render_more_button(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = theme(cx).clone();
        let open = self.context_menu.is_some() && self.more_menu_open;
        div()
            .debug_selector(|| "more-button".to_owned())
            .id("more-button")
            .flex_none()
            .size(px(crate::views::shell::TOP_BAR_BUTTON))
            .flex()
            .items_center()
            .justify_center()
            .rounded_md()
            .cursor_pointer()
            .when(open, |d| d.bg(t.active))
            .hover(|d| d.bg(t.hover))
            .child(icon("ellipsis", if open { t.text } else { t.secondary }))
            .on_click(cx.listener(|this, e: &gpui::ClickEvent, _, cx| {
                this.open_more_menu(e.position(), cx)
            }))
            .into_any_element()
    }

    /// Open the More menu at `position` (window coordinates). A second click closes it.
    pub(crate) fn open_more_menu(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        if self.more_menu_open && self.close_context_menu(cx) {
            return;
        }
        self.build_more_menu(position, cx);
    }

    /// Build the More menu from the current rights and open it at `position`.
    fn build_more_menu(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(key) = self.panel_session(cx) else {
            return;
        };
        let Some(session) = self
            .model
            .read(cx)
            .snapshot
            .any_session(key)
            .map(|s| (s.archived_at.is_some(), s.parent_session_id, s.private))
        else {
            return;
        };
        let (archived, parent, private) = session;
        let write = self.details_caps(key, cx).manage_content;
        self.ensure_admin_flag(key.server, cx);
        let app = cx.entity();
        let item =
            |label: &'static str,
             run: fn(&mut PerryApp, SessionKey, &mut Window, &mut Context<PerryApp>)| {
                let app = app.clone();
                MenuItem::new(label, move |window, cx| {
                    app.update(cx, |this, cx| run(this, key, window, cx));
                })
            };
        let mut entries = Vec::new();
        if let Some(parent) = parent {
            let app = app.clone();
            let parent = SessionKey::new(key.server, parent);
            entries.push(MenuEntry::Item(
                MenuItem::new("Go to parent", move |window, cx| {
                    app.update(cx, |this, cx| this.open_session(parent, window, cx));
                })
                .icon("git-fork"),
            ));
        }
        if write {
            entries.push(MenuEntry::Item(item("Rename", |this, key, window, cx| {
                this.open_rename(key, window, cx)
            })));
        }
        // A child follows its parent, so only a top-level session has the item.
        if private && parent.is_none() {
            entries.push(MenuEntry::Item(item(
                "Make shared",
                |this, key, window, cx| {
                    this.ask_thread_action(
                        crate::views::sidebar::ThreadAction::MakeShared(key),
                        window,
                        cx,
                    )
                },
            )));
        }
        entries.push(MenuEntry::Item(item("Export as HTML", |this, _, _, cx| {
            if let Some(pane) = this.pane().cloned() {
                pane.update(cx, |p, cx| p.export_html(cx));
            }
        })));
        if write && !archived {
            entries.push(MenuEntry::Item(item("Compact now", |this, _, _, cx| {
                if let Some(pane) = this.pane().cloned() {
                    pane.update(cx, |p, cx| p.compact_now(cx));
                }
            })));
            entries.push(MenuEntry::Item(item("Reload pi", |this, _, _, cx| {
                if let Some(pane) = this.pane().cloned() {
                    pane.update(cx, |p, cx| p.reload_now(cx));
                }
            })));
            // A child has no Archive: the parent archives it.
            if parent.is_none() {
                entries.push(MenuEntry::Separator);
                entries.push(MenuEntry::Item(item("Archive", |this, _, _, cx| {
                    this.details.confirm = Some(Confirm::Archive);
                    cx.notify();
                })));
            }
        }
        if write && archived {
            entries.push(MenuEntry::Separator);
            entries.push(MenuEntry::Item(item("Delete", |this, _, _, cx| {
                this.details.confirm = Some(Confirm::Delete);
                cx.notify();
            })));
        }
        self.details.open = false;
        self.details.confirm = None;
        self.open_context_menu(ContextMenu::new(position, entries), cx);
        // `open_context_menu` clears the flag, so it is set after the call.
        self.more_menu_open = true;
    }

    /// The labels of the open menu (tests).
    #[cfg(test)]
    pub(crate) fn test_menu_labels(&self) -> Vec<String> {
        self.context_menu
            .as_ref()
            .map(|m| {
                m.entries
                    .iter()
                    .filter_map(|e| match e {
                        MenuEntry::Item(i) => Some(i.label.to_string()),
                        MenuEntry::Separator => None,
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    /// The index of the menu row with this label (tests).
    #[cfg(test)]
    pub(crate) fn test_menu_index(&self, label: &str) -> Option<usize> {
        self.context_menu
            .as_ref()?
            .entries
            .iter()
            .position(|e| matches!(e, MenuEntry::Item(i) if i.label.as_ref() == label))
    }

    /// The question of Archive and Delete. It sits under the top bar, like the popover.
    pub(crate) fn render_details_confirm(
        &self,
        narrow: bool,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let confirm = self.details.confirm?;
        let key = self.panel_session(cx)?;
        if !self.details_caps(key, cx).manage_content {
            return None;
        }
        let t = theme(cx).clone();
        let (text, ok, kind) = match confirm {
            Confirm::Archive => (
                "Archive this thread? An archive is final: you cannot restore the thread. \
                 Its children are archived too. You can still read it.",
                "Archive",
                Kind::Primary,
            ),
            Confirm::Delete => (
                "Delete this thread for all users? This cannot be undone. Its children \
                 are deleted too.",
                "Delete",
                Kind::Danger,
            ),
        };
        let busy = self.details.busy;
        let card = div()
            .debug_selector(|| "details-confirm".to_owned())
            .id("details-confirm")
            .absolute()
            .top(px(TOP_BAR_HEIGHT))
            .when(narrow, |d| d.left_0().right_0().border_b_1().rounded_b_lg())
            .when(!narrow, |d| {
                d.right(px(12.))
                    .mt_1()
                    .w(px(POPOVER_WIDTH))
                    .max_w_full()
                    .border_1()
                    .rounded_lg()
            })
            .p_3()
            .flex()
            .flex_col()
            .gap_2()
            .border_color(t.border)
            .bg(t.bg)
            .shadow_lg()
            .occlude()
            .child(div().text_size(px(12.)).child(text))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .justify_end()
                    .gap_2()
                    .child(
                        button("details-confirm-cancel", "Cancel", Kind::Plain, cx)
                            .debug_selector(|| "details-confirm-cancel".to_owned())
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.details.confirm = None;
                                cx.notify();
                            })),
                    )
                    .child(
                        button("details-confirm-ok", ok, kind, cx)
                            .debug_selector(|| "details-confirm-ok".to_owned())
                            .opacity(if busy { 0.5 } else { 1.0 })
                            .on_click(cx.listener(move |this, _, _, cx| match confirm {
                                Confirm::Archive => {
                                    this.details.confirm = None;
                                    this.close_details(cx);
                                    if let Some(pane) = this.pane().cloned() {
                                        pane.update(cx, |p, cx| p.archive(cx));
                                    }
                                }
                                Confirm::Delete => this.delete_open_session(key, cx),
                            })),
                    ),
            );
        Some(
            div()
                .absolute()
                .inset_0()
                .child(
                    div()
                        .absolute()
                        .left_0()
                        .right_0()
                        .bottom_0()
                        .top(px(TOP_BAR_HEIGHT))
                        .occlude()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _, cx| {
                                this.close_details(cx);
                            }),
                        ),
                )
                .child(card)
                .into_any_element(),
        )
    }

    /// The popover and the layer under it. It is a child of the main column. A phone-width
    /// window gets a sheet that fills the width.
    pub(crate) fn render_details(
        &self,
        narrow: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.details.open {
            return None;
        }
        let key = self.panel_session(cx)?;
        let pane = self.pane()?.clone();
        let t = theme(cx).clone();
        let info = pane.read(cx).details_info(cx);
        let snap = self.model.read(cx).snapshot.clone();
        let session = snap.any_session(key).cloned()?;
        let parent = session
            .parent_session_id
            .map(|p| SessionKey::new(key.server, p));
        let project = snap
            .locate(key)
            .and_then(|(_, p)| p.map(|p| p.name.clone()));
        let worktree = session.worktree.clone().filter(|w| w.removed_at.is_none());
        let git = self.worktree_status.read(cx).label(key);
        let now = crate::host::now_ms(cx) as i64;
        let rows = child_rows(&snap, key, now);
        let title = session_title(&session);
        let model = snap.model_label(key);

        let label = |text: &'static str| {
            div()
                .flex_none()
                .w(px(72.))
                .text_size(px(12.))
                .text_color(t.muted)
                .child(text)
        };
        let value = |text: String| {
            div()
                .flex_1()
                .min_w_0()
                .text_size(px(12.))
                .text_color(t.text)
                .child(text)
        };
        let row = |id: &'static str, name: &'static str, text: String| {
            div()
                .debug_selector(move || id.to_owned())
                .flex_none()
                .flex()
                .flex_row()
                .gap_2()
                .child(label(name))
                .child(value(text))
        };
        let section = |name: &'static str| {
            div()
                .debug_selector(move || format!("details-section-{}", name.to_lowercase()))
                .flex_none()
                .pt_2()
                .text_size(px(11.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.muted)
                .child(name)
        };
        let dot = match info.status {
            Some(SessionStatus::Running | SessionStatus::WaitingUi) => t.warn,
            Some(SessionStatus::Error) => t.error,
            Some(SessionStatus::Idle) => t.ok,
            _ => t.muted,
        };
        let mut body = div()
            .flex_none()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .flex_none()
                    .flex()
                    .flex_row()
                    .items_start()
                    .gap_2()
                    .child(
                        div()
                            .debug_selector(|| "details-title".to_owned())
                            .flex_1()
                            .min_w_0()
                            .font_weight(FontWeight::MEDIUM)
                            .child(title),
                    ),
            )
            .child(
                div()
                    .debug_selector(|| "details-status".to_owned())
                    .flex_none()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .text_size(px(12.))
                    .text_color(t.muted)
                    .child(div().size(px(8.)).rounded_full().bg(dot))
                    .child(format!("status: {} · {}", status_text(info.status), model)),
            );
        // The context meter and the usage.
        if info.has_stats {
            let percent = info.context_percent;
            let color = match percent.map(meter_level) {
                Some(MeterLevel::Full) => t.error,
                Some(MeterLevel::Warn) => t.warn,
                Some(MeterLevel::Ok) => t.ok,
                None => t.muted,
            };
            let fill = percent.map_or(0.0, |p| (p / 100.0).clamp(0.0, 1.0)) as f32;
            body = body.child(
                div()
                    .flex_none()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .text_size(px(12.))
                    .text_color(t.muted)
                    .child(
                        div()
                            .w(px(36.))
                            .h(px(4.))
                            .rounded_full()
                            .bg(t.active)
                            .overflow_hidden()
                            .child(div().h_full().w(relative(fill)).bg(color)),
                    )
                    .child(format!("Context {}", percent_label(percent))),
            );
        }
        body = body.child(
            div()
                .flex_none()
                .text_size(px(12.))
                .text_color(t.muted)
                .child(
                    [info.usage.as_str(), info.sync, info.server.as_str()]
                        .into_iter()
                        .filter(|s| !s.is_empty())
                        .collect::<Vec<_>>()
                        .join(" · "),
                ),
        );

        // Project, worktree and git.
        if let Some(name) = project {
            body = body.child(row("details-project", "Project", name));
        }
        if let Some(w) = worktree {
            body = body
                .child(row("details-worktree", "Worktree", w.path))
                .child(row("details-branch", "Branch", w.branch))
                .child(row("details-base", "Base", w.base_branch));
            if let Some(git) = git {
                body = body.child(row("details-git", "Git", git));
            }
        }

        // The parent.
        if let Some(parent) = parent {
            let parent_title = snap
                .any_session(parent)
                .map_or_else(|| "Parent thread".to_owned(), session_title);
            body = body.child(section("Parent")).child(
                div()
                    .debug_selector(|| "details-parent".to_owned())
                    .id("details-parent")
                    .flex_none()
                    .px_2()
                    .py_1()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .rounded_md()
                    .cursor_pointer()
                    .text_size(px(13.))
                    .hover(|d| d.bg(t.hover))
                    .child(icon("git-fork", t.secondary).size(px(14.)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(parent_title),
                    )
                    .child(div().text_size(px(12.)).text_color(t.muted).child("Open"))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.close_details(cx);
                        this.open_session(parent, window, cx);
                    })),
            );
        }

        // The children. The list scrolls when it is long.
        body = body.child(section("Children"));
        body = body.child(self.render_details_children(rows, cx));

        let max_height =
            (f32::from(window.viewport_size().height) - TOP_BAR_HEIGHT - 12.).max(120.);
        let popover = div()
            .debug_selector(|| "details-popover".to_owned())
            .id("details-popover")
            .absolute()
            .top(px(TOP_BAR_HEIGHT))
            .when(narrow, |d| d.left_0().right_0().border_b_1().rounded_b_lg())
            .when(!narrow, |d| {
                d.right(px(12.))
                    .mt_1()
                    .w(px(POPOVER_WIDTH))
                    .max_w_full()
                    .border_1()
                    .rounded_lg()
            })
            .max_h(px(max_height))
            .overflow_y_scroll()
            .p_3()
            .border_color(t.border)
            .bg(t.bg)
            .shadow_lg()
            .occlude()
            .child(body);
        Some(
            div()
                .debug_selector(|| "details-layer".to_owned())
                .absolute()
                .left_0()
                .right_0()
                .bottom_0()
                .top(px(TOP_BAR_HEIGHT))
                .occlude()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        this.close_details(cx);
                    }),
                )
                .into_any_element(),
        )
        .map(|layer| {
            div()
                .absolute()
                .inset_0()
                .child(layer)
                .child(popover)
                .into_any_element()
        })
    }

    fn render_details_children(&self, rows: Vec<ChildRow>, cx: &mut Context<Self>) -> AnyElement {
        let t = theme(cx).clone();
        let error = self.panel_ui.children_error.clone();
        if rows.is_empty() {
            let text = match &error {
                Some(e) => format!("Cannot load the children: {e}"),
                None => "No delegates or side chats yet.".to_owned(),
            };
            return div()
                .debug_selector(|| "children-empty".to_owned())
                .flex_none()
                .px_2()
                .py_1()
                .text_size(px(12.))
                .text_color(t.muted)
                .child(text)
                .into_any_element();
        }
        let mut list = div()
            .id("children-list")
            .debug_selector(|| "children-list".to_owned())
            .flex_none()
            .max_h(px(CHILDREN_MAX_HEIGHT))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_1();
        if let Some(e) = error {
            list = list.child(
                div()
                    .debug_selector(|| "children-error".to_owned())
                    .flex_none()
                    .px_2()
                    .py_1()
                    .text_size(px(11.))
                    .text_color(t.error)
                    .child(format!(
                        "The list can be old. Cannot load the children: {e}"
                    )),
            );
        }
        for (i, row) in rows.into_iter().enumerate() {
            list = list.child(self.render_child_row(i, row, cx));
        }
        list.into_any_element()
    }

    fn render_child_row(&self, i: usize, row: ChildRow, cx: &mut Context<Self>) -> AnyElement {
        let t = theme(cx).clone();
        let dot = match row.status {
            SessionStatus::Running | SessionStatus::WaitingUi => t.warn,
            SessionStatus::Error => t.error,
            SessionStatus::Idle => t.ok,
            SessionStatus::Stopped => t.muted,
        };
        let status = row.status_text();
        let (kind, key) = (row.kind, row.key);
        let sub: SharedString = format!("{} · {}", kind.label(), row.model).into();
        div()
            .debug_selector(move || format!("child-row-{i}"))
            .id(("child-row", i))
            .flex_none()
            .px_2()
            .py_1()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .rounded_md()
            .cursor_pointer()
            .hover(|d| d.bg(t.hover))
            .on_click(cx.listener(move |this, _, window, cx| {
                // On a phone the panel is a sheet. The tab opens it, and the popover would
                // hide it, so the popover closes.
                this.close_details(cx);
                this.open_child_tab(kind, key, cx);
                let _ = window;
            }))
            .child(
                div()
                    .flex_none()
                    .child(icon(kind.icon(), t.secondary).size(px(16.))),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .text_size(px(13.))
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(row.title),
                    )
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(t.muted)
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(sub),
                    ),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .text_size(px(11.))
                    .text_color(t.muted)
                    .child(div().size(px(8.)).rounded_full().bg(dot))
                    .child(status)
                    .child(format!("· {}", row.age)),
            )
            .into_any_element()
    }
}
