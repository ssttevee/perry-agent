//! The tree view of the sidebar: servers, workspaces, projects and sessions.

use super::{connection_color, status_color};
use crate::model::tree::{NodeId, build_tree, toggle};
use crate::theme::theme;
use crate::views::router::MainView;
use crate::views::settings::SettingsTarget;
use crate::views::shell::PerryApp;
use crate::widgets::{Kind, button, chevron};
use gpui::{AnyElement, Context, FontWeight, IntoElement, div, prelude::*, px};
use perry_client_core::ServerId;
use perry_protocol::WorkspaceId;

impl PerryApp {
    pub(super) fn render_tree(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let t = theme(cx).clone();
        let snap = self.model.read(cx).snapshot.clone();
        let rows = build_tree(&snap, &self.collapsed, false);
        if rows.is_empty() {
            return vec![
                div()
                    .p_3()
                    .text_color(t.muted)
                    .child("No servers yet. Open the Servers tab.")
                    .into_any_element(),
            ];
        }
        rows.into_iter()
            .enumerate()
            .map(|(i, row)| {
                let node = row.node;
                let selected = matches!(node, NodeId::Session(k) if Some(k) == self.selected);
                let marker = row.expandable.then_some(row.expanded);
                let dot = row.status.map(|s| status_color(s, cx));
                let server_status = match node {
                    NodeId::Server(id) => snap.server(id).map(|s| s.status.clone()),
                    _ => None,
                };
                let project = match node {
                    NodeId::Project(s, p) => Some((s, p)),
                    _ => None,
                };
                let workspace: Option<(ServerId, WorkspaceId)> = match node {
                    NodeId::Workspace(s, w) => Some((s, w)),
                    _ => None,
                };
                div()
                    .id(("tree", i))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .pl(px(8. + 14. * row.depth as f32))
                    .pr_2()
                    .py_0p5()
                    .rounded_md()
                    .cursor_pointer()
                    .when(selected, |d| d.bg(t.accent_bg))
                    .when(row.depth == 0, |d| d.font_weight(FontWeight::SEMIBOLD))
                    .hover(|d| d.bg(t.hover))
                    .child(
                        div()
                            .w(px(12.))
                            .flex_none()
                            .when_some(marker, |d, open| d.child(chevron(open, t.muted))),
                    )
                    .when_some(dot, |d, c| {
                        d.child(div().size(px(7.)).flex_none().rounded_full().bg(c))
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .child(row.label),
                    )
                    .when_some(server_status, |d, s| {
                        d.child(
                            div()
                                .size(px(8.))
                                .flex_none()
                                .rounded_full()
                                .bg(connection_color(&s, cx)),
                        )
                    })
                    .when_some(project, |d, (s, p)| {
                        d.child(
                            button(("newp", i), "+", Kind::Plain, cx).on_click(cx.listener(
                                move |this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.open_new_session(Some((s, p)), window, cx);
                                },
                            )),
                        )
                    })
                    .when_some(workspace, |d, (s, w)| {
                        d.child(button(("wsset", i), "Settings", Kind::Plain, cx).on_click(
                            cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.open_settings(
                                    SettingsTarget::Workspace(s, w),
                                    None,
                                    window,
                                    cx,
                                );
                            }),
                        ))
                    })
                    .on_click(cx.listener(move |this, _, window, cx| match node {
                        NodeId::Session(key) => this.navigate(MainView::Session(key), window, cx),
                        other => {
                            toggle(&mut this.collapsed, other);
                            cx.notify();
                        }
                    }))
                    .into_any_element()
            })
            .collect()
    }
}
