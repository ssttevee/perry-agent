//! Dialogs: add a server, new session, rename and model.

use crate::model::forms::{
    ProjectChoice, build_session_request, default_server_name, normalize_server_url,
};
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
use perry_protocol::SessionMode;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DialogEvent {
    Close,
    /// The user confirmed a `ConfirmDialog`.
    Confirmed,
    ServerAdded(ServerId),
    SessionCreated(SessionKey),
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

// ---- new session ----

pub struct NewSessionDialog {
    store: ClientStore,
    choices: Vec<ProjectChoice>,
    selected: usize,
    mode: SessionMode,
    base: Entity<TextInput>,
    title: Entity<TextInput>,
    model: Entity<TextInput>,
    prompt: Entity<TextInput>,
    error: Option<String>,
    /// The project that needs a first commit. Set after a `base_not_commit` error.
    repair: Option<usize>,
    /// A hint after a successful repair.
    notice: Option<String>,
    busy: bool,
    _subs: Vec<Subscription>,
}

impl EventEmitter<DialogEvent> for NewSessionDialog {}

/// The hint that the dialog shows with the `base_not_commit` error.
const FIRST_COMMIT_HINT: &str = "The project has no commit yet, so a worktree has no base. \
     Make an empty first commit, or choose \"Main checkout\".";

impl NewSessionDialog {
    pub fn new(
        store: ClientStore,
        choices: Vec<ProjectChoice>,
        selected: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let base =
            cx.new(|cx| TextInput::single_line("Base branch (default: project default)", cx));
        let title = cx.new(|cx| TextInput::single_line("Title (optional)", cx));
        let model = cx.new(|cx| TextInput::single_line("Model ID (optional)", cx));
        let prompt = cx.new(|cx| TextInput::multiline("First prompt (optional)", 4, cx));
        focus_input(&title, window, cx);
        let subs = vec![
            cx.subscribe_in(&title, window, |this, _, _: &Submitted, _, cx| {
                this.submit(cx)
            }),
            cx.subscribe_in(&base, window, |this, _, _: &Submitted, _, cx| {
                this.submit(cx)
            }),
            cx.subscribe_in(&model, window, |this, _, _: &Submitted, _, cx| {
                this.submit(cx)
            }),
        ];
        Self {
            store,
            selected: selected.min(choices.len().saturating_sub(1)),
            choices,
            mode: SessionMode::Worktree,
            base,
            title,
            model,
            prompt,
            error: None,
            repair: None,
            notice: None,
            busy: false,
            _subs: subs,
        }
    }

    /// Choose a project. The dialog ignores the choice during a request, because the
    /// answer of the request belongs to the project that the user submitted.
    fn select(&mut self, index: usize) {
        if self.busy || self.selected == index {
            return;
        }
        self.clear_repair();
        self.selected = index;
    }

    fn set_mode(&mut self, mode: SessionMode) {
        if self.busy {
            return;
        }
        self.mode = mode;
        self.clear_repair();
    }

    /// Forget the repair offer. It belongs to one project and to the worktree mode.
    fn clear_repair(&mut self) {
        self.repair = None;
        self.notice = None;
    }

    /// Make the empty first commit of the project that failed, then let the user retry.
    fn make_first_commit(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let Some(index) = self.repair else { return };
        let Some(choice) = self.choices.get(index).cloned() else {
            return;
        };
        self.busy = true;
        self.error = None;
        self.notice = None;
        let store = self.store.clone();
        cx.spawn(async move |this, cx| {
            let result = store.initial_commit(choice.server, choice.project.id).await;
            let _ = this.update(cx, |this, cx| {
                this.busy = false;
                match result {
                    Ok(true) => {
                        this.repair = None;
                        this.notice =
                            Some("The project has a first commit. Create the session now.".into());
                    }
                    Ok(false) => {
                        this.repair = None;
                        this.error = Some(
                            "The project already has a commit. Check the base branch.".to_owned(),
                        );
                    }
                    Err(e) => this.error = Some(format!("Cannot make the first commit: {e}")),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn submit(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let Some(choice) = self.choices.get(self.selected).cloned() else {
            self.error = Some("There is no project. Create a project first.".to_owned());
            cx.notify();
            return;
        };
        let request = build_session_request(
            self.mode,
            self.base.read(cx).text(),
            self.title.read(cx).text(),
            self.model.read(cx).text(),
            self.prompt.read(cx).text(),
        );
        self.busy = true;
        self.error = None;
        self.notice = None;
        let selected = self.selected;
        let store = self.store.clone();
        cx.spawn(async move |this, cx| {
            let result = store
                .create_session(choice.server, choice.project.id, request)
                .await;
            let _ = this.update(cx, |this, cx| {
                this.busy = false;
                match result {
                    Ok(s) => cx.emit(DialogEvent::SessionCreated(SessionKey::new(
                        choice.server,
                        s.id,
                    ))),
                    Err(perry_client_core::Error::Api { code, message, .. })
                        if code == "base_not_commit" =>
                    {
                        this.repair = Some(selected);
                        this.error = Some(format!(
                            "Cannot create the session: {message}. {FIRST_COMMIT_HINT}"
                        ));
                    }
                    Err(e) => this.error = Some(format!("Cannot create the session: {e}")),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}

impl Render for NewSessionDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx).clone();
        let mut list = div()
            .id("choices")
            .max_h(px(140.))
            .overflow_y_scroll()
            .border_1()
            .border_color(t.border)
            .rounded_md()
            .flex()
            .flex_col();
        if self.choices.is_empty() {
            list = list.child(div().p_2().text_color(t.muted).child("No projects yet."));
        }
        for (i, c) in self.choices.iter().enumerate() {
            let on = i == self.selected;
            list = list.child(
                div()
                    .id(("choice", i))
                    .px_2()
                    .py_1()
                    .cursor_pointer()
                    .when(on, |d| d.bg(t.accent_bg))
                    .hover(|d| d.bg(t.hover))
                    .child(c.label.clone())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.select(i);
                        cx.notify();
                    })),
            );
        }
        let mode_button =
            |id: &'static str, label: &'static str, mode: SessionMode, cx: &mut Context<Self>| {
                button(
                    id,
                    label,
                    if self.mode == mode {
                        Kind::Primary
                    } else {
                        Kind::Plain
                    },
                    cx,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.set_mode(mode);
                    cx.notify();
                }))
            };
        let worktree = self.mode == SessionMode::Worktree;
        let body = div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(t.muted)
                    .child("Project"),
            )
            .child(list)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap_2()
                    .items_center()
                    .child(mode_button("wt", "New worktree", SessionMode::Worktree, cx))
                    .child(mode_button(
                        "co",
                        "Main checkout",
                        SessionMode::Checkout,
                        cx,
                    )),
            )
            .when(worktree, |d| d.child(field("Base branch", &self.base, cx)))
            .child(field("Title", &self.title, cx))
            .child(field("Model", &self.model, cx))
            .child(field("First prompt", &self.prompt, cx))
            .children(error_line(&self.error, cx))
            .children(self.notice.as_ref().map(|n| {
                div()
                    .text_color(t.muted)
                    .text_size(px(12.))
                    .child(n.clone())
            }))
            .when(self.repair.is_some() && worktree, |d| {
                d.child(
                    div().flex().flex_row().child(
                        button(
                            "first-commit",
                            if self.busy {
                                "Making first commit…"
                            } else {
                                "Make first commit"
                            },
                            Kind::Plain,
                            cx,
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.make_first_commit(cx))),
                    ),
                )
            });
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
                    "create",
                    if self.busy {
                        "Creating…"
                    } else {
                        "Create session"
                    },
                    Kind::Primary,
                    cx,
                )
                .on_click(cx.listener(|this, _, _, cx| this.submit(cx))),
            );
        modal_with_footer("New session", body, footer, cx)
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

#[cfg(test)]
impl NewSessionDialog {
    pub(crate) fn test_submit(&mut self, cx: &mut Context<Self>) {
        self.submit(cx);
    }
    pub(crate) fn test_make_first_commit(&mut self, cx: &mut Context<Self>) {
        self.make_first_commit(cx);
    }
    pub(crate) fn test_select(&mut self, index: usize) {
        self.select(index);
    }
    pub(crate) fn test_selected(&self) -> usize {
        self.selected
    }
    pub(crate) fn test_error(&self) -> Option<&str> {
        self.error.as_deref()
    }
    pub(crate) fn test_notice(&self) -> Option<&str> {
        self.notice.as_deref()
    }
    pub(crate) fn test_repair_offered(&self) -> bool {
        self.repair.is_some()
    }
    pub(crate) fn test_busy(&self) -> bool {
        self.busy
    }
}
