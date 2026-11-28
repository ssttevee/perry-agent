//! Workspace secrets. The screen shows names only. A value goes to the server and not back.
//!
//! The value input is cleared when the user presses Save, before the request runs. The value
//! then lives only in the request. The views keep no copy.

use super::common::{
    Ctx, Flash, Load, SectionEvent, button_row, card, choice, load_state, muted, spawn_op, title,
};
use crate::model::settings::{Caps, SecretKind, error_text, secret_label, secret_name, sync_note};
use crate::theme::theme;
use crate::views::dialogs::{error_line, field};
use crate::widgets::{Kind, Submitted, TextInput, button};
use gpui::{
    AppContext as _, Context, Entity, EventEmitter, IntoElement, Render, Subscription, Window, div,
    prelude::*, px,
};
use perry_protocol::{SecretInfo, WorkspaceId};

pub struct SecretsView {
    ctx: Ctx,
    workspace: WorkspaceId,
    caps: Caps,
    secrets: Load<Vec<SecretInfo>>,
    generation: u64,
    kind: SecretKind,
    name: Entity<TextInput>,
    value: Entity<TextInput>,
    error: Option<String>,
    busy: bool,
    confirm_delete: Option<String>,
    _subs: Vec<Subscription>,
}

impl EventEmitter<SectionEvent> for SecretsView {}

impl SecretsView {
    pub fn new(
        ctx: Ctx,
        workspace: WorkspaceId,
        caps: Caps,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let name = cx.new(|cx| TextInput::single_line("openai, or github.com", cx));
        let value = cx.new(|cx| TextInput::single_line("The value (it is not shown again)", cx));
        let subs = vec![
            cx.subscribe_in(&name, window, |this, _, _: &Submitted, window, cx| {
                this.save(window, cx)
            }),
            cx.subscribe_in(&value, window, |this, _, _: &Submitted, window, cx| {
                this.save(window, cx)
            }),
        ];
        let mut view = Self {
            ctx,
            workspace,
            caps,
            secrets: Load::Loading,
            generation: 0,
            kind: SecretKind::Provider,
            name,
            value,
            error: None,
            busy: false,
            confirm_delete: None,
            _subs: subs,
        };
        view.reload(window, cx);
        view
    }

    pub fn set_caps(&mut self, caps: Caps, cx: &mut Context<Self>) {
        if self.caps != caps {
            self.caps = caps;
            cx.notify();
        }
    }

    pub fn reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.caps.manage_secrets {
            return;
        }
        self.generation += 1;
        let generation = self.generation;
        let (store, server, ws) = (self.ctx.store.clone(), self.ctx.server, self.workspace);
        spawn_op(
            window,
            cx,
            async move { store.secrets(server, ws).await },
            move |this, result, _, cx| {
                if this.generation != generation {
                    return;
                }
                this.secrets = match result {
                    Ok(items) => Load::Ready(items),
                    Err(e) => Load::Failed(error_text(&e)),
                };
                cx.notify();
            },
        );
        cx.notify();
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy || !self.caps.manage_secrets {
            return;
        }
        let name = match secret_name(self.kind, self.name.read(cx).text()) {
            Ok(n) => n,
            Err(e) => {
                self.error = Some(e.to_owned());
                cx.notify();
                return;
            }
        };
        // Send the value as typed. Do not trim it: a secret can have spaces at the ends.
        let value = self.value.read(cx).text().to_owned();
        if value.trim().is_empty() {
            self.error = Some("Enter the value.".to_owned());
            cx.notify();
            return;
        }
        // Clear the input now. After a failure the user types the value again.
        self.value.update(cx, |i, cx| i.set_text("", window, cx));
        self.busy = true;
        self.error = None;
        let (store, server, ws) = (self.ctx.store.clone(), self.ctx.server, self.workspace);
        let saved_name = name.clone();
        spawn_op(
            window,
            cx,
            async move { store.put_secret(server, ws, &name, &value).await },
            move |this, result, window, cx| {
                this.busy = false;
                match result {
                    Ok(saved) => {
                        this.name.update(cx, |i, cx| i.set_text("", window, cx));
                        let flash = match sync_note(saved.sync, "Secret") {
                            Some(note) => Flash::Warn(note),
                            None => Flash::Info(format!("{saved_name} saved.")),
                        };
                        cx.emit(SectionEvent::Flash(flash));
                        this.reload(window, cx);
                    }
                    Err(e) => {
                        this.error = Some(format!(
                            "{} The value was cleared. Enter it again.",
                            error_text(&e)
                        ));
                    }
                }
                cx.notify();
            },
        );
        cx.notify();
    }

    fn delete(&mut self, name: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy || !self.caps.manage_secrets {
            return;
        }
        self.confirm_delete = None;
        self.busy = true;
        self.error = None;
        let (store, server, ws) = (self.ctx.store.clone(), self.ctx.server, self.workspace);
        let deleted = name.clone();
        spawn_op(
            window,
            cx,
            async move { store.delete_secret(server, ws, &name).await },
            move |this, result, window, cx| {
                this.busy = false;
                match result {
                    Ok(sync) => {
                        let flash = match sync_note(sync, "Deletion") {
                            Some(note) => Flash::Warn(note),
                            None => Flash::Info(format!("{deleted} deleted.")),
                        };
                        cx.emit(SectionEvent::Flash(flash));
                    }
                    Err(e) => this.error = Some(error_text(&e)),
                }
                this.reload(window, cx);
                cx.notify();
            },
        );
        cx.notify();
    }
}

