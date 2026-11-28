//! Buttons and chips.

use crate::theme::theme;
use gpui::{App, Div, ElementId, SharedString, Stateful, div, prelude::*, px};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Primary,
    Plain,
    Danger,
}

/// A button. Add `.on_click(...)` to it.
pub fn button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    kind: Kind,
    cx: &App,
) -> Stateful<Div> {
    let t = theme(cx);
    let (bg, fg, hover) = match kind {
        Kind::Primary => (t.accent, t.on_accent, t.accent),
        Kind::Plain => (t.accent_bg, t.text, t.hover),
        Kind::Danger => (t.raised, t.error, t.hover),
    };
    let border = if kind == Kind::Danger { t.error } else { bg };
    div()
        .id(id)
        .px(px(10.))
        .py(px(4.))
        .rounded_md()
        .border_1()
        .border_color(border)
        .bg(bg)
        .text_color(fg)
        .text_size(px(13.))
        .cursor_pointer()
        .hover(move |d| d.bg(hover).opacity(0.85))
        .child(label.into())
}
