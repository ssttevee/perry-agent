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
        .key_context("Modal")
        .on_action(|_: &crate::views::FocusNext, window, cx| move_focus(true, window, cx))
        .on_action(|_: &crate::views::FocusPrev, window, cx| move_focus(false, window, cx))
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

/// Move the focus to the next or the previous field. The focus stays in the dialog: at the
/// first and the last field, the key does nothing.
fn move_focus(forward: bool, window: &mut gpui::Window, cx: &mut App) {
    let before = window.focused(cx);
    if forward {
        window.focus_next(cx);
    } else {
        window.focus_prev(cx);
    }
    let inside = window.context_stack().iter().any(|c| c.contains("Modal"));
    if !inside && let Some(handle) = before {
        window.focus(&handle, cx);
    }
}
