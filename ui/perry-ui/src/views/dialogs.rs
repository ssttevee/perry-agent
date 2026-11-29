//! Dialogs: add a server, rename and model.

use crate::model::forms::{default_server_name, normalize_server_url};
use crate::model::prompt::THINKING_LEVELS;
use crate::model::snapshot::session_title;
use crate::theme::theme;
use crate::views::modal::modal_with_footer;
use crate::widgets::input::focus_input;
use crate::widgets::{Kind, Submitted, TextInput, button};
use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, EventEmitter, IntoElement, Render,
    Subscription, Window, div, prelude::*, px,
};
use perry_client_core::{ClientStore, ServerId, SessionKey};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DialogEvent {
    Close,
    /// The user confirmed a `ConfirmDialog`.
    Confirmed,
    ServerAdded(ServerId),
}

pub(crate) fn error_line(error: &Option<String>, cx: &App) -> Option<AnyElement> {
    error.as_ref().map(|e| {
        div()
            .text_color(theme(cx).error)
            .text_size(px(12.))
            .child(e.clone())
            .into_any_element()
    })
}

pub(crate) fn field(label: &str, input: &Entity<TextInput>, cx: &App) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .gap_1()
        .child(
            div()
                .text_size(px(12.))
                .text_color(theme(cx).muted)
                .child(label.to_owned()),
        )
        .child(input.clone())
        .into_any_element()
}

// ---- confirm ----

/// A question with a confirm button. It sends `Confirmed` or `Close`.
pub struct ConfirmDialog {
    title: String,
    message: String,
    confirm_label: String,
}

impl EventEmitter<DialogEvent> for ConfirmDialog {}

impl ConfirmDialog {
    pub fn new(title: &str, message: &str, confirm_label: &str) -> Self {
        Self {
            title: title.to_owned(),
            message: message.to_owned(),
            confirm_label: confirm_label.to_owned(),
        }
    }
}

impl Render for ConfirmDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = div().flex().flex_col().gap_3().child(self.message.clone());
        let footer = div()
            .flex()
            .flex_row()
            .gap_2()
            .justify_end()
            .child(
                button("confirm-cancel", "Keep editing", Kind::Plain, cx)
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(DialogEvent::Close))),
            )
            .child(
                button("confirm-ok", self.confirm_label.clone(), Kind::Danger, cx)
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(DialogEvent::Confirmed))),
            );
        modal_with_footer(&self.title, body, footer, cx)
    }
}

// ---- add a server ----

pub struct AddServerDialog {
    store: ClientStore,
    name: Entity<TextInput>,
    url: Entity<TextInput>,
    error: Option<String>,
    busy: bool,
    _subs: Vec<Subscription>,
}

impl EventEmitter<DialogEvent> for AddServerDialog {}

impl AddServerDialog {
    pub fn new(store: ClientStore, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let name = cx.new(|cx| TextInput::single_line("Name, for example Work", cx));
        let url = cx.new(|cx| TextInput::single_line("https://perry.example.org", cx));
        focus_input(&url, window, cx);
        let subs = vec![
            cx.subscribe_in(&name, window, |this, _, _: &Submitted, _, cx| {
                this.submit(cx)
            }),
            cx.subscribe_in(&url, window, |this, _, _: &Submitted, _, cx| {
                this.submit(cx)
            }),
        ];
        Self {
            store,
            name,
            url,
            error: None,
            busy: false,
            _subs: subs,
        }
    }

    /// Which field has the focus, for tests: "name", "url" or "other".
    #[cfg(test)]
    pub(crate) fn focused_field(&self, window: &Window, cx: &App) -> &'static str {
        if self.name.read(cx).focus_handle.is_focused(window) {
            "name"
        } else if self.url.read(cx).focus_handle.is_focused(window) {
            "url"
        } else {
            "other"
        }
    }

    fn submit(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let url = match normalize_server_url(self.url.read(cx).text()) {
            Ok(u) => u,
            Err(e) => {
                self.error = Some(e.to_owned());
                cx.notify();
                return;
            }
        };
        let name = self.name.read(cx).text().trim().to_owned();
        let name = if name.is_empty() {
            default_server_name(&url)
        } else {
            name
        };
        self.busy = true;
        self.error = None;
        let store = self.store.clone();
        cx.spawn(async move |this, cx| {
            let result = store.add_server(&name, &url, None).await;
            let _ = this.update(cx, |this, cx| {
                this.busy = false;
                match result {
                    Ok(id) => cx.emit(DialogEvent::ServerAdded(id)),
                    Err(e) => this.error = Some(format!("Cannot add the server: {e}")),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}

impl Render for AddServerDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = div()
            .flex()
            .flex_col()
            .gap_3()
            .child(field("Server URL", &self.url, cx))
            .child(field("Name (optional)", &self.name, cx))
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(theme(cx).muted)
                    .child("The app opens your browser to sign in."),
            )
            .children(error_line(&self.error, cx));
        let footer = div()
            .flex()
            .flex_row()
            .gap_2()
            .justify_end()
            .child(
                button("cancel", "Cancel", Kind::Plain, cx)
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(DialogEvent::Close))),
            )
            .child(
                button(
                    "add",
                    if self.busy {
                        "Adding…"
                    } else {
                        "Add and sign in"
                    },
                    Kind::Primary,
                    cx,
                )
                .on_click(cx.listener(|this, _, _, cx| this.submit(cx))),
            );
        modal_with_footer("Add a server", body, footer, cx)
    }
}

