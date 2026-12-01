//! The Extensions page (design-v4 section 6, WI-059): the packages and the options of the pi
//! extensions, for one layer (the Instance layer or one workspace layer).
//!
//! - Discovery comes from `GET /workspaces/{ws}/extensions` (or `GET /extensions?workspace=` for
//!   the Instance page). The runner loads the extensions as a pi session does. A failed
//!   discovery shows its text, and the packages list still works.
//! - The values of the layer come from the real `settings.json` of the layer (the config file
//!   API). A save writes the full file with `If-Match` and keeps every key that the page does
//!   not edit.
//! - One [`SchemaForm`] shows the flag controls (`perryExtensionFlags`) and the settings of the
//!   extensions that have the Perry `package.json` convention. It has one card for each
//!   extension.
//! - A user who cannot change the config files sees the discovery only.

use super::common::{Ctx, Flash, SectionEvent, button_row, card, muted, spawn_op, title};
use super::pi_settings::PiScope;
use crate::model::extensions::{
    Built, PackageState, add_package, build, other_packages, package_source, package_state,
    packages_of, remove_package, set_packages, title_of,
};
use crate::model::schema_form::{parse_layer, serialize};
use crate::model::settings::{CHANGED_BY_SOMEONE_ELSE, error_text, sync_note};
use crate::theme::theme;
use crate::widgets::input::Submitted;
use crate::widgets::schema_form::{FormConfig, FormEvent, SchemaForm};
use crate::widgets::{Kind, TextInput, button};
use gpui::{
    AppContext as _, Context, Entity, EventEmitter, IntoElement, Render, Subscription, Window, div,
    prelude::*, px,
};
use perry_client_core::{ConfigTarget, ConfigWrite, Error};
use perry_protocol::ExtensionsInfo;
use serde_json::Value;

/// The file that the page edits.
const FILE: &str = "settings.json";

enum Phase {
    Loading,
    Ready,
    /// The file is not valid JSON. The page would lose data, so it does not show.
    BadFile(String),
    /// The layer file could not be read.
    Failed(String),
}

enum Discovery {
    Pending,
    Loaded(ExtensionsInfo),
    /// The runner is too old (501).
    Unsupported,
    Failed(String),
}

struct Loaded {
    discovery: Discovery,
    /// The `settings.json` text and revision. The outer `None`: the page did not ask for the
    /// file (the user cannot change the config files). The inner `None`: no such file yet.
    file: Option<Option<(String, u64)>>,
}

pub struct ExtensionsView {
    ctx: Ctx,
    scope: PiScope,
    can_write: bool,
    phase: Phase,
    discovery: Discovery,
    built: Built,
    form: Entity<SchemaForm>,
    loaded_once: bool,
    /// The revision of the file. `None` if the file does not exist (the save creates it).
    revision: Option<u64>,
    /// The `packages` list of the file as loaded, and with the edits.
    file_packages: Vec<Value>,
    packages: Vec<Value>,
    package_input: Entity<TextInput>,
    package_error: Option<String>,
    generation: u64,
    busy: bool,
    error: Option<String>,
    conflict: bool,
    _subs: Vec<Subscription>,
}

impl EventEmitter<SectionEvent> for ExtensionsView {}

impl ExtensionsView {
    pub fn new(
        ctx: Ctx,
        scope: PiScope,
        can_write: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let config = FormConfig {
            here_label: match scope {
                PiScope::Workspace(_) => "This workspace".to_owned(),
                PiScope::Global { .. } => "Instance".to_owned(),
            },
            inherited_label: None,
            group_order: Vec::new(),
            joined: Default::default(),
        };
        let form = cx.new(|cx| SchemaForm::new(config, cx));
        form.update(cx, |f, cx| f.set_can_write(can_write, cx));
        let package_input = cx
            .new(|cx| TextInput::single_line("npm:name, git:host/user/repo, a URL or a path", cx));
        let subs = vec![
            cx.subscribe(&form, |_, _, _: &FormEvent, cx| cx.notify()),
            cx.subscribe_in(
                &package_input,
                window,
                |this, _, _: &Submitted, window, cx| this.add_package(window, cx),
            ),
        ];
        let mut view = Self {
            ctx,
            scope,
            can_write,
            phase: Phase::Loading,
            discovery: Discovery::Pending,
            built: Built::default(),
            form,
            loaded_once: false,
            revision: None,
            file_packages: Vec::new(),
            packages: Vec::new(),
            package_input,
            package_error: None,
            generation: 0,
            busy: false,
            error: None,
            conflict: false,
            _subs: subs,
        };
        view.reload(window, cx);
        view
    }

