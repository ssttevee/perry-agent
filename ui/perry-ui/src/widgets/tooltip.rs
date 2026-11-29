//! A small tooltip. A mouse hover or a long touch shows it.

use crate::theme::theme;
use gpui::{
    AnyView, App, AppContext as _, IntoElement, Render, SharedString, Window, div, prelude::*, px,
};

struct Tip(SharedString);

impl Render for Tip {
    fn render(&mut self, _: &mut Window, cx: &mut gpui::Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        div()
            .max_w(px(280.))
            .px_2()
            .py_1()
            .rounded_md()
            .border_1()
            .border_color(t.border)
            .bg(t.card)
            .text_color(t.text)
            .text_size(px(12.))
            .child(self.0.clone())
    }
}

/// The builder for `.tooltip(..)` of a stateful element.
pub fn tip(text: impl Into<SharedString>) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    let text: SharedString = text.into();
    move |_, cx| cx.new(|_| Tip(text.clone())).into()
}
