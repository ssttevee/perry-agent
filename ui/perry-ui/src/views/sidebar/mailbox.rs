//! The mailbox: Active rows (or the search results) and the Working and Settled shelves at the
//! bottom (section 4.3).

use super::select::checkbox;
use super::{CARD_HEIGHT, SHELF_HEADER_HEIGHT, SLIM_HEIGHT, row_badge};
use crate::model::mailbox::{
    MailboxRow, RowStatus, SETTLED_NEXT_PAGE, needs_fast_tick, row_status, settled_limit,
    shelf_view, status_text,
};
use crate::theme::theme;
use crate::views::shell::PerryApp;
use crate::widgets::{chevron, icon};
use gpui::{AnyElement, Context, FontWeight, IntoElement, SharedString, div, prelude::*, px};
use perry_client_core::MailboxGroup;

impl PerryApp {
    /// The list area and the shelves.
    pub(super) fn render_mailbox(
        &self,
        searching: bool,
        no_servers: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = theme(cx).clone();
        if no_servers {
            return div().into_any_element();
        }
        let now = self.now_ms(cx);
        let mailbox = self.current_mailbox(cx);
        self.sidebar.fast_tick.set(needs_fast_tick(&mailbox));
        let mut list = div()
            .id("sidebar-list")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.sidebar.list_scroll)
            .px_1()
            .flex()
            .flex_col()
            .gap_0p5();
        if searching {
            let rows = self.search_rows(cx);
            if rows.is_empty() {
                list = list.child(muted_text("No session matches.", &t));
            }
            for (i, row) in rows.iter().enumerate() {
                let lit = self.sidebar.highlight == Some(i);
                list = list.child(if row.state.group == MailboxGroup::Settled {
                    self.slim_row(("result", i), row, now, lit, cx)
                } else {
                    self.card_row(("result", i), row, now, lit, cx)
                });
            }
            return div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .child(list)
                .into_any_element();
        }
        if mailbox.is_empty() {
            list = list.child(muted_text(
                if self.sidebar.current.is_some() {
                    "No sessions yet."
                } else {
                    "No workspace."
                },
                &t,
            ));
        }
        for (i, row) in mailbox.active.iter().enumerate() {
            list = list.child(self.card_row(("active", i), row, now, false, cx));
        }
        let selected = self.selected;
        let working = shelf_view(&mailbox.working, self.sidebar.working_open, None, selected);
        let limit = settled_limit(self.sidebar.settled_more);
        let settled = shelf_view(
            &mailbox.settled,
            self.sidebar.settled_open,
            Some(limit),
            selected,
        );
        let mut shelves = div()
            .id("sidebar-shelves")
            .flex_none()
            .max_h(gpui::relative(0.55))
            .overflow_y_scroll()
            .px_1()
            .pb_1()
            .flex()
            .flex_col()
            .gap_0p5()
            .border_t_1()
            .border_color(t.border);
        shelves = shelves.child(self.shelf_header(
            MailboxGroup::Working,
            "Working",
            mailbox.working.len(),
            self.sidebar.working_open,
            cx,
        ));
        for (i, row) in working.rows.iter().enumerate() {
            shelves = shelves.child(self.card_row(("working", i), row, now, false, cx));
        }
        shelves = shelves.child(self.shelf_header(
            MailboxGroup::Settled,
            "Settled",
            mailbox.settled.len(),
            self.sidebar.settled_open,
            cx,
        ));
        for (i, row) in settled.rows.iter().enumerate() {
            shelves = shelves.child(self.slim_row(("settled", i), row, now, false, cx));
        }
        if settled.hidden > 0 {
            let more = settled.hidden.min(SETTLED_NEXT_PAGE);
            shelves = shelves.child(
                div()
                    .id("settled-more")
                    .h(px(SLIM_HEIGHT))
                    .px_2()
                    .flex()
                    .items_center()
                    .rounded_md()
                    .cursor_pointer()
                    .text_size(px(12.))
                    .text_color(t.muted)
                    .hover(|d| d.bg(t.hover))
                    .child(format!("Show {more} more"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.sidebar.settled_more += 1;
                        cx.notify();
                    })),
            );
        }
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(list)
            .child(shelves)
            .into_any_element()
    }

    fn shelf_header(
        &self,
        group: MailboxGroup,
        label: &'static str,
        count: usize,
        open: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = theme(cx).clone();
        div()
            .debug_selector(move || format!("shelf-{label}"))
            .id(label)
            .h(px(SHELF_HEADER_HEIGHT))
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
            .child(div().font_weight(FontWeight::MEDIUM).child(label))
            .child(div().text_color(t.muted).child(count.to_string()))
            .on_click(cx.listener(move |this, _, _, cx| this.set_shelf_open(group, !open, cx)))
            .into_any_element()
    }

    /// A card row (78 px): Active and Working.
    fn card_row(
        &self,
        id: (&'static str, usize),
        row: &MailboxRow,
        now: i64,
        highlighted: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = theme(cx).clone();
        let key = row.key;
        let status = row_status(row, now);
        let status_color = match status {
            RowStatus::Working(_) => t.info,
            RowStatus::NeedsInput => t.warn,
            RowStatus::Failed => t.error,
            RowStatus::Done => t.ok,
            RowStatus::Time(_) => t.muted,
        };
        let group: SharedString = format!("{}-{}", id.0, id.1).into();
        let selected = self.selected == Some(key);
        // The button sits over the status text. Both stay in the layout: a hover must not change
        // `display`, because GPUI reads the hover state in prepaint and again in paint, and a
        // child that is skipped in prepaint but drawn in paint panics.
        let touch = crate::host::touch_device(cx);
        let narrow = self.narrow_layout();
        let settle = action_button(
            ("settle", id.1),
            "Settle",
            format!("settle-{}-{}", id.0, id.1),
            &t,
        )
        .on_click(cx.listener(move |this, _, window, cx| {
            cx.stop_propagation();
            this.set_settled(key, true, window, cx);
        }));
        let mut meta = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .text_size(px(12.))
            .text_color(t.muted);
        if let Some(branch) = &row.branch {
            meta = meta.child(
                div()
                    .min_w_0()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .child(icon("git-branch", t.muted).size(px(12.)))
                    .child(
                        div()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(branch.clone()),
                    ),
            );
        }
        // The children of the session: delegates and side chats (the server count).
        if row.children > 0 {
            meta = meta.child(
                div()
                    .flex_none()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .child(icon("git-fork", t.muted).size(px(12.)))
                    .child(row.children.to_string()),
            );
        }
        if row.scheduled {
            meta = meta.child(icon("clock", t.muted).size(px(12.)));
        }
        if let Some(model) = &row.model {
            meta = meta.child(
                div()
                    .ml_auto()
                    .min_w_0()
                    .max_w(px(100.))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .child(model.clone()),
            );
        }
        let row = div()
            .debug_selector({
                let name = format!("row-{}-{}", id.0, id.1);
                move || name.clone()
            })
            .id(id)
            .group(group.clone())
            .relative()
            .h(px(CARD_HEIGHT))
            .flex_none()
            .px(px(12.))
            .py(px(8.))
            .rounded(px(6.))
            .cursor_pointer()
            .flex()
            .flex_col()
            .justify_between()
            .when(selected, |d| d.bg(t.selected))
            .when(self.is_row_selected(key), |d| d.bg(t.active))
            .when(highlighted, |d| d.bg(t.active))
            .hover(|d| d.bg(t.hover))
            .child(
                div()
                    .h(px(24.))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .when(self.in_select_mode(), |d| {
                        d.child(checkbox(self.is_row_selected(key), &t))
                    })
                    .child(row_badge(row, false, &t))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_size(px(12.))
                            .text_color(t.secondary)
                            .child(row.project.clone()),
                    )
                    .child(action_slot(
                        group,
                        touch,
                        narrow,
                        div()
                            .text_size(px(12.))
                            .text_color(status_color)
                            .child(status_text(&status)),
                        settle,
                    )),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .child(
                        div()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_size(px(14.))
                            .font_weight(FontWeight::MEDIUM)
                            .child(row.title.clone()),
                    )
                    .when(row.private, |d| d.child(super::tree::private_lock(&t))),
            )
            .child(meta)
            .on_click(cx.listener(move |this, e: &gpui::ClickEvent, window, cx| {
                this.row_clicked(key, e, window, cx)
            }));
        self.with_thread_menu(row, key, cx)
    }

    /// A slim row (36 px): Settled.
    fn slim_row(
        &self,
        id: (&'static str, usize),
        row: &MailboxRow,
        now: i64,
        highlighted: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = theme(cx).clone();
        let key = row.key;
        let group: SharedString = format!("{}-{}", id.0, id.1).into();
        let selected = self.selected == Some(key);
        let time = crate::model::mailbox::relative_time(now, row.state.sort_ms);
        let touch = crate::host::touch_device(cx);
        let narrow = self.narrow_layout();
        let row = div()
            .debug_selector({
                let name = format!("row-{}-{}", id.0, id.1);
                move || name.clone()
            })
            .id(id)
            .group(group.clone())
            .relative()
            .h(px(SLIM_HEIGHT))
            .flex_none()
            .px(px(12.))
            .rounded(px(6.))
            .cursor_pointer()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .text_color(t.secondary)
            .when(selected, |d| d.bg(t.selected))
            .when(self.is_row_selected(key), |d| d.bg(t.active))
            .when(highlighted, |d| d.bg(t.active))
            .hover(|d| d.bg(t.hover))
            .when(self.in_select_mode(), |d| {
                d.child(checkbox(self.is_row_selected(key), &t))
            })
            .child(row_badge(row, true, &t))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_size(px(13.))
                    .child(row.title.clone()),
            )
            .when(row.private, |d| d.child(super::tree::private_lock(&t)))
            .child(action_slot(
                group,
                touch,
                narrow,
                div().text_size(px(12.)).text_color(t.muted).child(time),
                action_button(
                    ("unsettle", id.1),
                    "Unsettle",
                    format!("unsettle-{}-{}", id.0, id.1),
                    &t,
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.set_settled(key, false, window, cx);
                })),
            ))
            .on_click(cx.listener(move |this, e: &gpui::ClickEvent, window, cx| {
                this.row_clicked(key, e, window, cx)
            }));
        self.with_thread_menu(row, key, cx)
    }
}