    pub fn set_can_write(&mut self, can_write: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.can_write != can_write {
            self.can_write = can_write;
            self.form.update(cx, |f, cx| f.set_can_write(can_write, cx));
            // The file is read only for a user who can change it.
            self.reload(window, cx);
        }
    }

    /// `true` if the page has changes that are not saved.
    pub fn is_dirty(&self, cx: &gpui::App) -> bool {
        self.can_write
            && (self.form.read(cx).is_dirty()
                || self.packages != self.file_packages
                || !self.package_input.read(cx).text().trim().is_empty())
    }

    fn target(&self) -> ConfigTarget {
        match self.scope {
            PiScope::Workspace(ws) => ConfigTarget::Workspace(ws),
            PiScope::Global { .. } => ConfigTarget::Global,
        }
    }

    /// Load the discovery and the layer file. The edits of the user stay (they apply on top of
    /// the new file).
    pub fn reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.generation += 1;
        let generation = self.generation;
        let (store, server, target) = (self.ctx.store.clone(), self.ctx.server, self.target());
        let (scope, can_write) = (self.scope, self.can_write);
        spawn_op(
            window,
            cx,
            async move {
                let found = match scope {
                    PiScope::Workspace(ws) => Some(store.extensions(server, ws, None).await),
                    PiScope::Global { schema_workspace } => match schema_workspace {
                        Some(ws) => Some(store.global_extensions(server, ws).await),
                        None => None,
                    },
                };
                let discovery = match found {
                    Some(Ok(info)) => Discovery::Loaded(info),
                    Some(Err(Error::Api { status: 501, .. })) => Discovery::Unsupported,
                    Some(Err(e)) => Discovery::Failed(error_text(&e)),
                    None => Discovery::Failed(
                        "Make a workspace first. The extensions load in the workspace container of a workspace."
                            .to_owned(),
                    ),
                };
                let file = if can_write {
                    let files = store.config_files(server, target).await?;
                    Some(
                        files
                            .into_iter()
                            .find(|f| f.path == FILE)
                            .map(|f| (f.content, f.revision)),
                    )
                } else {
                    None
                };
                Ok(Loaded { discovery, file })
            },
            move |this, result, window, cx| {
                if this.generation != generation {
                    return;
                }
                match result {
                    Ok(loaded) => this.apply(loaded, window, cx),
                    Err(e) => this.phase = Phase::Failed(error_text(&e)),
                }
                cx.notify();
            },
        );
        cx.notify();
    }

    fn apply(&mut self, loaded: Loaded, window: &mut Window, cx: &mut Context<Self>) {
        self.built = match &loaded.discovery {
            Discovery::Loaded(info) => build(info),
            _ => Built::default(),
        };
        self.discovery = loaded.discovery;
        let Some(file) = loaded.file else {
            // A reader: no file, no form.
            self.phase = Phase::Ready;
            return;
        };
        let (text, revision) = match &file {
            Some((content, revision)) => (content.as_str(), Some(*revision)),
            None => ("", None),
        };
        let layer = match parse_layer(text) {
            Ok(layer) => layer,
            Err(message) => {
                self.phase = Phase::BadFile(format!(
                    "{message} Fix settings.json in Config files first."
                ));
                return;
            }
        };
        self.revision = revision;
        self.conflict = false;
        let first = !self.loaded_once;
        self.loaded_once = true;
        // Package edits stay over a reload. A new load without edits takes the file.
        let package_edits = self.packages != self.file_packages;
        self.file_packages = packages_of(&layer);
        if first || !package_edits {
            self.packages = self.file_packages.clone();
        }
        let notes = self
            .built
            .cards
            .iter()
            .map(|c| (c.group.clone(), c.note.clone()))
            .collect();
        let fields = self.built.fields.clone();
        self.form.update(cx, |f, cx| {
            f.set_fields(fields, window, cx);
            f.set_group_notes(notes, cx);
            if first {
                f.set_layer(layer, window, cx);
            } else {
                f.rebase_layer(layer, window, cx);
            }
        });
        self.phase = Phase::Ready;
    }

    fn add_package(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_write {
            return;
        }
        let text = self.package_input.read(cx).text().to_owned();
        match add_package(&mut self.packages, &text) {
            Ok(()) => {
                self.package_error = None;
                self.package_input
                    .update(cx, |i, cx| i.set_text("", window, cx));
            }
            Err(message) => self.package_error = Some(message),
        }
        cx.notify();
    }

    fn remove_package(&mut self, index: usize, cx: &mut Context<Self>) {
        if self.can_write {
            remove_package(&mut self.packages, index);
            self.package_error = None;
            cx.notify();
        }
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy || !self.can_write || !matches!(self.phase, Phase::Ready) {
            return;
        }
        if self.form.read(cx).has_errors() {
            self.error = Some("Fix the fields that show a message. Then save again.".to_owned());
            cx.notify();
            return;
        }
        // A package source that the user wrote and did not add yet would be lost.
        if !self.package_input.read(cx).text().trim().is_empty() {
            self.add_package(window, cx);
            if self.package_error.is_some() {
                return;
            }
        }
        let mut layer = self.form.read(cx).state().settings().clone();
        set_packages(&mut layer, &self.packages);
        let text = serialize(&layer);
        let when = self
            .revision
            .map_or(ConfigWrite::Create, ConfigWrite::Replace);
        self.busy = true;
        self.error = None;
        let (store, server, target) = (self.ctx.store.clone(), self.ctx.server, self.target());
        spawn_op(
            window,
            cx,
            async move {
                store
                    .put_config_file(server, target, FILE, &text, when)
                    .await
            },
            |this, result, window, cx| this.after_save(result, window, cx),
        );
        cx.notify();
    }

    fn after_save(
        &mut self,
        result: perry_client_core::Result<perry_client_core::Synced<perry_protocol::ConfigFile>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.busy = false;
        match result {
            Ok(saved) => {
                self.revision = Some(saved.value.revision);
                self.conflict = false;
                if let Ok(layer) = parse_layer(&saved.value.content) {
                    self.file_packages = packages_of(&layer);
                    self.form
                        .update(cx, |f, cx| f.commit_layer(layer, window, cx));
                }
                let flash = match sync_note(saved.sync, "Extension options") {
                    Some(note) => Flash::Warn(note),
                    None => Flash::Info("Extension options saved.".to_owned()),
                };
                cx.emit(SectionEvent::Flash(flash));
                // The runner dropped its cache with the layer write: list the extensions again.
                self.reload(window, cx);
            }
            Err(e) if e.is_precondition_failed() => self.conflict = true,
            Err(e) => self.error = Some(error_text(&e)),
        }
        cx.notify();
    }

    fn discard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.form.update(cx, |f, cx| f.discard(window, cx));
        self.packages = self.file_packages.clone();
        self.package_input
            .update(cx, |i, cx| i.set_text("", window, cx));
        self.package_error = None;
        self.error = None;
        cx.notify();
    }

    fn render_bar(&self, cx: &mut Context<Self>) -> gpui::Div {
        let dirty = self.is_dirty(cx);
        let mut row = button_row();
        if self.can_write {
            row = row.child(
                button(
                    "ext-save",
                    if self.busy { "Saving…" } else { "Save" },
                    Kind::Primary,
                    cx,
                )
                .on_click(cx.listener(|this, _, window, cx| this.save(window, cx))),
            );
            if dirty {
                row = row.child(
                    button("ext-discard", "Discard changes", Kind::Plain, cx)
                        .on_click(cx.listener(|this, _, window, cx| this.discard(window, cx))),
                );
            }
        }
        row = row.child(
            button("ext-reload", "Reload", Kind::Plain, cx)
                .on_click(cx.listener(|this, _, window, cx| this.reload(window, cx))),
        );
        if dirty {
            row = row.child(muted("Unsaved changes", cx));
        }
        row
    }

    fn render_packages(&self, cx: &mut Context<Self>) -> gpui::Div {
        let t = theme(cx).clone();
        let info = match &self.discovery {
            Discovery::Loaded(info) => Some(info),
            _ => None,
        };
        let state_of = |source: &str| {
            info.map_or(PackageState::Unknown, |i| {
                package_state(&i.packages, source)
            })
        };
        let mut col = card(cx).flex().flex_col().gap_2();
        col = col.child(title("Packages"));
        col = col.child(muted(
            "Pi installs a package that is not installed when a session starts. \
             Perry never runs `pi install` for a layer.",
            cx,
        ));
        if self.packages.is_empty() {
            col = col.child(muted("This layer has no package.", cx));
        }
        for (i, entry) in self.packages.iter().enumerate() {
            let source = package_source(entry).unwrap_or("(an entry with no source)");
            let state = state_of(source);
            let installed = matches!(state, PackageState::Installed(_));
            let mut row = div().flex().flex_row().items_center().gap_2().child(
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .child(div().text_size(px(13.)).child(source.to_owned()))
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(if installed { t.muted } else { t.warn })
                            .child(state.label()),
                    ),
            );
            if self.can_write {
                row = row.child(
                    button(("ext-remove", i), "Remove", Kind::Danger, cx)
                        .on_click(cx.listener(move |this, _, _, cx| this.remove_package(i, cx))),
                );
            }
            col = col.child(row);
        }
        if let Some(info) = info {
            let others = other_packages(info, &self.packages);
            if !others.is_empty() {
                col = col.child(muted("From another layer (read only):", cx));
                for p in others {
                    col = col.child(muted(
                        format!(
                            "{} — {}",
                            p.source,
                            package_state(&info.packages, &p.source).label()
                        ),
                        cx,
                    ));
                }
            }
        }
        if self.can_write {
            col =
                col.child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .child(div().flex_1().child(self.package_input.clone()))
                        .child(button("ext-add", "Add", Kind::Plain, cx).on_click(
                            cx.listener(|this, _, window, cx| this.add_package(window, cx)),
                        )),
                );
        }
        if let Some(message) = &self.package_error {
            col = col.child(
                div()
                    .text_size(px(12.))
                    .text_color(t.error)
                    .child(message.clone()),
            );
        }
        col
    }

    /// The extensions part: errors, the cards with options, and the extensions with no option.
    fn render_extensions(&self, cx: &mut Context<Self>) -> gpui::Div {
        let t = theme(cx).clone();
        let mut col = div().flex().flex_col().gap_4();
        let info = match &self.discovery {
            Discovery::Pending => return col.child(muted("Loading the extensions…", cx)),
            Discovery::Unsupported => {
                return col.child(muted(
                    "Recreate the workspace container to see the extensions. This container is too old.",
                    cx,
                ));
            }
            Discovery::Failed(message) => {
                return col.child(
                    div()
                        .text_size(px(12.))
                        .text_color(t.error)
                        .child(format!("The extensions could not be listed: {message}")),
                );
            }
            Discovery::Loaded(info) => info,
        };
        col = col.child(title("Extensions"));
        for issue in &info.errors {
            let place = if issue.path.is_empty() {
                String::new()
            } else {
                format!("{}: ", issue.path)
            };
            col = col.child(
                div()
                    .text_size(px(12.))
                    .text_color(t.error)
                    .child(format!("Error: {place}{}", issue.message)),
            );
        }
        for issue in &info.warnings {
            col = col.child(
                div()
                    .text_size(px(12.))
                    .text_color(t.warn)
                    .child(format!("Warning: {}: {}", issue.path, issue.message)),
            );
        }
        if info.extensions.is_empty() && info.errors.is_empty() {
            col = col.child(muted("No extension loads here.", cx));
        }
        if self.can_write {
            if !self.built.fields.is_empty() {
                col = col.child(self.form.clone());
            }
        } else {
            // A reader sees what each extension offers.
            for ext in info.extensions.iter().filter(|e| !e.bundled) {
                let mut card = card(cx).flex().flex_col().gap_1();
                card = card
                    .child(title(&title_of(ext)))
                    .child(muted(crate::model::extensions::note_of(ext), cx));
                for flag in &ext.flags {
                    card = card.child(muted(
                        format!(
                            "--{}: {}",
                            flag.name,
                            flag.description.as_deref().unwrap_or("A flag.")
                        ),
                        cx,
                    ));
                }
                col = col.child(card);
            }
        }
        if self.can_write && !self.built.plain.is_empty() {
            let mut card = card(cx).flex().flex_col().gap_1();
            card = card.child(title("Extensions without options"));
            for ext in &self.built.plain {
                let label = if ext.bundled {
                    format!("{} (part of the container image)", title_of(ext))
                } else {
                    title_of(ext)
                };
                card = card
                    .child(div().text_size(px(13.)).child(label))
                    .child(muted(crate::model::extensions::note_of(ext), cx));
            }
            col = col.child(card);
        }
        col
    }
}

