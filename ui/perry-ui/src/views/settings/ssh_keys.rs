//! SSH keys at the instance, workspace and account level (design v11 section 3.4, WI-165).
//!
//! The list shows the public part only: name, type, fingerprint, passphrase yes or no and the
//! public key with a copy button. A private key and a passphrase are secrets:
//!
//! - The inputs are masked.
//! - The view clears them before the request runs. The request is the only place that holds the
//!   text. The view keeps no copy, and the store keeps none.
//! - After a failure the user types them again. The server never sends them back.
//! - The inputs are also cleared when the user closes the form, leaves the page or loses the
//!   right to write.
//! - Nothing here logs a passphrase or a key. The error text comes from the server, which never
//!   shows a key.

use super::common::{
    Ctx, Flash, Load, SectionEvent, button_row, load_state, muted, rows_card, rows_stack,
    section_card, settings_row, spawn_op,
};
use crate::model::settings::{error_text, ssh_key_name, sync_note};
use crate::theme::theme;
use crate::views::dialogs::error_line;
use crate::widgets::{Kind, Submitted, TextInput, button};
use gpui::{
    AnyElement, AppContext as _, ClipboardItem, Context, Entity, EventEmitter, IntoElement, Render,
    Subscription, Window, div, prelude::*, px,
};
use perry_client_core::http::SshKeyLevel;
use perry_protocol::SshKeyInfo;

/// Which form is open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Form {
    Generate,
    Import,
}

pub struct SshKeysView {
    ctx: Ctx,
    level: SshKeyLevel,
    can_write: bool,
    keys: Load<Vec<SshKeyInfo>>,
    generation: u64,
    form: Option<Form>,
    name: Entity<TextInput>,
    /// The passphrase of a new key, twice. Masked. Empty after each request.
    pass: Entity<TextInput>,
    pass_again: Entity<TextInput>,
    /// The pasted private key. Masked. Empty after each request.
    private_key: Entity<TextInput>,
    error: Option<String>,
    busy: bool,
    confirm_delete: Option<String>,
    /// The key whose public key was copied last (its button shows "Copied").
    copied: Option<String>,
    _subs: Vec<Subscription>,
}

impl EventEmitter<SectionEvent> for SshKeysView {}

fn masked_input(
    placeholder: &str,
    multiline: bool,
    cx: &mut Context<SshKeysView>,
) -> Entity<TextInput> {
    cx.new(|cx| {
        let mut input = if multiline {
            TextInput::multiline(placeholder, 6, cx)
        } else {
            TextInput::single_line(placeholder, cx)
        };
        input.set_masked(true, cx);
        input
    })
}

/// Replace an error whose text has a secret (or a line of a secret) with a plain network error.
/// The server never echoes a secret. This keeps a bad server or a proxy from showing one again.
pub(super) fn scrub<'a>(
    error: perry_client_core::Error,
    secrets: impl Iterator<Item = &'a str>,
) -> perry_client_core::Error {
    let text = format!("{error} {error:?}");
    if secrets.filter(|s| !s.is_empty()).any(|s| text.contains(s)) {
        return perry_client_core::Error::Network(String::new());
    }
    error
}

impl SshKeysView {
    pub fn new(
        ctx: Ctx,
        level: SshKeyLevel,
        can_write: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let name = cx.new(|cx| TextInput::single_line("deploy", cx));
        let pass = masked_input("Passphrase (optional)", false, cx);
        let pass_again = masked_input("The same passphrase again", false, cx);
        let private_key = masked_input("-----BEGIN OPENSSH PRIVATE KEY-----", true, cx);
        let subs = vec![
            cx.subscribe_in(&name, window, |this, _, _: &Submitted, window, cx| {
                this.submit(window, cx)
            }),
            cx.subscribe_in(&pass, window, |this, _, _: &Submitted, window, cx| {
                this.submit(window, cx)
            }),
            cx.subscribe_in(&pass_again, window, |this, _, _: &Submitted, window, cx| {
                this.submit(window, cx)
            }),
        ];
        let mut view = Self {
            ctx,
            level,
            can_write,
            keys: Load::Loading,
            generation: 0,
            form: None,
            name,
            pass,
            pass_again,
            private_key,
            error: None,
            busy: false,
            confirm_delete: None,
            copied: None,
            _subs: subs,
        };
        view.reload(window, cx);
        view
    }

