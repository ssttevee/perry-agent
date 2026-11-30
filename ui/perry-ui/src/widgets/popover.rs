//! A floating panel above its anchor (WI-075, design-v5 section 8).
//!
//! The prompt box uses it for the selectors: they float over the transcript and do not push it
//! up. How to use it:
//!
//! 1. Put the panel as a child of the element that it floats above. The parent must be
//!    positioned (`relative`). [`above`] places the panel over the top edge of the parent.
//! 2. Draw [`backdrop`] as a child of the view root, before the content. A click outside the
//!    panel goes to the backdrop, which closes the panel.
//! 3. Give the panel a focus handle ([`above`] tracks it). Close the panel when the focus leaves
//!    the handle (`Context::on_focus_out`).
//!
//! The panel is painted last (`deferred`), it has an opaque background and it blocks the mouse
//! events of the elements below it.

use crate::theme::Theme;
use gpui::{
    AnyElement, App, FocusHandle, InteractiveElement as _, IntoElement, MouseButton,
    ParentElement as _, Styled as _, Window, deferred, div, px, relative,
};

/// The space between the panel and the parent.
pub const GAP: f32 = 6.;

/// The tallest panel, as a part of the window height.
const MAX_HEIGHT_SHARE: f32 = 0.6;

/// The height limit of a panel in `window`: 60 percent of the height, and no more than
/// `limit`. A panel with a scroll area uses the rest.
pub fn max_height(window: &Window, limit: f32) -> f32 {
    (f32::from(window.viewport_size().height) * MAX_HEIGHT_SHARE).clamp(120., limit)
}

/// A panel over the top edge of the parent, aligned with its left edge. `width` is the width
/// that the panel wants. It never gets wider than the parent. `selector` names it in tests.
pub fn above(
    selector: &'static str,
    focus: &FocusHandle,
    width: f32,
    content: impl IntoElement,
    t: &Theme,
) -> AnyElement {
    deferred(
        div()
            .absolute()
            .left_0()
            .bottom(relative(1.))
            .pb(px(GAP))
            .w(px(width))
            .max_w_full()
            .child(
                div()
                    .debug_selector(move || selector.to_owned())
                    .track_focus(focus)
                    .w_full()
                    .rounded_lg()
                    .border_1()
                    .border_color(t.border)
                    .bg(t.card)
                    .shadow_lg()
                    .occlude()
                    .child(content),
            ),
    )
    .with_priority(1)
    .into_any_element()
}

/// A transparent layer over the whole parent. A mouse down on it calls `close`. Draw it below
/// the panel: the panel is deferred, so it is always above.
pub fn backdrop(
    selector: &'static str,
    close: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    let close = std::rc::Rc::new(close);
    let on_right = close.clone();
    div()
        .debug_selector(move || selector.to_owned())
        .absolute()
        .inset_0()
        .occlude()
        .on_mouse_down(MouseButton::Left, move |_, window, cx| close(window, cx))
        .on_mouse_down(MouseButton::Right, move |_, window, cx| {
            on_right(window, cx)
        })
        .into_any_element()
}
