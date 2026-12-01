//! The Servers section (design section 5): the list of servers with sign in, sign out, rename,
//! reconnect, remove and "Add server". It replaces the old Servers tab of the sidebar.
//!
//! The view talks to the store and the host itself. The "Add server" dialog belongs to the shell,
//! so the view sends `SectionEvent::AddServer`.

use super::common::{Flash, SectionEvent, button_row, muted, rows_card, rows_stack, settings_row};
use super::{Section, SettingsTarget};
use crate::host::host;
use crate::model::snapshot::{ServerSnapshot, status_label};
use crate::theme::theme;
use crate::views::store_model::StoreModel;
use crate::widgets::input::focus_input;
use crate::widgets::{Kind, Submitted, TextInput, button};
use gpui::{
    AnyElement, AppContext as _, Context, Entity, EventEmitter, FontWeight, IntoElement, Render,
    Subscription, Window, div, prelude::*, px,
};
use perry_client_core::{ConnectionStatus, ServerId};
use std::collections::HashSet;

/// The name that the user is typing for a server.
struct Renaming {
    server: ServerId,
    input: Entity<TextInput>,
    _sub: Subscription,
}

pub struct ServersView {
    model: Entity<StoreModel>,
    signing_in: HashSet<ServerId>,
    confirm_remove: Option<ServerId>,
    renaming: Option<Renaming>,
    _sub: Subscription,
}

impl EventEmitter<SectionEvent> for ServersView {}

/// The color of a connection status.
fn status_color(status: &ConnectionStatus, cx: &gpui::App) -> gpui::Rgba {
    let t = theme(cx);
    match status {
        ConnectionStatus::Connected => t.ok,
        ConnectionStatus::Connecting => t.muted,
        ConnectionStatus::Disconnected { .. } => t.error,
        ConnectionStatus::AuthRequired => t.warn,
    }
}

impl ServersView {
    /// Close the open confirm or form (`Escape`). Returns `true` if something closed.
    pub fn dismiss(&mut self, cx: &mut Context<Self>) -> bool {
        let closed = if self.confirm_remove.take().is_some() {
            true
        } else {
            self.renaming.take().is_some()
        };
        if closed {
            cx.notify();
        }
        closed
    }

    pub fn new(model: Entity<StoreModel>, cx: &mut Context<Self>) -> Self {
        Self {
            _sub: cx.observe(&model, |this, _, cx| {
                // A server that is gone cannot stay in a confirm or a rename.
                let snap = &this.model.read(cx).snapshot;
                if this
                    .confirm_remove
                    .is_some_and(|s| snap.server(s).is_none())
                {
                    this.confirm_remove = None;
                }
                if this
                    .renaming
                    .as_ref()
                    .is_some_and(|r| snap.server(r.server).is_none())
                {
                    this.renaming = None;
                }
                cx.notify();
            }),
            model,
            signing_in: HashSet::new(),
            confirm_remove: None,
            renaming: None,
        }
    }

    fn flash(&self, flash: Flash, cx: &mut Context<Self>) {
        cx.emit(SectionEvent::Flash(flash));
    }

    fn store(&self, cx: &gpui::App) -> perry_client_core::ClientStore {
        self.model.read(cx).store.clone()
    }

