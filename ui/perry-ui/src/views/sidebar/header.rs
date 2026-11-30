//! The header row of the sidebar: search, project filter and "New session" (section 4.2).

use super::{FILTER_POPOVER_TOP, Popover, badge, icon_button};
use crate::model::mailbox::{
    FilterBadge, chats_id, filter_badge, filter_projects, toggle_project, workspace_projects,
};
use crate::theme::theme;
use crate::views::shell::PerryApp;
use crate::widgets::icon;
use crate::widgets::input::{Down, Up};
use gpui::{AnyElement, Context, IntoElement, KeyDownEvent, div, prelude::*, px};

impl PerryApp {
    pub(super) fn render_header(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = theme(cx).clone();
        let snap = &self.model.read(cx).snapshot;
        let projects = self
            .sidebar
            .current
            .map(|ws| workspace_projects(snap, ws))
            .unwrap_or_default();
        let badge_kind = filter_badge(&self.sidebar.filter, &projects);
        let filter_open = self.sidebar.popover == Some(Popover::ProjectFilter);
        let filtered = badge_kind != FilterBadge::All;
        let content: AnyElement = match badge_kind {
            FilterBadge::All => icon("folder", t.secondary).into_any_element(),
            FilterBadge::Chats => icon("message-circle", t.secondary).into_any_element(),
            FilterBadge::One(c) => div()
                .text_size(px(12.))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(t.text)
                .child(c.to_string())
                .into_any_element(),
            FilterBadge::Many(a, b) => div()
                .flex()
                .flex_col()
                .items_center()
                .text_size(px(9.))
                .line_height(px(10.))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(t.text)
                .child(a.to_string())
                .child(b.to_string())
                .into_any_element(),
        };
        let expanded = self.tree_all_expanded(cx);
        let expand_button = icon_button("tree-expand-all", &t)
            .debug_selector(|| "tree-expand-all".to_owned())
            .child(icon(
                if expanded {
                    "chevrons-down-up"
                } else {
                    "chevrons-up-down"
                },
                t.secondary,
            ))
            .on_click(cx.listener(move |this, _, _, cx| this.set_tree_expanded(!expanded, cx)));
        let show_settled = self.sidebar.show_settled;
        let settled_button = icon_button("tree-show-settled", &t)
            .debug_selector(|| "tree-show-settled".to_owned())
            .when(show_settled, |d| d.bg(t.active))
            .child(icon(
                if show_settled { "eye" } else { "eye-off" },
                t.secondary,
            ))
            .tooltip(crate::widgets::tooltip::tip(if show_settled {
                "Hide settled"
            } else {
                "Show settled"
            }))
            .on_click(cx.listener(move |this, _, _, cx| this.set_show_settled(!show_settled, cx)));
        let filter_button = icon_button("project-filter", &t)
            .debug_selector(|| "project-filter".to_owned())
            .when(filter_open || filtered, |d| d.bg(t.active))
            .child(content)
            .on_click(cx.listener(|this, _, window, cx| {
                if this.sidebar.popover == Some(Popover::ProjectFilter) {
                    this.close_popover(cx);
                } else {
                    this.open_popover(Popover::ProjectFilter, window, cx);
                }
            }));
        div()
            .flex_none()
            .px_2()
            .py_2()
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .child(
                div()
                    .id("sidebar-search")
                    .flex_1()
                    .min_w_0()
                    .on_action(
                        cx.listener(|this, _: &Up, _, cx| this.move_search_highlight(false, cx)),
                    )
                    .on_action(
                        cx.listener(|this, _: &Down, _, cx| this.move_search_highlight(true, cx)),
                    )
                    .on_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| {
                        if e.keystroke.key == "escape" {
                            this.clear_search(window, cx);
                        }
                    }))
                    .child(self.sidebar.search.clone()),
            )
            .when(self.sidebar.tree_view, |d| d.child(settled_button))
            .child(if self.sidebar.tree_view {
                expand_button.into_any_element()
            } else {
                filter_button.into_any_element()
            })
            .child(
                icon_button("new-session", &t)
                    .child(icon("plus", t.secondary))
                    .on_click(cx.listener(|this, _, window, cx| this.new_draft(window, cx))),
            )
            .into_any_element()
    }

    /// The popover of the project filter. A click selects one project. Shift+click toggles.
    pub(super) fn render_filter_popover(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = theme(cx).clone();
        let snap = &self.model.read(cx).snapshot;
        let projects = self
            .sidebar
            .current
            .map(|ws| workspace_projects(snap, ws))
            .unwrap_or_default();
        let query = self.sidebar.project_search.read(cx).text().to_owned();
        let shown = filter_projects(&projects, &query);
        let row = |id: (&'static str, usize)| {
            div()
                .id(id)
                .h(px(28.))
                .px_2()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .rounded_md()
                .cursor_pointer()
                .text_size(px(13.))
                .hover(|d| d.bg(t.hover))
        };
        let all = self.sidebar.filter.is_empty();
        let mut list = div()
            .id("filter-list")
            .max_h(px(320.))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .child(
                row(("filter-row", 0))
                    .child(icon("folder", t.secondary))
                    .child(div().flex_1().child("All projects"))
                    .when(all, |d| d.child(icon("check", t.secondary)))
                    .on_click(cx.listener(|this, _, _, cx| this.set_filter(Vec::new(), cx))),
            );
        for (i, project) in shown.iter().enumerate() {
            let id = project.id;
            let on = self.sidebar.filter.contains(&id);
            list = list.child(
                row(("filter-row", i + 1))
                    .child(badge(
                        crate::model::mailbox::initial(&project.name),
                        false,
                        &t,
                    ))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(project.name.clone()),
                    )
                    .when(on, |d| d.child(icon("check", t.secondary)))
                    .on_click(cx.listener(move |this, e: &gpui::ClickEvent, _, cx| {
                        let mut filter = this.sidebar.filter.clone();
                        toggle_project(&mut filter, id, e.modifiers().shift);
                        this.set_filter(filter, cx);
                    })),
            );
        }
        // The row of the chats (sessions without a project). It follows the projects.
        let chats = chats_id();
        let chats_on = self.sidebar.filter.contains(&chats);
        if query.trim().is_empty() || "chats".contains(&query.trim().to_lowercase()) {
            list = list.child(
                row(("filter-row", shown.len() + 1))
                    .debug_selector(|| "filter-chats".to_owned())
                    .child(icon("message-circle", t.secondary))
                    .child(div().flex_1().child("Chats"))
                    .when(chats_on, |d| d.child(icon("check", t.secondary)))
                    .on_click(cx.listener(move |this, e: &gpui::ClickEvent, _, cx| {
                        let mut filter = this.sidebar.filter.clone();
                        toggle_project(&mut filter, chats, e.modifiers().shift);
                        this.set_filter(filter, cx);
                    })),
            );
        }
        // The last entry opens the project settings of the current workspace.
        list = list.child(
            row(("filter-row", shown.len() + 2))
                .debug_selector(|| "filter-manage".to_owned())
                .child(icon("settings", t.secondary))
                .child(div().flex_1().child("Manage projects…"))
                .on_click(cx.listener(|this, _, window, cx| this.open_manage_projects(window, cx))),
        );
        div()
            .id("filter-popover")
            .key_context("SidebarPopover")
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, _, cx| {
                if e.keystroke.key == "escape" {
                    this.close_popover(cx);
                }
            }))
            .absolute()
            .top(px(FILTER_POPOVER_TOP))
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
            .child(self.sidebar.project_search.clone())
            .child(list)
            .into_any_element()
    }
}