impl Render for SecretsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx).clone();
        if !self.caps.manage_secrets {
            return div()
                .flex()
                .flex_col()
                .gap_3()
                .child(title("Secrets"))
                .child(muted(
                    "Only owners and instance admins can see secrets.",
                    cx,
                ));
        }
        let mut list = div().flex().flex_col().gap_2();
        if let Some(state) = load_state(&self.secrets, cx) {
            list = list.child(state);
        }
        if let Load::Ready(items) = &self.secrets {
            if items.is_empty() {
                list = list.child(muted("No secrets yet.", cx));
            }
            for (i, s) in items.iter().enumerate() {
                let name = s.name.clone();
                let confirming = self.confirm_delete.as_deref() == Some(s.name.as_str());
                list = list.child(
                    card(cx)
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .child(div().child(div().child(s.name.clone())).child(muted(
                            format!(
                                "{} · updated {}",
                                secret_label(&s.name),
                                crate::model::settings::short_time(&s.updated_at)
                            ),
                            cx,
                        )))
                        .child(
                            button(
                                ("delete-secret", i),
                                if confirming {
                                    "Confirm delete"
                                } else {
                                    "Delete"
                                },
                                Kind::Danger,
                                cx,
                            )
                            .on_click(cx.listener(
                                move |this, _, window, cx| {
                                    if this.confirm_delete.as_deref() == Some(name.as_str()) {
                                        this.delete(name.clone(), window, cx);
                                    } else {
                                        this.confirm_delete = Some(name.clone());
                                        cx.notify();
                                    }
                                },
                            )),
                        ),
                );
            }
        }
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(title("Secrets"))
            .child(muted(
                "The server never sends a secret value back. This list shows names only.",
                cx,
            ))
            .child(list)
            .child(
                card(cx)
                    .gap_2()
                    .child(
                        div()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child("Set a secret"),
                    )
                    .child(
                        button_row()
                            .child(
                                choice("kind-provider", "API key (provider.<name>)", self.kind == SecretKind::Provider, cx)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.kind = SecretKind::Provider;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                choice("kind-git", "Git credential (git.<host>)", self.kind == SecretKind::Git, cx)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.kind = SecretKind::Git;
                                        cx.notify();
                                    })),
                            ),
                    )
                    .child(field(
                        match self.kind {
                            SecretKind::Provider => "Provider name",
                            SecretKind::Git => "Git host",
                        },
                        &self.name,
                        cx,
                    ))
                    .child(field("Value", &self.value, cx))
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(t.muted)
                            .child(match self.kind {
                                SecretKind::Provider => "An API key for a pi provider, for example openai.",
                                SecretKind::Git => {
                                    "user:password, or only a token (the user is then x-access-token)."
                                }
                            }),
                    )
                    .children(error_line(&self.error, cx))
                    .child(
                        button(
                            "save-secret",
                            if self.busy { "Working…" } else { "Save secret" },
                            Kind::Primary,
                            cx,
                        )
                        .on_click(cx.listener(|this, _, window, cx| this.save(window, cx))),
                    ),
            )
    }
}

#[cfg(test)]
impl SecretsView {
    pub(crate) fn test_names(&self) -> Vec<String> {
        self.secrets
            .ready()
            .map(|s| s.iter().map(|s| s.name.clone()).collect())
            .unwrap_or_default()
    }

    pub(crate) fn test_fill(
        &mut self,
        name: &str,
        value: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.name.update(cx, |i, cx| i.set_text(name, window, cx));
        self.value.update(cx, |i, cx| i.set_text(value, window, cx));
    }

    pub(crate) fn test_save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.save(window, cx);
    }

    pub(crate) fn test_value_text(&self, cx: &gpui::App) -> String {
        self.value.read(cx).text().to_owned()
    }

    pub(crate) fn test_error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub(crate) fn test_delete(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.delete(name.to_owned(), window, cx);
    }
}