impl Render for ExtensionsView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx).clone();
        let mut col = div().flex().flex_col().gap_4();
        match &self.phase {
            Phase::Loading => return col.child(muted("Loading…", cx)),
            Phase::Failed(message) => {
                return col
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(t.error)
                            .child(message.clone()),
                    )
                    .child(
                        button_row().child(
                            button("ext-retry", "Retry", Kind::Plain, cx).on_click(
                                cx.listener(|this, _, window, cx| this.reload(window, cx)),
                            ),
                        ),
                    );
            }
            Phase::BadFile(message) => {
                return col.child(
                    div()
                        .text_size(px(12.))
                        .text_color(t.error)
                        .child(message.clone()),
                );
            }
            Phase::Ready => {}
        }
        col = col
            .child(self.render_bar(cx))
            .child(muted(
                "Changes apply to new sessions. Use /reload in a session to apply them there.",
                cx,
            ))
            .child(muted(
                match self.scope {
                    PiScope::Workspace(_) => {
                        "Values that you set here replace the Instance values. \
                         The page does not show the Instance values."
                    }
                    PiScope::Global { .. } => {
                        "These values are the Instance defaults. The extensions are the ones \
                         that load in the workspace that is open now."
                    }
                },
                cx,
            ))
            .when(!self.can_write, |d| {
                d.child(muted(
                    "You can see the extensions, but you cannot change them.",
                    cx,
                ))
            });
        if self.conflict {
            col =
                col.child(
                    card(cx)
                        .child(
                            div()
                                .text_color(t.warn)
                                .child(format!("{CHANGED_BY_SOMEONE_ELSE} Your changes are kept.")),
                        )
                        .child(button_row().child(
                            button("ext-reload-conflict", "Reload", Kind::Primary, cx).on_click(
                                cx.listener(|this, _, window, cx| this.reload(window, cx)),
                            ),
                        )),
                );
        }
        if let Some(error) = &self.error {
            col = col.child(
                div()
                    .text_size(px(12.))
                    .text_color(t.error)
                    .child(error.clone()),
            );
        }
        col.child(self.render_packages(cx))
            .child(self.render_extensions(cx))
    }
}

