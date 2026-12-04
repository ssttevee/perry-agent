//! Dialogs: add a server, new workspace, rename and model.

use crate::model::forms::{default_server_name, normalize_server_url};
use crate::model::snapshot::session_title;
use crate::theme::theme;
use crate::views::modal::modal_with_footer;
use crate::widgets::input::Changed;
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
    /// The server made a workspace for the "New workspace" dialog.
    WorkspaceCreated(ServerId, perry_protocol::WorkspaceId),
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
    cancel_label: String,
}

impl EventEmitter<DialogEvent> for ConfirmDialog {}

impl ConfirmDialog {
    /// The message of the dialog (tests).
    #[cfg(test)]
    pub(crate) fn test_text(&self) -> String {
        self.message.clone()
    }

    pub fn new(title: &str, message: &str, confirm_label: &str) -> Self {
        Self {
            title: title.to_owned(),
            message: message.to_owned(),
            confirm_label: confirm_label.to_owned(),
            cancel_label: "Keep editing".to_owned(),
        }
    }

    /// Change the text of the cancel button.
    pub fn cancel_label(mut self, label: &str) -> Self {
        self.cancel_label = label.to_owned();
        self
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
                button("confirm-cancel", self.cancel_label.clone(), Kind::Plain, cx)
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
    /// The help text of the host (see `Host::connection_help`).
    help: Option<&'static str>,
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
            help: crate::host::connection_help(cx),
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
        if self
            .store
            .servers()
            .iter()
            .any(|s| perry_client_core::same_server_url(&s.config.base_url, &url))
        {
            self.error = Some("This server is already in the list.".to_owned());
            cx.notify();
            return;
        }
        let name = self.name.read(cx).text().trim().to_owned();
        let name = if name.is_empty() {
            default_server_name(&url)
        } else {
            name
        };
        self.busy = true;
        self.error = None;
        let store = self.store.clone();
        let help = crate::host::connection_help(cx);
        cx.spawn(async move |this, cx| {
            // On a host with a connection help (the web), check the server first. Then a
            // failure shows the reason at once, with the help.
            let checked = match help {
                Some(_) => perry_client_core::probe_version(&url)
                    .await
                    .map(|_| ())
                    .map_err(|e| format!("Cannot connect to {url}: {e}.")),
                None => Ok(()),
            };
            let result = match checked {
                Ok(_) => store
                    .add_server(&name, &url, None)
                    .await
                    .map_err(|e| format!("Cannot add the server: {e}")),
                Err(e) => Err(e),
            };
            let _ = this.update(cx, |this, cx| {
                this.busy = false;
                match result {
                    Ok(id) => cx.emit(DialogEvent::ServerAdded(id)),
                    Err(e) => this.error = Some(e),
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
            .child(div().text_size(px(12.)).text_color(theme(cx).muted).child(
                if self.help.is_some() {
                    "The app takes you to the server to sign in."
                } else {
                    "The app opens your browser to sign in."
                },
            ))
            .children(self.help.map(|text| {
                div()
                    .text_size(px(12.))
                    .text_color(theme(cx).muted)
                    .child(text)
            }))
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

// ---- new workspace ----

/// The "New workspace" dialog: name, slug (from the name until the user edits it) and, for
/// instance admins, the owner and the runner image.
pub struct NewWorkspaceDialog {
    store: ClientStore,
    server: ServerId,
    server_name: String,
    name: Entity<TextInput>,
    slug: Entity<TextInput>,
    owner: Entity<TextInput>,
    image: Entity<TextInput>,
    /// The user typed in the slug field: the name does not change the slug any more.
    slug_edited: bool,
    /// The last slug that the dialog set from the name.
    auto_slug: String,
    is_admin: bool,
    error: Option<String>,
    busy: bool,
    _subs: Vec<Subscription>,
}

impl EventEmitter<DialogEvent> for NewWorkspaceDialog {}

impl NewWorkspaceDialog {
    pub fn new(
        store: ClientStore,
        server: ServerId,
        server_name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let name = cx.new(|cx| TextInput::single_line("Name, for example Docs", cx));
        let slug = cx.new(|cx| TextInput::single_line("Slug, for example docs", cx));
        let owner = cx.new(|cx| TextInput::single_line("User ID (empty: you)", cx));
        let image = cx.new(|cx| TextInput::single_line("Image (empty: the default)", cx));
        focus_input(&name, window, cx);
        let subs = vec![
            cx.subscribe_in(&name, window, |this, _, _: &Changed, window, cx| {
                this.name_changed(window, cx)
            }),
            cx.subscribe_in(&slug, window, |this, _, _: &Changed, _, cx| {
                // A text that the dialog did not set is an edit of the user.
                if this.slug.read(cx).text() != this.auto_slug {
                    this.slug_edited = true;
                }
            }),
            cx.subscribe_in(&name, window, |this, _, _: &Submitted, _, cx| {
                this.submit(cx)
            }),
            cx.subscribe_in(&slug, window, |this, _, _: &Submitted, _, cx| {
                this.submit(cx)
            }),
        ];
        let mut dialog = Self {
            store,
            server,
            server_name,
            name,
            slug,
            owner,
            image,
            slug_edited: false,
            auto_slug: String::new(),
            is_admin: false,
            error: None,
            busy: false,
            _subs: subs,
        };
        dialog.ask_admin(cx);
        dialog
    }

    /// The owner and the image are for admins. Ask the server who the user is.
    fn ask_admin(&mut self, cx: &mut Context<Self>) {
        let (store, server) = (self.store.clone(), self.server);
        cx.spawn(async move |this, cx| {
            let me = store.me(server).await;
            let _ = this.update(cx, |this, cx| {
                this.is_admin = me.is_ok_and(|u| u.is_admin);
                cx.notify();
            });
        })
        .detach();
    }

    fn name_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.slug_edited {
            let auto = crate::model::settings::slugify(self.name.read(cx).text());
            self.auto_slug = auto.clone();
            self.slug.update(cx, |i, cx| i.set_text(&auto, window, cx));
        }
        cx.notify();
    }

    fn submit(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let (owner, image) = if self.is_admin {
            (
                self.owner.read(cx).text().to_owned(),
                self.image.read(cx).text().to_owned(),
            )
        } else {
            (String::new(), String::new())
        };
        let request = match crate::model::settings::build_workspace_request(
            self.name.read(cx).text(),
            self.slug.read(cx).text(),
            &owner,
            &image,
        ) {
            Ok(r) => r,
            Err(e) => {
                self.error = Some(e);
                cx.notify();
                return;
            }
        };
        self.busy = true;
        self.error = None;
        let (store, server) = (self.store.clone(), self.server);
        cx.spawn(async move |this, cx| {
            let result = store.create_workspace(server, request).await;
            let _ = this.update(cx, |this, cx| {
                this.busy = false;
                match result {
                    Ok(ws) => cx.emit(DialogEvent::WorkspaceCreated(server, ws.id)),
                    Err(e) => {
                        this.error = Some(format!(
                            "Cannot make the workspace: {}",
                            crate::model::settings::error_text(&e)
                        ))
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    #[cfg(test)]
    pub(crate) fn test_fill(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.name.update(cx, |i, cx| i.set_text(name, window, cx));
    }

    #[cfg(test)]
    pub(crate) fn test_set_slug(
        &mut self,
        slug: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.slug.update(cx, |i, cx| i.set_text(slug, window, cx));
    }

    #[cfg(test)]
    pub(crate) fn test_slug(&self, cx: &App) -> String {
        self.slug.read(cx).text().to_owned()
    }

    #[cfg(test)]
    pub(crate) fn test_submit(&mut self, cx: &mut Context<Self>) {
        self.submit(cx);
    }

    #[cfg(test)]
    pub(crate) fn test_error(&self) -> Option<String> {
        self.error.clone()
    }
}

impl Render for NewWorkspaceDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(theme(cx).muted)
                    .child(format!("On the server {}.", self.server_name)),
            )
            .child(field("Name", &self.name, cx))
            .child(field(
                "Slug (a-z, 0-9 and -, 1 to 64 characters)",
                &self.slug,
                cx,
            ))
            .when(self.is_admin, |d| {
                d.child(field("Owner (user ID, optional)", &self.owner, cx))
                    .child(field("Container image (optional)", &self.image, cx))
            })
            .children(error_line(&self.error, cx));
        let footer = div()
            .flex()
            .flex_row()
            .gap_2()
            .justify_end()
            .child(
                button("new-workspace-cancel", "Cancel", Kind::Plain, cx)
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(DialogEvent::Close))),
            )
            .child(
                button(
                    "new-workspace-make",
                    if self.busy {
                        "Making…"
                    } else {
                        "Make workspace"
                    },
                    Kind::Primary,
                    cx,
                )
                .on_click(cx.listener(|this, _, _, cx| this.submit(cx))),
            );
        modal_with_footer("New workspace", body, footer, cx)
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
