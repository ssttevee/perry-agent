//! Workspace secrets. The screen shows names only. A value goes to the server and not back.
//!
//! The value input is masked (one `*` for each byte) until the user presses the eye button. It
//! is cleared when the user presses Save, before the request runs. The value then lives only in
//! the request. The views keep no copy. The input is also cleared (and masked again) when the
//! user leaves the section or loses the right to see secrets.

use super::common::{
    Ctx, Flash, Load, SectionEvent, button_row, choice, load_state, muted, rows_stack,
    section_card, settings_row, spawn_op, title,
};
use crate::model::settings::{Caps, SecretKind, error_text, secret_label, secret_name, sync_note};
use crate::theme::theme;
use crate::views::dialogs::error_line;
use crate::widgets::{Kind, Submitted, TextInput, button, icon};
use gpui::{
    AnyElement, AppContext as _, Context, Entity, EventEmitter, IntoElement, Render, Subscription,
    Window, div, prelude::*, px,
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
    /// The value is shown as typed (the eye button). Off by default.
    show_value: bool,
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
        let value = cx.new(|cx| {
            let mut input = TextInput::single_line("The value (it is not shown again)", cx);
            input.set_masked(true, cx);
            input
        });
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
            show_value: false,
            _subs: subs,
        };
        view.reload(window, cx);
        view
    }

    pub fn set_caps(&mut self, caps: Caps, window: &mut Window, cx: &mut Context<Self>) {
        if self.caps != caps {
            let lost = self.caps.manage_secrets && !caps.manage_secrets;
            self.caps = caps;
            if lost {
                self.clear_value(window, cx);
            }
            cx.notify();
        }
    }

    /// Drop the value that the user typed, and mask the input again. The settings pane calls
    /// this when the user leaves the section.
    pub fn clear_value(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.value.update(cx, |i, cx| {
            i.set_text("", window, cx);
            i.set_masked(true, cx);
        });
        self.show_value = false;
        cx.notify();
    }

    fn toggle_value(&mut self, cx: &mut Context<Self>) {
        self.show_value = !self.show_value;
        let masked = !self.show_value;
        self.value.update(cx, |i, cx| i.set_masked(masked, cx));
        cx.notify();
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
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx).clone();
        let stack = rows_stack(window);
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
        let mut rows: Vec<AnyElement> = Vec::new();
        if let Some(state) = load_state(&self.secrets, cx) {
            rows.push(div().px_4().py_3().child(state).into_any_element());
        }
        if let Load::Ready(items) = &self.secrets {
            if items.is_empty() {
                rows.push(
                    div()
                        .px_4()
                        .py_3()
                        .child(muted("No secrets yet.", cx))
                        .into_any_element(),
                );
            }
            for (i, s) in items.iter().enumerate() {
                let name = s.name.clone();
                let confirming = self.confirm_delete.as_deref() == Some(s.name.as_str());
                let desc = muted(
                    format!(
                        "{} · updated {}",
                        secret_label(&s.name),
                        crate::model::settings::short_time(&s.updated_at)
                    ),
                    cx,
                )
                .into_any_element();
                rows.push(
                    settings_row(
                        s.name.clone(),
                        Some(desc),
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
                        stack,
                    )
                    .into_any_element(),
                );
            }
        }
        // The value row: the masked input and the eye button.
        let eye = div()
            .id("toggle-secret-value")
            .flex_none()
            .p_2()
            .rounded_md()
            .cursor_pointer()
            .hover(|d| d.bg(t.hover))
            .child(icon(
                if self.show_value { "eye-off" } else { "eye" },
                t.muted,
            ))
            .on_click(cx.listener(|this, _, _, cx| this.toggle_value(cx)));
        let value_control = div()
            .w(px(320.))
            .max_w_full()
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .child(div().flex_1().min_w_0().child(self.value.clone()))
            .child(eye);
        let form_rows: Vec<AnyElement> =
            vec![
            settings_row(
                "Kind",
                None,
                button_row()
                    .child(
                        choice(
                            "kind-provider",
                            "API key (provider.<name>)",
                            self.kind == SecretKind::Provider,
                            cx,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.kind = SecretKind::Provider;
                            cx.notify();
                        })),
                    )
                    .child(
                        choice(
                            "kind-git",
                            "Git credential (git.<host>)",
                            self.kind == SecretKind::Git,
                            cx,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.kind = SecretKind::Git;
                            cx.notify();
                        })),
                    ),
                stack,
            )
            .into_any_element(),
            settings_row(
                match self.kind {
                    SecretKind::Provider => "Provider name",
                    SecretKind::Git => "Git host",
                },
                None,
                div().w(px(320.)).max_w_full().child(self.name.clone()),
                stack,
            )
            .into_any_element(),
            settings_row(
                "Value",
                Some(
                    muted(
                        match self.kind {
                            SecretKind::Provider => {
                                "An API key for a pi provider, for example openai."
                            }
                            SecretKind::Git => {
                                "user:password, or only a token (the user is then x-access-token)."
                            }
                        },
                        cx,
                    )
                    .into_any_element(),
                ),
                value_control,
                stack,
            )
            .into_any_element(),
            settings_row(
                "Save",
                Some(muted("The value is cleared when you save.", cx).into_any_element()),
                button(
                    "save-secret",
                    if self.busy { "Working…" } else { "Save secret" },
                    Kind::Primary,
                    cx,
                )
                .on_click(cx.listener(|this, _, window, cx| this.save(window, cx))),
                stack,
            )
            .into_any_element(),
        ];
        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(title("Secrets"))
            .child(muted(
                "The server never sends a secret value back. This list shows names only.",
                cx,
            ))
            .child(section_card("Secrets", rows, cx))
            .child(section_card("Set a secret", form_rows, cx))
            .children(error_line(&self.error, cx))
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

    pub(crate) fn test_masked(&self, cx: &gpui::App) -> bool {
        self.value.read(cx).is_masked()
    }

    pub(crate) fn test_toggle(&mut self, cx: &mut Context<Self>) {
        self.toggle_value(cx);
    }

    pub(crate) fn test_clear(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.clear_value(window, cx);
    }

    pub(crate) fn test_error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub(crate) fn test_delete(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.delete(name.to_owned(), window, cx);
    }
}