#[cfg(test)]
impl ExtensionsView {
    pub(crate) fn test_form(&self) -> Entity<SchemaForm> {
        self.form.clone()
    }

    pub(crate) fn test_ready(&self) -> bool {
        matches!(self.phase, Phase::Ready)
    }

    pub(crate) fn test_unsupported(&self) -> bool {
        matches!(self.discovery, Discovery::Unsupported)
    }

    pub(crate) fn test_discovery_error(&self) -> Option<String> {
        match &self.discovery {
            Discovery::Failed(m) => Some(m.clone()),
            Discovery::Loaded(i) => i.errors.first().map(|e| e.message.clone()),
            _ => None,
        }
    }

    pub(crate) fn test_packages(&self) -> Vec<Value> {
        self.packages.clone()
    }

    pub(crate) fn test_set_package_text(
        &mut self,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.package_input
            .update(cx, |i, cx| i.set_text(text, window, cx));
    }

    pub(crate) fn test_add_package(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.add_package(window, cx);
    }

    pub(crate) fn test_remove_package(&mut self, index: usize, cx: &mut Context<Self>) {
        self.remove_package(index, cx);
    }

    pub(crate) fn test_package_error(&self) -> Option<&str> {
        self.package_error.as_deref()
    }

    pub(crate) fn test_save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.save(window, cx);
    }

    pub(crate) fn test_busy(&self) -> bool {
        self.busy
    }

    pub(crate) fn test_conflict(&self) -> bool {
        self.conflict
    }

    pub(crate) fn test_error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub(crate) fn test_reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.reload(window, cx);
    }

    pub(crate) fn test_discard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.discard(window, cx);
    }
}