    fn start_sign_in(&mut self, server: ServerId, cx: &mut Context<Self>) {
        if !self.signing_in.insert(server) {
            return;
        }
        self.flash(
            Flash::Info("Waiting for the sign-in in your browser…".to_owned()),
            cx,
        );
        let host = host(cx);
        let store = self.store(cx);
        cx.spawn(async move |this, cx| {
            let result = host.sign_in(store, server).await;
            let _ = this.update(cx, |this, cx| {
                this.signing_in.remove(&server);
                this.flash(
                    match result {
                        Ok(()) => Flash::Info("Signed in.".to_owned()),
                        Err(e) => Flash::Error(format!("Sign-in failed: {e}")),
                    },
                    cx,
                );
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn sign_out(&mut self, server: ServerId, cx: &mut Context<Self>) {
        match self.store(cx).sign_out(server) {
            Ok(()) => self.flash(Flash::Info("Signed out.".to_owned()), cx),
            Err(e) => self.flash(Flash::Error(format!("Cannot sign out: {e}")), cx),
        }
        cx.notify();
    }

    fn remove(&mut self, server: ServerId, cx: &mut Context<Self>) {
        self.confirm_remove = None;
        let store = self.store(cx);
        cx.spawn(async move |this, cx| {
            let result = store.remove_server(server).await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(()) => this.flash(Flash::Info("Server removed.".to_owned()), cx),
                    Err(e) => {
                        this.flash(Flash::Error(format!("Cannot remove the server: {e}")), cx)
                    }
                }
                this.model.update(cx, |m, cx| m.refresh(cx));
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn start_rename(&mut self, server: ServerId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(current) = self
            .model
            .read(cx)
            .snapshot
            .server(server)
            .map(|s| s.name.clone())
        else {
            return;
        };
        let input = cx.new(|cx| TextInput::single_line("Name", cx));
        input.update(cx, |i, cx| i.set_text(&current, window, cx));
        focus_input(&input, window, cx);
        let sub = cx.subscribe_in(&input, window, move |this, _, _: &Submitted, _, cx| {
            this.finish_rename(cx)
        });
        self.renaming = Some(Renaming {
            server,
            input,
            _sub: sub,
        });
        cx.notify();
    }

    fn finish_rename(&mut self, cx: &mut Context<Self>) {
        let Some(r) = self.renaming.take() else {
            return;
        };
        let name = r.input.read(cx).text().trim().to_owned();
        if name.is_empty() {
            self.flash(Flash::Error("The name cannot be empty.".to_owned()), cx);
            self.renaming = Some(r);
            cx.notify();
            return;
        }
        let store = self.store(cx);
        let server = r.server;
        cx.spawn(async move |this, cx| {
            let result = store.rename_server(server, &name).await;
            let _ = this.update(cx, |this, cx| {
                if let Err(e) = result {
                    this.flash(Flash::Error(format!("Cannot rename the server: {e}")), cx);
                }
                this.model.update(cx, |m, cx| m.refresh(cx));
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn server_row(
        &self,
        i: usize,
        s: &ServerSnapshot,
        stack: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = s.id;
        let signing = self.signing_in.contains(&id);
        let confirming = self.confirm_remove == Some(id);
        let needs_sign_in = matches!(s.status, ConnectionStatus::AuthRequired);
        let color = status_color(&s.status, cx);
        let renaming = self.renaming.as_ref().filter(|r| r.server == id);
        let name: AnyElement = match renaming {
            Some(r) => div()
                .flex()
                .flex_row()
                .gap_1()
                .items_center()
                .child(div().flex_1().child(r.input.clone()))
                .child(
                    button(("rename-save", i), "Save", Kind::Primary, cx)
                        .on_click(cx.listener(|this, _, _, cx| this.finish_rename(cx))),
                )
                .child(
                    button(("rename-cancel", i), "Cancel", Kind::Plain, cx).on_click(cx.listener(
                        |this, _, _, cx| {
                            this.renaming = None;
                            cx.notify();
                        },
                    )),
                )
                .into_any_element(),
            None => div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .child(div().size(px(8.)).flex_none().rounded_full().bg(color))
                .child(
                    div()
                        .text_size(px(14.))
                        .font_weight(FontWeight::MEDIUM)
                        .child(s.name.clone()),
                )
                .into_any_element(),
        };
        // "Sign in" shows only while the server is not signed in. A server that uses the
        // cookie of the browser (the own server of a served web client) shows it only when the
        // session is not valid.
        let mut actions = button_row();
        if sign_in_shown(&s.status, signing) {
            actions = actions.child(
                button(
                    ("signin", i),
                    if signing { "Signing in…" } else { "Sign in" },
                    Kind::Primary,
                    cx,
                )
                .on_click(cx.listener(move |this, _, _, cx| this.start_sign_in(id, cx))),
            );
        }
        // The server that the host keeps (the own server of a served web client) uses the
        // cookie of the browser: it has no token to delete.
        let removable = host(cx).can_remove_server(id);
        if removable && !needs_sign_in {
            actions = actions.child(
                button(("signout", i), "Sign out", Kind::Plain, cx)
                    .on_click(cx.listener(move |this, _, _, cx| this.sign_out(id, cx))),
            );
        }
        actions = actions
            .child(button(("rename", i), "Rename", Kind::Plain, cx).on_click(
                cx.listener(move |this, _, window, cx| this.start_rename(id, window, cx)),
            ))
            .when(matches!(s.status, ConnectionStatus::Connected), |d| {
                d.child(
                    button(("newws", i), "New workspace…", Kind::Plain, cx).on_click(
                        cx.listener(move |_, _, _, cx| cx.emit(SectionEvent::NewWorkspace(id))),
                    ),
                )
            })
            .child(
                button(("globalcfg", i), "Global config", Kind::Plain, cx).on_click(cx.listener(
                    move |_, _, _, cx| {
                        cx.emit(SectionEvent::OpenSettings(
                            SettingsTarget::Global(id),
                            Some(Section::GlobalConfig),
                        ))
                    },
                )),
            )
            .child(
                button(("reconnect", i), "Reconnect", Kind::Plain, cx).on_click(cx.listener(
                    move |this, _, _, cx| {
                        this.store(cx).reconnect(id);
                    },
                )),
            )
            .when(removable, |d| {
                d.child(
                    button(
                        ("remove", i),
                        if confirming {
                            "Confirm remove"
                        } else {
                            "Remove"
                        },
                        Kind::Danger,
                        cx,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if this.confirm_remove == Some(id) {
                            this.remove(id, cx);
                        } else {
                            this.confirm_remove = Some(id);
                            cx.notify();
                        }
                    })),
                )
            });
        // A server that does not connect: tell the user the usual reasons on this host.
        let help = matches!(s.status, ConnectionStatus::Disconnected { .. })
            .then(|| host(cx).connection_help())
            .flatten();
        let description = div()
            .flex()
            .flex_col()
            .gap_1()
            .child(muted(s.base_url.clone(), cx))
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(color)
                    .child(status_label(&s.status)),
            )
            .children(help.map(|text| muted(text, cx)))
            .into_any_element();
        settings_row(name, Some(description), actions, stack).into_any_element()
    }
}

impl Render for ServersView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let stack = rows_stack(window);
        let snap = self.model.read(cx).snapshot.clone();
        let mut rows: Vec<AnyElement> = Vec::new();
        for (i, s) in snap.servers.iter().enumerate() {
            rows.push(self.server_row(i, s, stack, cx));
        }
        if rows.is_empty() {
            rows.push(
                settings_row(
                    "No servers",
                    Some(muted("Add a Perry server to start.", cx).into_any_element()),
                    div(),
                    stack,
                )
                .into_any_element(),
            );
        }
        let mut body = div().flex().flex_col().gap_3();
        body = body.child(
            div().flex().flex_row().child(
                button("add-server", "Add server", Kind::Primary, cx)
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(SectionEvent::AddServer))),
            ),
        );
        body.child(rows_card(rows, cx))
    }
}

/// `true` if the row of a server has the "Sign in" button.
fn sign_in_shown(status: &ConnectionStatus, signing: bool) -> bool {
    signing || matches!(status, ConnectionStatus::AuthRequired)
}

#[cfg(test)]
mod sign_in_tests {
    use super::*;

    #[test]
    fn sign_in_shows_only_for_a_server_that_is_not_signed_in() {
        assert!(sign_in_shown(&ConnectionStatus::AuthRequired, false));
        assert!(sign_in_shown(&ConnectionStatus::Connected, true));
        assert!(!sign_in_shown(&ConnectionStatus::Connected, false));
    }
}

#[cfg(test)]
impl ServersView {
    pub(crate) fn test_sign_out(&mut self, server: ServerId, cx: &mut Context<Self>) {
        self.sign_out(server, cx);
    }
    pub(crate) fn test_sign_in(&mut self, server: ServerId, cx: &mut Context<Self>) {
        self.start_sign_in(server, cx);
    }
    pub(crate) fn test_rename(
        &mut self,
        server: ServerId,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.start_rename(server, window, cx);
        if let Some(r) = &self.renaming {
            r.input.update(cx, |i, cx| i.set_text(name, window, cx));
        }
        self.finish_rename(cx);
    }
    /// Press "Remove" once (asks) or twice (removes).
    pub(crate) fn test_remove(&mut self, server: ServerId, cx: &mut Context<Self>) {
        if self.confirm_remove == Some(server) {
            self.remove(server, cx);
        } else {
            self.confirm_remove = Some(server);
        }
    }
    pub(crate) fn test_confirming(&self) -> Option<ServerId> {
        self.confirm_remove
    }
}
