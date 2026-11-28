//! A modal card over the whole parent.

use crate::theme::theme;
use gpui::{
    AnyElement, App, Div, FontWeight, IntoElement, ParentElement, Styled, div, prelude::*, px,
};

/// A centered card with a title over a dimmed layer. The layer blocks the mouse for the
/// views below it.
pub fn modal(title: &str, body: impl IntoElement, cx: &App) -> AnyElement {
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
                .font_weight(FontWeight::SEMIBOLD)
                .text_size(px(16.))
                .child(title.to_owned()),
        )
        .child(body);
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