    /// Close the open form or confirm (`Escape`). Returns `true` if something closed.
    pub fn dismiss(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let closed = self.form.is_some() || self.confirm_delete.is_some();
        if closed {
            self.close_form(window, cx);
            self.confirm_delete = None;
            cx.notify();
        }
        closed
    }

    pub fn set_can_write(&mut self, can: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.can_write != can {
            self.can_write = can;
            if !can {
                self.close_form(window, cx);
                self.confirm_delete = None;
            }
            cx.notify();
        }
    }

    /// Drop the passphrases and the private key that the user typed. The settings pane calls
    /// this when the user leaves the page.
    pub fn clear_secrets(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for input in [&self.pass, &self.pass_again, &self.private_key] {
            input.update(cx, |i, cx| {
                if !i.text().is_empty() {
                    i.set_text("", window, cx);
                }
            });
        }
    }

    fn close_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.clear_secrets(window, cx);
        self.name.update(cx, |i, cx| i.set_text("", window, cx));
        self.form = None;
        self.error = None;
    }

    fn open_form(&mut self, form: Form, window: &mut Window, cx: &mut Context<Self>) {
        if self.form != Some(form) {
            // A secret from the other form does not stay.
            self.clear_secrets(window, cx);
            self.form = Some(form);
            self.error = None;
            cx.notify();
        }
    }

    pub fn reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.generation += 1;
        let generation = self.generation;
        let (store, server, level) = (self.ctx.store.clone(), self.ctx.server, self.level);
        spawn_op(
            window,
            cx,
            async move { store.ssh_keys(server, level).await },
            move |this, result, _, cx| {
                if this.generation != generation {
                    return;
                }
                this.keys = match result {
                    Ok(items) => Load::Ready(items),
                    // An older server has no SSH key routes.
                    Err(perry_client_core::Error::Api { status: 404, .. }) => Load::Failed(
                        "This server has no SSH keys yet. Update the server to use them."
                            .to_owned(),
                    ),
                    Err(e) => Load::Failed(error_text(&e)),
                };
                cx.notify();
            },
        );
        cx.notify();
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.form {
            Some(Form::Generate) => self.generate(window, cx),
            Some(Form::Import) => self.import(window, cx),
            None => {}
        }
    }

    fn generate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy || !self.can_write {
            return;
        }
        let name = match ssh_key_name(self.name.read(cx).text()) {
            Ok(n) => n,
            Err(e) => {
                // The user types the secrets again. A failed check does not keep them.
                self.clear_secrets(window, cx);
                self.error = Some(e.to_owned());
                cx.notify();
                return;
            }
        };
        // The passphrase is sent as typed (no trim). It must be the same twice.
        let first = self.pass.read(cx).text().to_owned();
        let same = first == self.pass_again.read(cx).text();
        if !same {
            self.error = Some("The two passphrases are not the same.".to_owned());
            self.clear_secrets(window, cx);
            cx.notify();
            return;
        }
        let passphrase = (!first.is_empty()).then_some(first);
        // Clear the inputs now. After a failure the user types the passphrase again.
        self.clear_secrets(window, cx);
        self.busy = true;
        self.error = None;
        let (store, server, level) = (self.ctx.store.clone(), self.ctx.server, self.level);
        spawn_op(
            window,
            cx,
            async move {
                let result = store
                    .generate_ssh_key(server, level, &name, passphrase.as_deref())
                    .await;
                result.map_err(|e| scrub(e, passphrase.as_deref().into_iter()))
            },
            |this, result, window, cx| this.finished(result, "created", true, window, cx),
        );
        cx.notify();
    }

    fn import(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy || !self.can_write {
            return;
        }
        let name = match ssh_key_name(self.name.read(cx).text()) {
            Ok(n) => n,
            Err(e) => {
                // The user types the secrets again. A failed check does not keep them.
                self.clear_secrets(window, cx);
                self.error = Some(e.to_owned());
                cx.notify();
                return;
            }
        };
        // Send the key as pasted. The server reads it and refuses a bad format.
        let private_key = self.private_key.read(cx).text().to_owned();
        if private_key.trim().is_empty() {
            self.clear_secrets(window, cx);
            self.error = Some("Paste the private key.".to_owned());
            cx.notify();
            return;
        }
        self.clear_secrets(window, cx);
        self.busy = true;
        self.error = None;
        let (store, server, level) = (self.ctx.store.clone(), self.ctx.server, self.level);
        spawn_op(
            window,
            cx,
            async move {
                store
                    .import_ssh_key(server, level, &name, &private_key)
                    .await
            },
            |this, result, window, cx| this.finished(result, "imported", false, window, cx),
        );
        cx.notify();
    }

    /// The answer of a generate or an import. It has the public part only.
    fn finished(
        &mut self,
        result: perry_client_core::Result<perry_client_core::Synced<SshKeyInfo>>,
        verb: &str,
        generated: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.busy = false;
        match result {
            Ok(saved) => {
                self.close_form(window, cx);
                let name = saved.value.name.clone();
                let flash = match sync_note(saved.sync, "SSH key") {
                    Some(note) => Flash::Warn(note),
                    None if generated => Flash::Info(format!(
                        "Key {name} {verb}. Copy the public key to the page of your git host."
                    )),
                    None => Flash::Info(format!("Key {name} {verb}.")),
                };
                cx.emit(SectionEvent::Flash(flash));
                self.reload(window, cx);
            }
            Err(e) => {
                self.error = Some(format!(
                    "{} The passphrase and the key were cleared. Enter them again.",
                    error_text(&e)
                ));
            }
        }
        cx.notify();
    }

    fn delete(&mut self, name: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy || !self.can_write {
            return;
        }
        self.confirm_delete = None;
        self.busy = true;
        self.error = None;
        let (store, server, level) = (self.ctx.store.clone(), self.ctx.server, self.level);
        let deleted = name.clone();
        spawn_op(
            window,
            cx,
            async move { store.delete_ssh_key(server, level, &name).await },
            move |this, result, window, cx| {
                this.busy = false;
                match result {
                    Ok(sync) => {
                        let flash = match sync_note(sync, "Deletion") {
                            Some(note) => Flash::Warn(note),
                            None => Flash::Info(format!("Key {deleted} deleted.")),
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

    /// Copy the public key (never the private key) to the clipboard.
    fn copy_public(&mut self, name: &str, cx: &mut Context<Self>) {
        let Load::Ready(keys) = &self.keys else {
            return;
        };
        if let Some(key) = keys.iter().find(|k| k.name == name) {
            cx.write_to_clipboard(ClipboardItem::new_string(key.public_key.clone()));
            self.copied = Some(name.to_owned());
            cx.notify();
        }
    }

    fn intro(&self) -> &'static str {
        match self.level {
            SshKeyLevel::Global => {
                "Keys of the instance. Each session of each workspace gets them. The server never \
                 sends a private key back."
            }
            SshKeyLevel::Workspace(_) => {
                "Keys of this workspace. Each session of the workspace gets them. A key with the \
                 same name replaces an instance key. The server never sends a private key back."
            }
            SshKeyLevel::User => {
                "Your own keys. Only your private sessions get them. A shared session never gets \
                 your keys. The server never sends a private key back."
            }
        }
    }
}

impl Render for SshKeysView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx).clone();
        let stack = rows_stack(window);
        let mut rows: Vec<AnyElement> = Vec::new();
        if let Some(state) = load_state(&self.keys, cx) {
            rows.push(div().px_4().py_3().child(state).into_any_element());
        }
        if let Load::Ready(items) = &self.keys {
            if items.is_empty() {
                rows.push(
                    div()
                        .px_4()
                        .py_3()
                        .child(muted("No SSH keys yet.", cx))
                        .into_any_element(),
                );
            }
            for (i, k) in items.iter().enumerate() {
                let name = k.name.clone();
                let copy_name = k.name.clone();
                let confirming = self.confirm_delete.as_deref() == Some(k.name.as_str());
                let copied = self.copied.as_deref() == Some(k.name.as_str());
                let desc = div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(muted(
                        format!(
                            "{} · {} · passphrase: {}",
                            k.key_type,
                            k.fingerprint,
                            if k.has_passphrase { "yes" } else { "no" }
                        ),
                        cx,
                    ))
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(t.muted)
                            .font_family("monospace")
                            .whitespace_normal()
                            .overflow_hidden()
                            .child(k.public_key.clone()),
                    )
                    .into_any_element();
                let mut controls = button_row().child(
                    button(
                        ("copy-ssh-key", i),
                        if copied { "Copied" } else { "Copy public key" },
                        Kind::Plain,
                        cx,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| this.copy_public(&copy_name, cx))),
                );
                if self.can_write {
                    controls = controls.child(
                        button(
                            ("delete-ssh-key", i),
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
                    );
                }
                rows.push(
                    settings_row(k.name.clone(), Some(desc), controls, stack).into_any_element(),
                );
            }
        }

        let mut page = div()
            .flex()
            .flex_col()
            .gap_4()
            .child(muted(self.intro(), cx))
            .child(rows_card(rows, cx));
        if !self.can_write {
            page = page.child(muted(
                "Only owners and instance admins change these keys.",
                cx,
            ));
        } else {
            let open_buttons =
                button_row()
                    .child(
                        button(
                            "ssh-generate",
                            "Generate a key",
                            if self.form == Some(Form::Generate) {
                                Kind::Primary
                            } else {
                                Kind::Plain
                            },
                            cx,
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.open_form(Form::Generate, window, cx)
                        })),
                    )
                    .child(
                        button(
                            "ssh-import",
                            "Import a key",
                            if self.form == Some(Form::Import) {
                                Kind::Primary
                            } else {
                                Kind::Plain
                            },
                            cx,
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.open_form(Form::Import, window, cx)
                        })),
                    );
            page = page.child(open_buttons);
            if let Some(form) = self.form {
                let name_row = settings_row(
                    "Name",
                    Some(
                        muted(
                            "Letters, digits, `.`, `_` and `-`. At most 64 characters.",
                            cx,
                        )
                        .into_any_element(),
                    ),
                    div().w(px(320.)).max_w_full().child(self.name.clone()),
                    stack,
                )
                .into_any_element();
                let busy = self.busy;
                let (title, form_rows) = match form {
                    Form::Generate => (
                        "Generate a key",
                        vec![
                            name_row,
                            settings_row(
                                "Passphrase",
                                Some(
                                    muted(
                                        "Optional. The passphrase encrypts the stored key. \
                                         Perry does not store the passphrase. You enter it when \
                                         ssh uses the key.",
                                        cx,
                                    )
                                    .into_any_element(),
                                ),
                                div().w(px(320.)).max_w_full().child(self.pass.clone()),
                                stack,
                            )
                            .into_any_element(),
                            settings_row(
                                "Passphrase again",
                                None,
                                div()
                                    .w(px(320.))
                                    .max_w_full()
                                    .child(self.pass_again.clone()),
                                stack,
                            )
                            .into_any_element(),
                            action_row(
                                "Generate",
                                "The inputs are cleared when you press the button.",
                                "ssh-generate-go",
                                if busy { "Working…" } else { "Generate" },
                                stack,
                                cx,
                                |this, window, cx| this.generate(window, cx),
                            ),
                        ],
                    ),
                    Form::Import => (
                        "Import a key",
                        vec![
                            name_row,
                            settings_row(
                                "Private key",
                                Some(
                                    muted(
                                        "Paste a key in the OpenSSH format. A key with a \
                                         passphrase stays encrypted. Old PEM keys, PuTTY keys \
                                         and keys on a security key are refused.",
                                        cx,
                                    )
                                    .into_any_element(),
                                ),
                                div()
                                    .w(px(420.))
                                    .max_w_full()
                                    .child(self.private_key.clone()),
                                stack,
                            )
                            .into_any_element(),
                            action_row(
                                "Import",
                                "The input is cleared when you press the button.",
                                "ssh-import-go",
                                if busy { "Working…" } else { "Import" },
                                stack,
                                cx,
                                |this, window, cx| this.import(window, cx),
                            ),
                        ],
                    ),
                };
                page = page
                    .child(section_card(title, form_rows, cx))
                    .child(button_row().child(
                        button("ssh-cancel", "Cancel", Kind::Plain, cx).on_click(cx.listener(
                            |this, _, window, cx| {
                                this.close_form(window, cx);
                                cx.notify();
                            },
                        )),
                    ));
            }
        }
        page.children(error_line(&self.error, cx))
    }
}

