//! The workspace switcher widget. The sidebar and the settings navigation both use it.
//!
//! - `switcher_button`: the button with the workspace name, the server dot and the chevron.
//! - `switcher_popover`: the tree of servers and workspaces, with a filter, a "New workspace…"
//!   row for each server and the footer.
//!
//! The widget has no state of its own. The host keeps the open flag, the filter input and the
//! focus handle, and handles the `SwitcherAction` that the widget sends.

use crate::model::mailbox::{
    SWITCHER_FILTER_MIN, WorkspaceKey, switcher_tree, workspace_count, workspace_label,
};
use crate::model::snapshot::Snapshot;
use crate::theme::theme;
use crate::widgets::{Kind, TextInput, button, icon};
use gpui::{
    AnyElement, Context, Entity, FocusHandle, FontWeight, IntoElement, KeyDownEvent, Rgba, Window,
    div, prelude::*, px,
};
use perry_client_core::{ConnectionStatus, ServerId};
use perry_protocol::RunnerState;
use std::collections::HashSet;
use std::rc::Rc;

/// What the user chose in the popover.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SwitcherAction {
    /// Show this workspace.
    Pick(WorkspaceKey),
    /// Make a workspace on this server.
    NewWorkspace(ServerId),
    ManageServers,
    AddServer,
    SignIn(ServerId),
    Retry(ServerId),
    /// The first press of "Remove" (the host asks again) or the second (the host removes).
    Remove(ServerId),
    Close,
}

/// What the popover shows and where it sits.
pub struct SwitcherView<'a> {
    pub snap: &'a Snapshot,
    pub current: Option<WorkspaceKey>,
    pub filter: &'a Entity<TextInput>,
    pub focus: &'a FocusHandle,
    /// The element ID prefix, so that two switchers do not share IDs.
    pub id: &'static str,
    /// The position in the host.
    pub top: f32,
    pub left: f32,
    /// The host handles sign in, retry and remove of a server (the sidebar does).
    pub server_actions: bool,
    pub signing_in: &'a HashSet<ServerId>,
    pub confirm_remove: Option<ServerId>,
}

pub fn connection_color(status: &ConnectionStatus, cx: &gpui::App) -> Rgba {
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

/// The button at the top of the sidebar or of the settings navigation. The host adds the click
/// handler.
pub fn switcher_button(
    id: &'static str,
    snap: &Snapshot,
    current: Option<WorkspaceKey>,
    open: bool,
    cx: &gpui::App,
) -> gpui::Stateful<gpui::Div> {
    let t = theme(cx).clone();
    let label = current
        .and_then(|key| workspace_label(snap, key))
        .unwrap_or_else(|| "No workspace".to_owned());
    let dot = current
        .and_then(|key| snap.server(key.server))
        .map(|s| connection_color(&s.status, cx));
    div()
        .id(id)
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
        .child(icon("chevron-down", t.muted))
}

/// The popover. `on_action` is the host handler of the choices.
pub fn switcher_popover<V: 'static>(
    view: SwitcherView<'_>,
    on_action: impl Fn(&mut V, SwitcherAction, &mut Window, &mut Context<V>) + 'static,
    cx: &mut Context<V>,
) -> AnyElement {
    let t = theme(cx).clone();
    let act = Rc::new(on_action);
    let id = view.id;
    let snap = view.snap;
    let filter_text = view.filter.read(cx).text().to_owned();
    let show_filter = workspace_count(snap) > SWITCHER_FILTER_MIN;
    let tree = switcher_tree(snap, if show_filter { &filter_text } else { "" });
    let mut list = div()
        .id((id, 0usize))
        .max_h(px(360.))
        .overflow_y_scroll()
        .flex()
        .flex_col();
    for (si, server) in tree.iter().enumerate() {
        let sid = server.id;
        let signing = view.signing_in.contains(&sid);
        let action = match server.status {
            ConnectionStatus::AuthRequired => Some(("Sign in", true)),
            ConnectionStatus::Disconnected { .. } => Some(("Retry", false)),
            _ => None,
        };
        let connected = server.status == ConnectionStatus::Connected;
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
                .when(
                    view.server_actions && crate::host::host(cx).can_remove_server(sid),
                    |d| {
                        let confirming = view.confirm_remove == Some(sid);
                        let act = act.clone();
                        d.child(
                            button(
                                (id, 1000 + si),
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
                                move |this, _, window, cx| {
                                    act(this, SwitcherAction::Remove(sid), window, cx)
                                },
                            )),
                        )
                    },
                )
                .when(view.server_actions, |d| {
                    let act = act.clone();
                    d.when_some(action, |d, (text, sign_in)| {
                        d.child(
                            button(
                                (id, 2000 + si),
                                if signing { "Signing in…" } else { text },
                                if sign_in { Kind::Primary } else { Kind::Plain },
                                cx,
                            )
                            .py(px(1.))
                            .text_size(px(11.))
                            .on_click(cx.listener(
                                move |this, _, window, cx| {
                                    let a = if sign_in {
                                        SwitcherAction::SignIn(sid)
                                    } else {
                                        SwitcherAction::Retry(sid)
                                    };
                                    act(this, a, window, cx)
                                },
                            )),
                        )
                    })
                }),
        );
        for (wi, ws) in server.workspaces.iter().enumerate() {
            let key = ws.key;
            let current = view.current == Some(key);
            let act = act.clone();
            list = list.child(
                div()
                    .id((id, 3000 + si * 1000 + wi))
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
                    .when(current, |d| d.child(icon("check", t.secondary)))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        act(this, SwitcherAction::Pick(key), window, cx)
                    })),
            );
        }
        // A filter hides this row: it is for browsing, not for searching.
        if connected && filter_text.trim().is_empty() {
            let act = act.clone();
            list = list.child(
                div()
                    .id((id, 500_000 + si))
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
                    .text_color(t.secondary)
                    .hover(|d| d.bg(t.hover))
                    .child(icon("plus", t.secondary))
                    .child("New workspace…")
                    .on_click(cx.listener(move |this, _, window, cx| {
                        act(this, SwitcherAction::NewWorkspace(sid), window, cx)
                    })),
            );
        }
    }
    if tree.is_empty()
        || (!filter_text.trim().is_empty() && tree.iter().all(|s| s.workspaces.is_empty()))
    {
        list = list.child(div().p_2().text_size(px(12.)).text_color(t.muted).child(
            if filter_text.trim().is_empty() {
                "No server yet."
            } else {
                "No match."
            },
        ));
    }
    let footer_item = |item: usize, label: &'static str| {
        div()
            .id((id, 600_000 + item))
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
    let esc = act.clone();
    let add = act.clone();
    let manage = act.clone();
    div()
        .id((id, 4_000_000usize))
        .key_context("SidebarPopover")
        .track_focus(view.focus)
        .on_key_down(cx.listener(move |this, e: &KeyDownEvent, window, cx| {
            if e.keystroke.key == "escape" {
                esc(this, SwitcherAction::Close, window, cx);
            }
        }))
        .absolute()
        .top(px(view.top))
        .left(px(view.left))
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
        .when(show_filter, |d| d.child(view.filter.clone()))
        .child(list)
        .child(div().h(px(1.)).mx_1().bg(t.border))
        .child(footer_item(1, "Add server…").on_click(
            cx.listener(move |this, _, window, cx| {
                add(this, SwitcherAction::AddServer, window, cx)
            }),
        ))
        .child(footer_item(2, "Manage servers…").on_click(cx.listener(
            move |this, _, window, cx| manage(this, SwitcherAction::ManageServers, window, cx),
        )))
        .into_any_element()
}
