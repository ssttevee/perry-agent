//! The workspace switcher: the button at the top of the sidebar and its popover (section 4.1).

use super::{Popover, SWITCHER_POPOVER_TOP};
use crate::host::host;
use crate::model::mailbox::{SWITCHER_FILTER_MIN, switcher_tree, workspace_count, workspace_label};
use crate::theme::theme;
use crate::views::shell::PerryApp;
use crate::widgets::{Kind, button, icon};
use gpui::{AnyElement, Context, FontWeight, IntoElement, KeyDownEvent, Rgba, div, prelude::*, px};
use perry_client_core::ConnectionStatus;
use perry_protocol::RunnerState;

fn connection_color(status: &ConnectionStatus, cx: &gpui::App) -> Rgba {
    let t = theme(cx);
    match status {
        ConnectionStatus::Connected => t.ok,
        ConnectionStatus::Connecting => t.muted,
        ConnectionStatus::Disconnected { .. } => t.error,
        ConnectionStatus::AuthRequired => t.warn,
    }
}

fn runner_text(state: RunnerState) -> &'static str {
    match state {
        RunnerState::Stopped => "stopped",
        RunnerState::Starting => "starting",
        RunnerState::Running => "running",
        RunnerState::Error => "error",
    }
}

impl PerryApp {
    /// The button with the name of the current workspace and its server.
    pub(super) fn render_switcher_button(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = theme(cx).clone();
        let snap = &self.model.read(cx).snapshot;
        let current = self.sidebar.current;
        let label = current
            .and_then(|key| workspace_label(snap, key))
            .unwrap_or_else(|| "No workspace".to_owned());
        let dot = current
            .and_then(|key| snap.server(key.server))
            .map(|s| connection_color(&s.status, cx));
        let open = self.sidebar.popover == Some(Popover::Switcher);
        div()
            .flex_none()
            .px_2()
            .pt_2()
            .child(
                div()
                    .id("workspace-switcher")
                    .h(px(32.))
                    .px_2()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .rounded_md()
                    .cursor_pointer()
                    .text_size(px(13.))
                    .font_weight(FontWeight::MEDIUM)
                    .when(open, |d| d.bg(t.active))
                    .hover(|d| d.bg(t.hover))
                    .when_some(dot, |d, c| {
                        d.child(div().size(px(7.)).flex_none().rounded_full().bg(c))
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(label),
                    )
                    .child(icon("chevron-down").text_color(t.muted))
                    .on_click(cx.listener(|this, _, window, cx| {
                        if this.sidebar.popover == Some(Popover::Switcher) {
                            this.close_popover(cx);
                        } else {
                            this.open_popover(Popover::Switcher, window, cx);
                        }
                    })),
            )
            .into_any_element()
    }

    /// The popover under the button: servers with their workspaces, and the footer actions.
    pub(super) fn render_switcher_popover(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = theme(cx).clone();
        let snap = self.model.read(cx).snapshot.clone();
        let single = host(cx).single_server();
        let filter_text = self.sidebar.switcher_filter.read(cx).text().to_owned();
        let show_filter = workspace_count(&snap) > SWITCHER_FILTER_MIN;
        let tree = switcher_tree(&snap, if show_filter { &filter_text } else { "" });
        let mut list = div()
            .id("switcher-list")
            .max_h(px(360.))
            .overflow_y_scroll()
            .flex()
            .flex_col();
        for (si, server) in tree.iter().enumerate() {
            let id = server.id;
            let signing = self.signing_in.contains(&id);
            let action = match server.status {
                ConnectionStatus::AuthRequired => Some(("Sign in", true)),
                ConnectionStatus::Disconnected { .. } => Some(("Retry", false)),
                _ => None,
            };
            list = list.child(
                div()
                    .h(px(28.))
                    .px_2()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .size(px(7.))
                            .flex_none()
                            .rounded_full()
                            .bg(connection_color(&server.status, cx)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_size(px(12.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.secondary)
                            .child(server.name.clone()),
                    )
                    .when(!single, |d| {
                        let confirming = self.sidebar.confirm_remove == Some(id);
                        d.child(
                            button(
                                ("switcher-server-remove", si),
                                if confirming {
                                    "Confirm remove"
                                } else {
                                    "Remove"
                                },
                                Kind::Danger,
                                cx,
                            )
                            .py(px(1.))
                            .text_size(px(11.))
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    if this.sidebar.confirm_remove == Some(id) {
                                        this.remove_server(id, cx);
                                    } else {
                                        this.sidebar.confirm_remove = Some(id);
                                        cx.notify();
                                    }
                                },
                            )),
                        )
                    })
                    .when_some(action, |d, (text, sign_in)| {
                        d.child(
                            button(
                                ("switcher-server-action", si),
                                if signing { "Signing in…" } else { text },
                                if sign_in { Kind::Primary } else { Kind::Plain },
                                cx,
                            )
                            .py(px(1.))
                            .text_size(px(11.))
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    if sign_in {
                                        this.start_sign_in(id, cx);
                                    } else {
                                        this.store(cx).reconnect(id);
                                    }
                                },
                            )),
                        )
                    }),
            );
            for (wi, ws) in server.workspaces.iter().enumerate() {
                let key = ws.key;
                let current = self.sidebar.current == Some(key);
                list = list.child(
                    div()
                        .id(("switcher-ws", si * 1000 + wi))
                        .h(px(28.))
                        .pl(px(24.))
                        .pr_2()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .rounded_md()
                        .cursor_pointer()
                        .text_size(px(13.))
                        .when(current, |d| d.bg(t.selected))
                        .hover(|d| d.bg(t.hover))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .child(ws.name.clone()),
                        )
                        .when_some(ws.runner, |d, state| {
                            d.child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(if state == RunnerState::Error {
                                        t.error
                                    } else {
                                        t.muted
                                    })
                                    .child(runner_text(state)),
                            )
                        })
                        .when(current, |d| d.child(icon("check").text_color(t.secondary)))
                        .on_click(cx.listener(move |this, _, _, cx| this.set_workspace(key, cx))),
                );
            }
        }
        if tree.iter().all(|s| s.workspaces.is_empty()) {
            list = list.child(div().p_2().text_size(px(12.)).text_color(t.muted).child(
                if filter_text.trim().is_empty() {
                    "No workspaces."
                } else {
                    "No match."
                },
            ));
        }
        let footer_item = |id: &'static str, label: &'static str| {
            div()
                .id(id)
                .h(px(28.))
                .px_2()
                .flex()
                .flex_row()
                .items_center()
                .rounded_md()
                .cursor_pointer()
                .text_size(px(13.))
                .text_color(t.secondary)
                .hover(|d| d.bg(t.hover))
                .child(label)
        };
        div()
            .id("switcher-popover")
            .key_context("SidebarPopover")
            .track_focus(&self.sidebar.popover_focus)
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, _, cx| {
                if e.keystroke.key == "escape" {
                    this.close_popover(cx);
                }
            }))
            .absolute()
            .top(px(SWITCHER_POPOVER_TOP))
            .left(px(8.))
            .w(px(240.))
            .p_1()
            .flex()
            .flex_col()
            .gap_1()
            .rounded_lg()
            .border_1()
            .border_color(t.border)
            .bg(t.card)
            .shadow_lg()
            .occlude()
            .when(show_filter, |d| {
                d.child(self.sidebar.switcher_filter.clone())
            })
            .child(list)
            .child(div().h(px(1.)).mx_1().bg(t.border))
            .when(!single, |d| {
                d.child(
                    footer_item("switcher-add-server", "Add server…").on_click(cx.listener(
                        |this, _, window, cx| {
                            this.close_popover(cx);
                            this.open_add_server(window, cx);
                        },
                    )),
                )
            })
            .child(
                footer_item("switcher-manage", "Manage servers…").on_click(
                    cx.listener(|this, _, window, cx| this.open_manage_servers(window, cx)),
                ),
            )
            .into_any_element()
    }
}
