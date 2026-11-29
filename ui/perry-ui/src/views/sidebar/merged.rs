//! The merged views of the sidebar: the Active and the Recent list.

use super::status_color;
use crate::model::merged::MergedRow;
use crate::theme::theme;
use crate::views::router::MainView;
use crate::views::shell::PerryApp;
use gpui::{AnyElement, Context, IntoElement, div, prelude::*, px};

impl PerryApp {
    pub(super) fn render_merged(
        &self,
        rows: Vec<MergedRow>,
        empty: &str,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let t = theme(cx).clone();
        if rows.is_empty() {
            return vec![
                div()
                    .p_3()
                    .text_color(t.muted)
                    .child(empty.to_owned())
                    .into_any_element(),
            ];
        }
        rows.into_iter()
            .enumerate()
            .map(|(i, row)| {
                let key = row.key;
                let selected = Some(key) == self.selected;
                div()
                    .id(("merged", i))
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .cursor_pointer()
                    .flex()
                    .flex_col()
                    .when(selected, |d| d.bg(t.accent_bg))
                    .hover(|d| d.bg(t.hover))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_1()
                            .child(
                                div()
                                    .size(px(7.))
                                    .flex_none()
                                    .rounded_full()
                                    .bg(status_color(row.status, cx)),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .child(row.title),
                            ),
                    )
                    .child(
                        div()
                            .pl(px(12.))
                            .text_size(px(11.))
                            .text_color(t.muted)
                            .child(row.context),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.navigate(MainView::Session(key), window, cx)
                    }))
                    .into_any_element()
            })
            .collect()
    }
}
