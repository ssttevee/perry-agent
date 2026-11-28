//! A modal card over the whole parent.

use crate::theme::theme;
use gpui::{
    AnyElement, App, Div, FontWeight, IntoElement, ParentElement, Styled, div, prelude::*, px,
};

/// A centered card with a title over a dimmed layer. The layer blocks the mouse for the
/// views below it. The card is never taller than the parent. The body scrolls when it is
/// too tall. The footer (the action buttons) stays visible below the body.
pub fn modal_with_footer(
    title: &str,
    body: impl IntoElement,
    footer: impl IntoElement,
    cx: &App,
) -> AnyElement {
    let t = theme(cx);
    let card: Div = div()
        .w(px(520.))
        .max_w_full()
        .max_h_full()
        .overflow_hidden()
        .p_4()
        .flex()
        .flex_col()
        .gap_3()
        .rounded_lg()
        .border_1()
        .border_color(t.border)
        .bg(t.bg)
        .shadow_lg()
        .child(
            div()
                .flex_none()
                .max_h(px(72.))
                .overflow_hidden()
                .font_weight(FontWeight::SEMIBOLD)
                .text_size(px(16.))
                .child(title.to_owned()),
        )
        .child(
            div()
                .id("modal-body")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .child(body),
        )
        .child(
            div()
                .flex_none()
                .debug_selector(|| "modal-footer".to_owned())
                .child(footer),
        );
    div()
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .p_4()
        .flex()
        .items_center()
        .justify_center()
        .bg(t.overlay)
        .occlude()
        .child(card)
        .into_any_element()
}
