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
    /// The user wants the "Add server" dialog (the shell owns it).
    AddServer,
    /// Open other settings, for example the global config of a server.
    OpenSettings(super::SettingsTarget, Option<super::Section>),
    /// The user wants the "New workspace" dialog for a server (the shell owns it).
    NewWorkspace(ServerId),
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

/// The title of a section (16 px, semibold). It goes over a card.
pub fn title(text: &str) -> Div {
    div()
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .text_size(px(16.))
        .child(text.to_owned())
}

pub fn muted(text: impl Into<SharedString>, cx: &App) -> Div {
    div()
        .text_size(px(12.))
        .text_color(theme(cx).muted)
        .child(text.into())
}

/// A bordered box (radius 12) for one item of a list or for a form. Its padding is the same as
/// the padding of a row (16 px by 12 px).
pub fn card(cx: &App) -> Div {
    let t = theme(cx);
    div()
        .px_4()
        .py_3()
        .rounded_xl()
        .border_1()
        .border_color(t.border)
        .bg(t.card)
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

/// The width in which a row has one column (design section 5).
pub const ROW_STACK_WIDTH: f32 = 512.;
/// The width of the settings navigation.
pub const NAV_WIDTH: f32 = 240.;
/// The maximum width of the content column.
pub const COLUMN_WIDTH: f32 = 896.;

/// The width that a section has in the window. The navigation takes its part in the wide layout.
/// The side padding of the column is already off.
pub fn content_width(window: &Window) -> f32 {
    let total = f32::from(window.viewport_size().width);
    let nav = if crate::views::shell::is_narrow(total) {
        0.
    } else {
        NAV_WIDTH
    };
    (total - nav).min(COLUMN_WIDTH) - 32.
}

/// `true` if the rows of a section have one column in this window.
pub fn rows_stack(window: &Window) -> bool {
    content_width(window) < ROW_STACK_WIDTH
}

/// A section: a 16 px semibold title over a card. The rows get a 1 px divider between them.
pub fn section_card(title_text: &str, rows: Vec<AnyElement>, cx: &App) -> Div {
    div()
        .flex()
        .flex_col()
        .gap_2()
        .child(title(title_text))
        .child(rows_card(rows, cx))
}

/// A card with no title, for the main list of a page. The pane header already names the page.
/// The rows get a 1 px divider between them.
pub fn rows_card(rows: Vec<AnyElement>, cx: &App) -> Div {
    let t = theme(cx);
    let mut card = div()
        .flex()
        .flex_col()
        .rounded_xl()
        .border_1()
        .border_color(t.border)
        .bg(t.card)
        .overflow_hidden();
    for (i, row) in rows.into_iter().enumerate() {
        card = card.child(
            div()
                .when(i > 0, |d| d.border_t_1().border_color(t.border))
                .child(row),
        );
    }
    card
}

/// A row of a section card: the label (14 px, medium) and a description (12 px, muted) at the
/// left, the control at the right. With `stack` the control goes below the label.
pub fn settings_row(
    label: impl IntoElement,
    description: Option<AnyElement>,
    control: impl IntoElement,
    stack: bool,
) -> Div {
    let text = div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap_1()
        .child(
            div()
                .text_size(px(14.))
                .font_weight(gpui::FontWeight::MEDIUM)
                .child(label),
        )
        .children(description);
    let control = div().flex_none().max_w_full().child(control);
    div()
        .px_4()
        .py_3()
        .flex()
        .gap(px(32.))
        .when(stack, |d| d.flex_col().gap_2())
        .when(!stack, |d| d.flex_row().items_center())
        .child(text)
        .child(control)
}
