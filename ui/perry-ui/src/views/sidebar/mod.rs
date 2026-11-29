//! The sidebar. `render` is the one entry point of the shell. The sidebar has its own state in
//! `PerryApp` (`tab`, `collapsed`, `signing_in`, `confirm_remove`). Each list is in its own file:
//! `tree`, `merged` (Active and Recent) and `servers`. WI-032 replaces them with the mailbox.

mod merged;
mod servers;
mod tree;

use crate::model::merged as merged_model;
use crate::theme::theme;
use crate::views::shell::PerryApp;
use crate::widgets::{Kind, button, icon};
use gpui::{AnyElement, Context, FontWeight, IntoElement, Pixels, Rgba, div, prelude::*, px};
use perry_client_core::ConnectionStatus;
use perry_protocol::SessionStatus;

const RECENT_LIMIT: usize = 50;

/// The list that the sidebar shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tab {
    Tree,
    Active,
    Recent,
    Servers,
}

/// Render the sidebar with this width.
pub(crate) fn render(app: &PerryApp, width: Pixels, cx: &mut Context<PerryApp>) -> AnyElement {
    app.render_sidebar(width, cx)
}

pub(super) fn status_color(status: SessionStatus, cx: &gpui::App) -> Rgba {
    let t = theme(cx);
    match status {
        SessionStatus::Running => t.ok,
        SessionStatus::WaitingUi => t.warn,
        SessionStatus::Error => t.error,
        SessionStatus::Idle | SessionStatus::Stopped => t.muted,
    }
}

pub(super) fn connection_color(status: &ConnectionStatus, cx: &gpui::App) -> Rgba {
    let t = theme(cx);
    match status {
        ConnectionStatus::Connected => t.ok,
        ConnectionStatus::Connecting => t.muted,
        ConnectionStatus::Disconnected { .. } => t.error,
        ConnectionStatus::AuthRequired => t.warn,
    }
}

impl PerryApp {
    pub(super) fn render_tabs(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = theme(cx).clone();
        let mut row = div().flex().flex_row().gap_1().px_2().pb_2();
        for (i, (tab, label)) in [
            (Tab::Tree, "Tree"),
            (Tab::Active, "Active"),
            (Tab::Recent, "Recent"),
            (Tab::Servers, "Servers"),
        ]
        .into_iter()
        .enumerate()
        {
            let on = self.tab == tab;
            row = row.child(
                div()
                    .id(("tab", i))
                    .flex_1()
                    .py_1()
                    .flex()
                    .justify_center()
                    .rounded_md()
                    .text_size(px(12.))
                    .cursor_pointer()
                    .when(on, |d| d.bg(t.active).font_weight(FontWeight::SEMIBOLD))
                    .hover(|d| d.bg(t.hover))
                    .child(label)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.tab = tab;
                        cx.notify();
                    })),
            );
        }
        row.into_any_element()
    }

    pub(super) fn render_sidebar(&self, width: gpui::Pixels, cx: &mut Context<Self>) -> AnyElement {
        let t = theme(cx).clone();
        let snap = self.model.read(cx).snapshot.clone();
        let content = match self.tab {
            Tab::Tree => self.render_tree(cx),
            Tab::Active => {
                let rows = merged_model::active(&snap);
                self.render_merged(rows, "No session is running.", cx)
            }
            Tab::Recent => {
                let rows = merged_model::recent(&snap, RECENT_LIMIT);
                self.render_merged(rows, "No sessions yet.", cx)
            }
            Tab::Servers => self.render_servers(cx),
        };
        div()
            .debug_selector(|| "sidebar".to_owned())
            .w(width)
            .h_full()
            .flex_none()
            .flex()
            .flex_col()
            .bg(t.sidebar)
            .border_r_1()
            .border_color(t.border)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .px_3()
                    .py_2()
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(16.))
                            .child("Perry"),
                    )
                    .child(
                        button("new-session", "New session", Kind::Primary, cx).on_click(
                            cx.listener(|this, _, window, cx| {
                                this.open_new_session(None, window, cx)
                            }),
                        ),
                    ),
            )
            .child(self.render_tabs(cx))
            .child(
                div()
                    .id("sidebar-scroll")
                    .flex_1()
                    .overflow_y_scroll()
                    .px_1()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .children(content),
            )
            .child(
                div()
                    .flex_none()
                    .p_2()
                    .border_t_1()
                    .border_color(t.border)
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
                            .child(icon("settings"))
                            .child("Settings")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_default_settings(window, cx)
                            })),
                    ),
            )
            .into_any_element()
    }
}