fn action_row(
    label: &'static str,
    note: &'static str,
    id: &'static str,
    text: &'static str,
    stack: bool,
    cx: &mut Context<SshKeysView>,
    run: fn(&mut SshKeysView, &mut Window, &mut Context<SshKeysView>),
) -> AnyElement {
    settings_row(
        label,
        Some(muted(note, cx).into_any_element()),
        button(id, text, Kind::Primary, cx)
            .on_click(cx.listener(move |this, _, window, cx| run(this, window, cx))),
        stack,
    )
    .into_any_element()
}

#[cfg(test)]
impl SshKeysView {
    pub(crate) fn test_names(&self) -> Vec<String> {
        self.keys
            .ready()
            .map(|k| k.iter().map(|k| k.name.clone()).collect())
            .unwrap_or_default()
    }

    pub(crate) fn test_open(&mut self, import: bool, window: &mut Window, cx: &mut Context<Self>) {
        let form = if import { Form::Import } else { Form::Generate };
        self.open_form(form, window, cx);
    }

    pub(crate) fn test_form_open(&self) -> bool {
        self.form.is_some()
    }

    pub(crate) fn test_fill(
        &mut self,
        name: &str,
        pass: &str,
        again: &str,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.name.update(cx, |i, cx| i.set_text(name, window, cx));
        self.pass.update(cx, |i, cx| i.set_text(pass, window, cx));
        self.pass_again
            .update(cx, |i, cx| i.set_text(again, window, cx));
        self.private_key
            .update(cx, |i, cx| i.set_text(key, window, cx));
    }

    /// The texts of the passphrase inputs and the key input, in this order.
    pub(crate) fn test_secret_texts(&self, cx: &gpui::App) -> [String; 3] {
        [&self.pass, &self.pass_again, &self.private_key].map(|i| i.read(cx).text().to_owned())
    }

    pub(crate) fn test_all_masked(&self, cx: &gpui::App) -> bool {
        [&self.pass, &self.pass_again, &self.private_key]
            .iter()
            .all(|i| i.read(cx).is_masked())
    }

    pub(crate) fn test_generate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.generate(window, cx);
    }

    pub(crate) fn test_import(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.import(window, cx);
    }

    pub(crate) fn test_delete(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.delete(name.to_owned(), window, cx);
    }

    pub(crate) fn test_copy(&mut self, name: &str, cx: &mut Context<Self>) {
        self.copy_public(name, cx);
    }

    pub(crate) fn test_error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub(crate) fn test_load_error(&self) -> Option<&str> {
        match &self.keys {
            Load::Failed(e) => Some(e),
            _ => None,
        }
    }

    pub(crate) fn test_busy(&self) -> bool {
        self.busy
    }
}
