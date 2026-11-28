//! Pieces that the settings sections share.

use crate::theme::theme;
use crate::widgets::{Kind, button};
use gpui::{
    AnyElement, App, Context, Div, ElementId, IntoElement, SharedString, Stateful, Window, div,
    prelude::*, px,
};
use perry_client_core::{ClientStore, ServerId, SessionKey};
use std::future::Future;

/// Data that a section loads from the server.
pub enum Load<T> {
    Loading,
    Ready(T),
    Failed(String),
}

impl<T> Load<T> {
    pub fn ready(&self) -> Option<&T> {
        match self {
            Load::Ready(v) => Some(v),
            _ => None,
        }
    }
}

/// A message above the section: the result of an action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Flash {
    Info(String),
    /// A config write that the runner has not taken yet (`x-perry-sync: pending`).
    Warn(String),
    Error(String),
}

/// What a section tells the settings pane.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SectionEvent {
    Flash(Flash),
    OpenSession(SessionKey),
}

/// The server that a section talks to.
#[derive(Clone)]
pub struct Ctx {
    pub store: ClientStore,
    pub server: ServerId,
}

/// Poll a store future on the GPUI executor. Then call `done` on the view with the result.
pub fn spawn_op<V, T>(
    window: &mut Window,
    cx: &mut Context<V>,
    fut: impl Future<Output = perry_client_core::Result<T>> + 'static,
    done: impl FnOnce(&mut V, perry_client_core::Result<T>, &mut Window, &mut Context<V>) + 'static,
) where
    V: 'static,
    T: 'static,
{
    cx.spawn_in(window, async move |this, cx| {
        let result = fut.await;
        let _ = this.update_in(cx, |this, window, cx| done(this, result, window, cx));
    })
    .detach();
}

pub fn title(text: &str) -> Div {
    div()
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .text_size(px(15.))
        .child(text.to_owned())
}

pub fn muted(text: impl Into<SharedString>, cx: &App) -> Div {
    div()
        .text_size(px(12.))
        .text_color(theme(cx).muted)
        .child(text.into())
}

/// A bordered box for a row or a form.
pub fn card(cx: &App) -> Div {
    let t = theme(cx);
    div()
        .p_2()
        .rounded_md()
        .border_1()
        .border_color(t.border)
        .bg(t.raised)
        .flex()
        .flex_col()
        .gap_1()
}

/// A button that shows if an option is on.
pub fn choice(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    on: bool,
    cx: &App,
) -> Stateful<Div> {
    button(id, label, if on { Kind::Primary } else { Kind::Plain }, cx)
}

/// The state of a list that loads: a text while it loads or when it failed.
pub fn load_state<T>(load: &Load<T>, cx: &App) -> Option<AnyElement> {
    match load {
        Load::Loading => Some(muted("Loading…", cx).into_any_element()),
        Load::Failed(e) => Some(
            div()
                .text_size(px(12.))
                .text_color(theme(cx).error)
                .child(e.clone())
                .into_any_element(),
        ),
        Load::Ready(_) => None,
    }
}

/// A row of buttons that wraps.
pub fn button_row() -> Div {
    div().flex().flex_row().flex_wrap().gap_1().items_center()
}