// ---- rename ----

pub struct RenameDialog {
    store: ClientStore,
    key: SessionKey,
    title: Entity<TextInput>,
    error: Option<String>,
    busy: bool,
    _subs: Vec<Subscription>,
}

impl EventEmitter<DialogEvent> for RenameDialog {}

impl RenameDialog {
    pub fn new(
        store: ClientStore,
        key: SessionKey,
        current: &perry_protocol::Session,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let title = cx.new(|cx| TextInput::single_line("Title", cx));
        let text = session_title(current);
        title.update(cx, |t, cx| t.set_text(&text, window, cx));
        focus_input(&title, window, cx);
        let subs = vec![
            cx.subscribe_in(&title, window, |this, _, _: &Submitted, _, cx| {
                this.submit(cx)
            }),
        ];
        Self {
            store,
            key,
            title,
            error: None,
            busy: false,
            _subs: subs,
        }
    }

    fn submit(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.busy = true;
        let title = self.title.read(cx).text().trim().to_owned();
        let store = self.store.clone();
        let key = self.key;
        cx.spawn(async move |this, cx| {
            let result = store.rename_session(key, &title).await;
            let _ = this.update(cx, |this, cx| {
                this.busy = false;
                match result {
                    Ok(_) => cx.emit(DialogEvent::Close),
                    Err(e) => this.error = Some(format!("Cannot rename the session: {e}")),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}

impl Render for RenameDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = div()
            .flex()
            .flex_col()
            .gap_3()
            .child(field("Title", &self.title, cx))
            .children(error_line(&self.error, cx));
        let footer = div()
            .flex()
            .flex_row()
            .gap_2()
            .justify_end()
            .child(
                button("cancel", "Cancel", Kind::Plain, cx)
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(DialogEvent::Close))),
            )
            .child(
                button("save", "Save", Kind::Primary, cx)
                    .on_click(cx.listener(|this, _, _, cx| this.submit(cx))),
            );
        modal_with_footer("Rename session", body, footer, cx)
    }
}

// ---- model ----

pub struct ModelDialog {
    store: ClientStore,
    key: SessionKey,
    provider: Entity<TextInput>,
    model: Entity<TextInput>,
    thinking: Option<&'static str>,
    error: Option<String>,
    busy: bool,
    _subs: Vec<Subscription>,
}

impl EventEmitter<DialogEvent> for ModelDialog {}

impl ModelDialog {
    pub fn new(
        store: ClientStore,
        key: SessionKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let provider = cx.new(|cx| TextInput::single_line("Provider, for example anthropic", cx));
        let model = cx.new(|cx| TextInput::single_line("Model ID", cx));
        focus_input(&provider, window, cx);
        let subs = vec![
            cx.subscribe_in(&provider, window, |this, _, _: &Submitted, _, cx| {
                this.submit(cx)
            }),
            cx.subscribe_in(&model, window, |this, _, _: &Submitted, _, cx| {
                this.submit(cx)
            }),
        ];
        Self {
            store,
            key,
            provider,
            model,
            thinking: None,
            error: None,
            busy: false,
            _subs: subs,
        }
    }

    fn submit(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let provider = self.provider.read(cx).text().trim().to_owned();
        let model = self.model.read(cx).text().trim().to_owned();
        if provider.is_empty() || model.is_empty() {
            self.error = Some("Give a provider and a model ID.".to_owned());
            cx.notify();
            return;
        }
        self.busy = true;
        self.error = None;
        let thinking = self.thinking.map(str::to_owned);
        let store = self.store.clone();
        let key = self.key;
        cx.spawn(async move |this, cx| {
            let result = store.set_model(key, &provider, &model, thinking).await;
            let _ = this.update(cx, |this, cx| {
                this.busy = false;
                match result {
                    Ok(_) => cx.emit(DialogEvent::Close),
                    Err(e) => this.error = Some(format!("Cannot set the model: {e}")),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}

impl Render for ModelDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut levels = div().flex().flex_row().flex_wrap().gap_1();
        levels = levels.child(
            button(
                "think-default",
                "default",
                if self.thinking.is_none() {
                    Kind::Primary
                } else {
                    Kind::Plain
                },
                cx,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.thinking = None;
                cx.notify();
            })),
        );
        for (i, level) in THINKING_LEVELS.iter().copied().enumerate() {
            levels = levels.child(
                button(
                    ("think", i),
                    level,
                    if self.thinking == Some(level) {
                        Kind::Primary
                    } else {
                        Kind::Plain
                    },
                    cx,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.thinking = Some(level);
                    cx.notify();
                })),
            );
        }
        let body = div()
            .flex()
            .flex_col()
            .gap_3()
            .child(field("Provider", &self.provider, cx))
            .child(field("Model ID", &self.model, cx))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(theme(cx).muted)
                            .child("Thinking level"),
                    )
                    .child(levels),
            )
            .children(error_line(&self.error, cx));
        let footer = div()
            .flex()
            .flex_row()
            .gap_2()
            .justify_end()
            .child(
                button("cancel", "Cancel", Kind::Plain, cx)
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(DialogEvent::Close))),
            )
            .child(
                button("apply", "Apply", Kind::Primary, cx)
                    .on_click(cx.listener(|this, _, _, cx| this.submit(cx))),
            );
        modal_with_footer("Model and thinking", body, footer, cx)
    }
}