/// The size of the slot at the top right of a row. The age or status text and the button
/// share it, so the button sits exactly at the place of the text and never leaves its row.
const SLOT_HEIGHT: f32 = 20.;

/// The "Settle" or "Unsettle" button. It fills the slot (`action_slot`).
pub(super) fn action_button(
    id: impl Into<gpui::ElementId>,
    label: &'static str,
    selector: String,
    t: &crate::theme::Theme,
) -> gpui::Stateful<gpui::Div> {
    div()
        .debug_selector(move || selector.clone())
        .id(id)
        .absolute()
        .top_0()
        .right_0()
        .h_full()
        .px_2()
        .flex()
        .items_center()
        .rounded_md()
        .border_1()
        .border_color(t.border)
        .bg(t.card)
        .text_size(px(11.))
        .text_color(t.secondary)
        .hover(|d| d.bg(t.hover))
        .child(label)
}

/// The slot at the top right of a row. It holds the status text. On hover (always on a touch
/// device) the button replaces the text. Both stay in the layout: a hover must not change
/// `display`, because GPUI reads the hover state in prepaint and again in paint, and a child
/// that is skipped in prepaint but drawn in paint panics.
pub(super) fn action_slot(
    group: SharedString,
    touch: bool,
    narrow: bool,
    text: gpui::Div,
    button: gpui::Stateful<gpui::Div>,
) -> gpui::Div {
    // The narrow layout (a phone) has no button on the row: the long-press menu settles and
    // unsettles. The text stays in the slot.
    if narrow {
        return div()
            .relative()
            .flex_none()
            .h(px(SLOT_HEIGHT))
            .flex()
            .items_center()
            .child(text);
    }
    let button = if touch {
        button
    } else {
        button
            .invisible()
            .group_hover(group.clone(), |s| s.visible())
    };
    let text = if touch {
        text.invisible()
    } else {
        text.group_hover(group, |s| s.invisible())
    };
    div()
        .relative()
        .flex_none()
        .h(px(SLOT_HEIGHT))
        .flex()
        .items_center()
        .child(text)
        .child(button)
}

fn muted_text(text: &'static str, t: &crate::theme::Theme) -> AnyElement {
    div()
        .p_3()
        .text_size(px(12.))
        .text_color(t.muted)
        .child(text)
        .into_any_element()
}
