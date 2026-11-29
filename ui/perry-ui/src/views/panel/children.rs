//! The children tab (design-v3 section 6): the delegates and side chats of the open session,
//! running and finished, newest first. Each row has the kind icon, the title, the status, the
//! model and the age. A click opens the child in its own tab (`delegate:` or `chat:`).

use crate::model::children::{ChildKind, ChildRow, child_rows};
use crate::model::panel::PanelTab;
use crate::theme::theme;
use crate::views::shell::PerryApp;
use crate::widgets::icon;
use gpui::{AnyElement, Context, IntoElement, div, prelude::*, px};
use perry_client_core::SessionKey;
use perry_protocol::SessionStatus;

impl PerryApp {
    /// Open the children tab of the open session, and ask the server for the list.
    pub(crate) fn open_children_tab(&mut self, cx: &mut Context<Self>) {
        if !self.panel().is_open() {
            self.set_panel_open(true, cx);
        }
        if let Some(key) = self.panel_session(cx) {
            self.refresh_children(key, cx);
        }
        self.open_panel_tab(PanelTab::Children, cx);
    }

    /// Open a child in the tab of its kind.
    pub(crate) fn open_child_tab(
        &mut self,
        kind: ChildKind,
        child: SessionKey,
        cx: &mut Context<Self>,
    ) {
        match kind {
            ChildKind::Delegate => self.open_delegate_tab(child, cx),
            ChildKind::SideChat => self.open_chat_tab(child, cx),
        }
    }
}

pub(super) fn render(
    session: SessionKey,
    app: &PerryApp,
    cx: &mut Context<PerryApp>,
) -> AnyElement {
    let t = theme(cx).clone();
    let now = crate::host::now_ms(cx) as i64;
    let rows = child_rows(&app.model.read(cx).snapshot, session, now);
    let error = app.panel_ui.children_error.clone();
    if rows.is_empty() {
        let text = match &error {
            Some(e) => format!("Cannot load the children: {e}"),
            None => "No delegates or side chats yet.".to_owned(),
        };
        return div()
            .debug_selector(|| "children-empty".to_owned())
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .p_4()
            .text_center()
            .text_size(px(12.))
            .text_color(t.muted)
            .child(text)
            .into_any_element();
    }
    let mut list = div()
        .id("children-list")
        .debug_selector(|| "children-list".to_owned())
        .size_full()
        .overflow_y_scroll()
        .p_2()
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
        list = list.child(render_row(i, row, cx));
    }
    list.into_any_element()
}

fn render_row(i: usize, row: ChildRow, cx: &mut Context<PerryApp>) -> AnyElement {
    let t = theme(cx).clone();
    let (dot, status) = match row.status {
        SessionStatus::Running | SessionStatus::WaitingUi => (t.warn, "running"),
        SessionStatus::Error => (t.error, "error"),
        SessionStatus::Idle => (t.ok, "finished"),
        SessionStatus::Stopped => (t.muted, "stopped"),
    };
    let (kind, key) = (row.kind, row.key);
    div()
        .debug_selector(move || format!("child-row-{i}"))
        .id(("child-row", i))
        .flex_none()
        .px_2()
        .py_1p5()
        .flex()
        .flex_row()
        .items_center()
        .gap_2()
        .rounded_md()
        .cursor_pointer()
        .hover(|d| d.bg(t.hover))
        .on_click(cx.listener(move |this, _, _, cx| this.open_child_tab(kind, key, cx)))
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
                        .text_color(t.text)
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
                        .child(format!("{} · {}", kind.label(), row.model)),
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
