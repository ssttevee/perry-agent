//! The Model providers page (WI-139): add, change and remove a custom model provider (for
//! example a local OpenAI-compatible server) in the `models.json` of one layer.
//!
//! - The page reads and writes the real `models.json` of the layer (the config file API). It
//!   changes only `providers.<id>` and keeps all other content (see `model::providers`).
//! - The API key is the secret `provider.<id>` of the layer. Perry puts it into `auth.json`, and
//!   pi uses it before an `apiKey` of `models.json`. The server never sends a key back, so the
//!   page shows only that a key is set.
//! - Pi lists the models of a provider only when the provider has a key (WI-140). For a server
//!   that needs no key, the form has the choice "No key needed": the page then writes the
//!   placeholder `apiKey` (`NO_KEY`) into the file. A provider that has no key at all gets a
//!   warning and a one-click fix. An `apiKey` that the user wrote stays as it is.
//! - "List models" asks the runner of a workspace to call `GET <base url>/models`. The runner
//!   can reach hosts that this app cannot. The page sends a key that the user typed only when
//!   the user turns on "Send the key". It never sends a stored key.
//! - A provider can discover its models (WI-141): the page then writes `perry-providers.json`
//!   (see `model::discovery`) and not `models.json`. The Perry pi extension reads that file. The
//!   form has the defaults of the provider, the id filters and the overrides of single models.
//!   Each file has its own revision.
//! - A save writes with `If-Match`. On a 412 the edits stay and the user loads the file again.

use super::common::{
    Ctx, Flash, Load, SectionEvent, button_row, card, choice, load_state, muted, rows_card,
    rows_stack, section_card, settings_row, spawn_op, title,
};
use super::pi_settings::PiScope;
use crate::model::discovery::{
    DiscoveryFile, DiscoverySettings, FILE_NAME as DISCOVERY_FILE, default_exclude_text, preview,
};
use crate::model::providers::{
    API_TYPES, FileApiKey, KeyChoice, ModelForm, ModelsFile, ProviderForm, add_models, check,
    headers_text, is_valid_provider_id, parse_headers, secret_name,
};
use crate::model::settings::{CHANGED_BY_SOMEONE_ELSE, error_text, sync_note};
use crate::theme::theme;
use crate::views::dialogs::error_line;
use crate::widgets::{Kind, TextInput, button};
use gpui::{
    AnyElement, AppContext as _, Context, Entity, EventEmitter, IntoElement, Render, Window, div,
    prelude::*, px,
};
use perry_client_core::{ConfigTarget, ConfigWrite, Error};
use perry_protocol::WorkspaceId;

/// The file that the page edits.
const FILE: &str = "models.json";

/// The API type of a new provider.
const DEFAULT_API: &str = "openai-completions";

/// The text of the warning for a provider that has no key. Pi lists no model for it.
const NO_KEY_WARNING: &str = "Pi shows no models for this provider until it has a key.";

/// When a change applies. It follows the config layers (design section 10) and the restart of
/// an idle pi process by the runner (WI-140).
const APPLY_NOTE: &str = "New sessions use the change at once. A session that is idle restarts \
                          its pi before the next prompt. A session that works now uses the \
                          change at the next prompt after its turn (or after /reload).";

enum Phase {
    Loading,
    Ready,
    /// A load failed. The text is for the user.
    Failed(String),
    /// The file is not valid. The page must not write it.
    BadFile(String),
}

/// One model row of the form.
struct ModelRow {
    /// The id of the model in the file. Empty for a new row.
    source_id: String,
    id: Entity<TextInput>,
    name: Entity<TextInput>,
    context_window: Entity<TextInput>,
    max_tokens: Entity<TextInput>,
    reasoning: bool,
    image_input: bool,
}

/// The inputs that only a provider with discovery has.
struct DiscoveryInputs {
    context_window: Entity<TextInput>,
    max_tokens: Entity<TextInput>,
    include: Entity<TextInput>,
    exclude: Entity<TextInput>,
    reasoning: bool,
    image_input: bool,
}

/// The form of one provider.
struct Editor {
    is_new: bool,
    /// The revision of the file that the form comes from. A save needs the same revision as
    /// the page has now: after a reload that found a newer file, the form is out of date.
    base_revision: Option<u64>,
    /// The same for `perry-providers.json`. A discovery form needs this one.
    base_disc_revision: Option<u64>,
    /// `Some` for a provider that discovers its models. Then `models` are the overrides.
    discovery: Option<DiscoveryInputs>,
    /// The values when the form opened. A form that equals them is not dirty.
    baseline: ProviderForm,
    id: Entity<TextInput>,
    name: Entity<TextInput>,
    base_url: Entity<TextInput>,
    api: String,
    headers: Entity<TextInput>,
    key: Entity<TextInput>,
    models: Vec<ModelRow>,
    /// Send the key that the user typed with "List models".
    send_key: bool,
    /// The ids that the endpoint listed, each with its pick state.
    listed: Option<Load<Vec<(String, bool)>>>,
    /// The `apiKey` that the file has for this provider. The page keeps one that it did not write.
    file_key: FileApiKey,
    /// Does the server need a key?
    key_choice: KeyChoice,
}

pub struct ProvidersView {
    ctx: Ctx,
    scope: PiScope,
    can_write: bool,
    /// The user can set and remove secrets of this layer.
    can_secrets: bool,
    phase: Phase,
    file: Option<ModelsFile>,
    /// The revision of the file. `None` if the file does not exist (the save creates it).
    revision: Option<u64>,
    /// `perry-providers.json` of the layer, and its revision.
    disc: Option<DiscoveryFile>,
    disc_revision: Option<u64>,
    /// The names of the secrets of the layer.
    secrets: Load<Vec<String>>,
    /// The providers of the Instance `models.json`. Only a workspace page has them, and only
    /// when the user can read the Instance files (the read is best effort). They apply to the
    /// workspace too, and a provider with the same id in the workspace file replaces them.
    inherited: Vec<ProviderForm>,
    generation: u64,
    editor: Option<Editor>,
    /// The provider to remove, with `true` if it is in `perry-providers.json`. The same id can be
    /// in both files when a user wrote it by hand, so the row decides which file changes.
    confirm_remove: Option<(String, bool)>,
    confirm_remove_key: bool,
    /// Counts the forms and the list calls. A list answer for an older count is dropped.
    list_epoch: u64,
    busy: bool,
    error: Option<String>,
    conflict: bool,
}

impl EventEmitter<SectionEvent> for ProvidersView {}

impl ProvidersView {
    pub fn new(
        ctx: Ctx,
        scope: PiScope,
        can_write: bool,
        can_secrets: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut view = Self {
            ctx,
            scope,
            can_write,
            can_secrets,
            phase: Phase::Loading,
            file: None,
            revision: None,
            disc: None,
            disc_revision: None,
            secrets: Load::Loading,
            inherited: Vec::new(),
            generation: 0,
            editor: None,
            confirm_remove: None,
            confirm_remove_key: false,
            list_epoch: 0,
            busy: false,
            error: None,
            conflict: false,
        };
        view.reload(window, cx);
        view
    }

    pub fn set_access(
        &mut self,
        can_write: bool,
        can_secrets: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let secrets_changed = self.can_secrets != can_secrets;
        if self.can_write != can_write || secrets_changed {
            self.can_write = can_write;
            self.can_secrets = can_secrets;
            if !can_secrets && let Some(editor) = &self.editor {
                editor.key.update(cx, |i, cx| i.set_text("", window, cx));
            }
            if secrets_changed {
                self.reload(window, cx);
            }
            cx.notify();
        }
    }

    /// `true` if the form has edits that are not saved, or a key that is not sent.
    pub fn is_dirty(&self, cx: &gpui::App) -> bool {
        let Some(editor) = &self.editor else {
            return false;
        };
        if !editor.key.read(cx).text().is_empty() {
            return true;
        }
        self.form_values(editor, cx).0 != editor.baseline
    }

    /// Close the open confirm, or the form when it has no edits (`Escape`). Returns `true` if
    /// something closed. A form with edits stays, like the other pages.
    pub fn dismiss(&mut self, cx: &mut Context<Self>) -> bool {
        let closed = if self.confirm_remove.take().is_some() || self.confirm_remove_key {
            self.confirm_remove_key = false;
            true
        } else if self.editor.is_some() && !self.is_dirty(cx) {
            self.editor = None;
            true
        } else {
            false
        };
        if closed {
            self.error = None;
            cx.notify();
        }
        closed
    }

    /// Drop the key that the user typed. The settings pane calls this when the user leaves
    /// the section.
    pub fn clear_value(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(editor) = &self.editor {
            editor.key.update(cx, |i, cx| i.set_text("", window, cx));
        }
        cx.notify();
    }

    fn target(&self) -> ConfigTarget {
        match self.scope {
            PiScope::Workspace(ws) => ConfigTarget::Workspace(ws),
            PiScope::Global { .. } => ConfigTarget::Global,
        }
    }

    /// The workspace whose runner lists the models.
    fn runner_workspace(&self) -> Option<WorkspaceId> {
        match self.scope {
            PiScope::Workspace(ws) => Some(ws),
            PiScope::Global { schema_workspace } => schema_workspace,
        }
    }

    pub fn reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.generation += 1;
        let generation = self.generation;
        let (store, server, target) = (self.ctx.store.clone(), self.ctx.server, self.target());
        let global = matches!(self.scope, PiScope::Global { .. });
        let ws = self.runner_workspace();
        let want_secrets = self.can_secrets;
        spawn_op(
            window,
            cx,
            async move {
                let files = store.config_files(server, target).await?;
                let find = |name: &str| {
                    files
                        .iter()
                        .find(|f| f.path == name)
                        .map(|f| (f.content.clone(), f.revision))
                };
                let file = find(FILE);
                let disc = find(DISCOVERY_FILE);
                let secrets = if !want_secrets {
                    Vec::new()
                } else if global {
                    store.global_secrets(server).await?
                } else if let Some(ws) = ws {
                    store.secrets(server, ws).await?
                } else {
                    Vec::new()
                };
                let names = secrets.into_iter().map(|s| s.name).collect();
                // The Instance providers apply to a workspace. The read can fail for a user
                // who is no admin. Then the page shows none.
                let inherited = if global {
                    Vec::new()
                } else {
                    store
                        .config_files(server, ConfigTarget::Global)
                        .await
                        .ok()
                        .and_then(|files| files.into_iter().find(|f| f.path == FILE))
                        .and_then(|f| ModelsFile::parse(&f.content).ok())
                        .map(|m| {
                            m.provider_ids()
                                .iter()
                                .filter_map(|id| m.provider(id))
                                .collect()
                        })
                        .unwrap_or_default()
                };
                Ok((file, disc, names, inherited))
            },
            move |this, result, _, cx| {
                if this.generation != generation {
                    return;
                }
                match result {
                    Ok((file, disc, names, inherited)) => {
                        this.secrets = Load::Ready(names);
                        this.inherited = inherited;
                        this.apply_file(file, disc);
                    }
                    Err(e) => this.phase = Phase::Failed(error_text(&e)),
                }
                cx.notify();
            },
        );
        cx.notify();
    }

    fn apply_file(&mut self, file: Option<(String, u64)>, disc: Option<(String, u64)>) {
        let split = |f: &Option<(String, u64)>| match f {
            Some((content, revision)) => (content.clone(), Some(*revision)),
            None => (String::new(), None),
        };
        let (text, revision) = split(&file);
        let (disc_text, disc_revision) = split(&disc);
        match (ModelsFile::parse(&text), DiscoveryFile::parse(&disc_text)) {
            (Ok(parsed), Ok(disc_parsed)) => {
                self.file = Some(parsed);
                self.revision = revision;
                self.disc = Some(disc_parsed);
                self.disc_revision = disc_revision;
                // A form that comes from an older file stays, but it cannot be saved.
                self.conflict = self.editor.as_ref().is_some_and(|e| {
                    if e.discovery.is_some() {
                        e.base_disc_revision != disc_revision
                    } else {
                        e.base_revision != revision
                    }
                });
                self.phase = Phase::Ready;
            }
            (models, disc_result) => {
                self.file = None;
                self.disc = None;
                self.editor = None;
                let (message, name) = match (models, disc_result) {
                    (Err(m), _) => (m, FILE),
                    (_, Err(m)) => (m, DISCOVERY_FILE),
                    _ => unreachable!("both files parsed"),
                };
                self.phase = Phase::BadFile(format!("{message} Fix {name} in Config files first."));
            }
        }
    }

    /// `true` if the page knows the secrets of its layer. A user without the secret right, or a
    /// failed load, does not know them: the page then makes no claim that a key is missing.
    fn secrets_known(&self) -> bool {
        self.can_secrets && self.secrets.ready().is_some()
    }

    /// `true` if pi will show no models for the provider: no `apiKey` in the file and no secret
    /// of this layer. A global secret (for a workspace page) or a pi login can still give a key,
    /// so this can be a false alarm. The text of the warning says so.
    fn lacks_key(&self, id: &str) -> bool {
        self.secrets_known()
            && !self.key_is_set(id)
            && self
                .file
                .as_ref()
                .is_some_and(|f| f.api_key_state(id) == FileApiKey::Missing)
    }

    fn key_is_set(&self, id: &str) -> bool {
        self.secrets
            .ready()
            .is_some_and(|names| names.contains(&secret_name(id)))
    }

    // ---- the form ----

    fn model_row(form: &ModelForm, window: &mut Window, cx: &mut Context<Self>) -> ModelRow {
        let input = |placeholder: &str, text: &str, window: &mut Window, cx: &mut Context<Self>| {
            let e = cx.new(|cx| TextInput::single_line(placeholder, cx));
            e.update(cx, |i, cx| i.set_text(text, window, cx));
            e
        };
        ModelRow {
            source_id: form.source_id.clone(),
            id: input("Model id", &form.id, window, cx),
            name: input("Display name (optional)", &form.name, window, cx),
            context_window: input("Context window (128000)", &form.context_window, window, cx),
            max_tokens: input("Max output tokens (16384)", &form.max_tokens, window, cx),
            reasoning: form.reasoning,
            image_input: form.image_input,
        }
    }

    fn open_editor(
        &mut self,
        form: ProviderForm,
        is_new: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let input = |placeholder: &str, text: &str, window: &mut Window, cx: &mut Context<Self>| {
            let e = cx.new(|cx| TextInput::single_line(placeholder, cx));
            e.update(cx, |i, cx| i.set_text(text, window, cx));
            e
        };
        let headers = cx.new(|cx| TextInput::multiline("Name: value (one on each line)", 3, cx));
        headers.update(cx, |i, cx| {
            i.set_text(&headers_text(&form.headers), window, cx)
        });
        let key = cx.new(|cx| {
            let mut i = TextInput::single_line("The key (it is not shown again)", cx);
            i.set_masked(true, cx);
            i
        });
        let models = form
            .models
            .iter()
            .map(|m| Self::model_row(m, window, cx))
            .collect();
        let file_key = self
            .file
            .as_ref()
            .map_or(FileApiKey::Missing, |f| f.api_key_state(&form.id));
        let discovery = form.discovery.as_ref().map(|d| DiscoveryInputs {
            context_window: input("Context window (128000)", &d.context_window, window, cx),
            max_tokens: input("Max output tokens (16384)", &d.max_tokens, window, cx),
            include: input("All ids", &d.include, window, cx),
            exclude: input("No ids", &d.exclude, window, cx),
            reasoning: d.reasoning,
            image_input: d.image_input,
        });
        self.list_epoch += 1;
        self.editor = Some(Editor {
            is_new,
            base_revision: self.revision,
            base_disc_revision: self.disc_revision,
            discovery,
            id: input("llm", &form.id, window, cx),
            name: input("Display name (optional)", &form.name, window, cx),
            base_url: input("http://llm.example.org/v1", &form.base_url, window, cx),
            api: form.api.clone(),
            headers,
            key,
            models,
            send_key: false,
            listed: None,
            file_key,
            key_choice: form.key_choice,
            baseline: form,
        });
        self.error = None;
        self.conflict = false;
        self.confirm_remove = None;
        cx.notify();
    }

    /// A new provider. `discover`: the models come from the endpoint (the default of the page).
    fn new_provider(&mut self, discover: bool, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_write || !matches!(self.phase, Phase::Ready) {
            return;
        }
        let form = ProviderForm {
            api: DEFAULT_API.to_owned(),
            discovery: discover.then(|| DiscoverySettings {
                exclude: default_exclude_text(),
                ..DiscoverySettings::default()
            }),
            ..ProviderForm::default()
        };
        self.open_editor(form, true, window, cx);
    }

    fn edit_provider(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let form = self
            .disc
            .as_ref()
            .and_then(|d| d.provider(id))
            .or_else(|| self.file.as_ref().and_then(|f| f.provider(id)));
        let Some(form) = form else {
            return;
        };
        self.open_editor(form, false, window, cx);
    }

    /// The values of the inputs, and the text for the user when the headers do not parse.
    fn form_values(&self, editor: &Editor, cx: &gpui::App) -> (ProviderForm, Option<String>) {
        let text = |e: &Entity<TextInput>| e.read(cx).text().to_owned();
        let mut form = ProviderForm {
            id: if editor.is_new {
                text(&editor.id).trim().to_owned()
            } else {
                editor.baseline.id.clone()
            },
            name: text(&editor.name),
            base_url: text(&editor.base_url),
            api: editor.api.clone(),
            headers: Vec::new(),
            models: editor
                .models
                .iter()
                .map(|m| ModelForm {
                    source_id: m.source_id.clone(),
                    id: text(&m.id),
                    name: text(&m.name),
                    context_window: text(&m.context_window),
                    max_tokens: text(&m.max_tokens),
                    reasoning: m.reasoning,
                    image_input: m.image_input,
                })
                .collect(),
            key_choice: editor.key_choice,
            discovery: editor.discovery.as_ref().map(|d| DiscoverySettings {
                context_window: text(&d.context_window),
                max_tokens: text(&d.max_tokens),
                reasoning: d.reasoning,
                image_input: d.image_input,
                include: text(&d.include),
                exclude: text(&d.exclude),
            }),
        };
        match parse_headers(&text(&editor.headers)) {
            Ok(headers) => {
                form.headers = headers;
                (form, None)
            }
            Err(message) => (form, Some(message)),
        }
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy || !self.can_write || !matches!(self.phase, Phase::Ready) {
            return;
        }
        let (Some(editor), Some(file), Some(disc)) = (&self.editor, &self.file, &self.disc) else {
            return;
        };
        let discovery = editor.discovery.is_some();
        let stale = if discovery {
            editor.base_disc_revision != self.disc_revision
        } else {
            editor.base_revision != self.revision
        };
        if stale {
            self.conflict = true;
            cx.notify();
            return;
        }
        let (form, problem) = self.form_values(editor, cx);
        if let Some(message) = problem {
            self.error = Some(message);
            cx.notify();
            return;
        }
        // A provider id is in one file only. A discovery provider is checked here, because
        // `check` knows only `models.json`.
        let problem = if discovery {
            let used = |id: &str| {
                file.provider_ids()
                    .iter()
                    .chain(&disc.provider_ids())
                    .any(|i| i == id)
            };
            if editor.is_new && !is_valid_provider_id(&form.id) {
                Some(
                    "Enter a provider id with lower case letters, digits, `-`, `.` and `_`."
                        .to_owned(),
                )
            } else if editor.is_new && used(&form.id) {
                Some(format!(
                    "There is a provider with the id {} already.",
                    form.id
                ))
            } else {
                check(&form, false, file)
            }
        } else if editor.is_new && disc.provider_ids().contains(&form.id) {
            Some(format!(
                "There is a provider with the id {} already.",
                form.id
            ))
        } else {
            check(&form, editor.is_new, file)
        };
        if let Some(message) = problem {
            self.error = Some(message);
            cx.notify();
            return;
        }
        let key = editor.key.read(cx).text().to_owned();
        if !key.is_empty() && !self.can_secrets {
            self.error = Some("You cannot set secrets. Clear the key field.".to_owned());
            cx.notify();
            return;
        }
        if !key.is_empty() && form.key_choice == KeyChoice::NoKey {
            self.error =
                Some("Clear the key field, or choose that the server needs a key.".to_owned());
            cx.notify();
            return;
        }
        let (file_name, text, revision) = if discovery {
            let mut next = disc.clone();
            next.set_provider(&form);
            (DISCOVERY_FILE, next.to_text(), self.disc_revision)
        } else {
            let mut next = file.clone();
            next.set_provider(&form);
            (FILE, next.to_text(), self.revision)
        };
        let when = revision.map_or(ConfigWrite::Create, ConfigWrite::Replace);
        // Clear the key input now. The value then lives only in the request.
        if !key.is_empty() {
            editor.key.update(cx, |i, cx| i.set_text("", window, cx));
        }
        self.busy = true;
        self.error = None;
        let (store, server, target) = (self.ctx.store.clone(), self.ctx.server, self.target());
        let global = matches!(self.scope, PiScope::Global { .. });
        let ws = self.runner_workspace();
        let name = secret_name(&form.id);
        let id = form.id.clone();
        spawn_op(
            window,
            cx,
            async move {
                let saved = store
                    .put_config_file(server, target, file_name, &text, when)
                    .await?;
                // The file is saved. A failed key is a second result.
                let key_result = if key.is_empty() {
                    None
                } else if global {
                    Some(
                        store
                            .put_global_secret(server, &name, &key)
                            .await
                            .map(|s| s.sync),
                    )
                } else if let Some(ws) = ws {
                    Some(
                        store
                            .put_secret(server, ws, &name, &key)
                            .await
                            .map(|s| s.sync),
                    )
                } else {
                    None
                };
                Ok((saved, key_result))
            },
            move |this, result, window, cx| this.after_save(&id, result, window, cx),
        );
        cx.notify();
    }

    #[allow(clippy::type_complexity)]
    fn after_save(
        &mut self,
        id: &str,
        result: perry_client_core::Result<(
            perry_client_core::Synced<perry_protocol::ConfigFile>,
            Option<perry_client_core::Result<perry_client_core::SyncState>>,
        )>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.busy = false;
        match result {
            Ok((saved, key_result)) => {
                let mut notes = Vec::new();
                match sync_note(saved.sync, "Provider") {
                    Some(note) => notes.push(note),
                    None => notes.push(format!("Provider {id} saved.")),
                }
                let mut warn = sync_note(saved.sync, "Provider").is_some();
                match key_result {
                    Some(Ok(sync)) => {
                        if let Some(note) = sync_note(sync, "Key") {
                            notes.push(note);
                            warn = true;
                        } else {
                            notes.push("The key is set.".to_owned());
                        }
                    }
                    Some(Err(e)) => {
                        notes.push(format!(
                            "The key was not saved: {} Enter it again.",
                            error_text(&e)
                        ));
                        warn = true;
                    }
                    None => {}
                }
                notes.push(APPLY_NOTE.to_owned());
                let text = notes.join(" ");
                cx.emit(SectionEvent::Flash(if warn {
                    Flash::Warn(text)
                } else {
                    Flash::Info(text)
                }));
                self.editor = None;
                self.reload(window, cx);
            }
            Err(e) if e.is_precondition_failed() => self.conflict = true,
            Err(e) => self.error = Some(error_text(&e)),
        }
        cx.notify();
    }

    fn remove_provider(
        &mut self,
        id: String,
        in_disc: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.busy || !self.can_write {
            return;
        }
        let (Some(file), Some(disc)) = (&self.file, &self.disc) else {
            return;
        };
        let (file_name, text, revision) = if in_disc {
            let mut next = disc.clone();
            if !next.remove_provider(&id) {
                return;
            }
            (DISCOVERY_FILE, next.to_text(), self.disc_revision)
        } else {
            let mut next = file.clone();
            if !next.remove_provider(&id) {
                return;
            }
            (FILE, next.to_text(), self.revision)
        };
        let when = revision.map_or(ConfigWrite::Create, ConfigWrite::Replace);
        self.confirm_remove = None;
        self.busy = true;
        self.error = None;
        let (store, server, target) = (self.ctx.store.clone(), self.ctx.server, self.target());
        spawn_op(
            window,
            cx,
            async move {
                store
                    .put_config_file(server, target, file_name, &text, when)
                    .await
            },
            move |this, result, window, cx| {
                this.busy = false;
                match result {
                    Ok(saved) => {
                        let flash = match sync_note(saved.sync, "Provider") {
                            Some(note) => Flash::Warn(note),
                            None => Flash::Info(format!(
                                "Provider {id} removed. Its key secret stays; delete it on the \
                                 Secrets page if you do not need it."
                            )),
                        };
                        cx.emit(SectionEvent::Flash(flash));
                        match &mut this.editor {
                            Some(e) if e.baseline.id == id => this.editor = None,
                            // Our own write: the open form of another provider is current.
                            Some(e) if in_disc => e.base_disc_revision = Some(saved.value.revision),
                            Some(e) => e.base_revision = Some(saved.value.revision),
                            None => {}
                        }
                        this.reload(window, cx);
                    }
                    Err(e) if e.is_precondition_failed() => this.conflict = true,
                    Err(e) => this.error = Some(error_text(&e)),
                }
                cx.notify();
            },
        );
        cx.notify();
    }

    /// The one-click fix for a provider that has no key: choose "No key needed" and save. It
    /// writes only the placeholder `apiKey` and keeps all other content of the file.
    fn use_no_key(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        // An open form has edits and a base revision. The fix would make them out of date, so
        // it needs a closed form. The list hides the button while a form is open.
        if self.busy
            || !self.can_write
            || self.editor.is_some()
            || !matches!(self.phase, Phase::Ready)
        {
            return;
        }
        let Some(file) = &self.file else {
            return;
        };
        let mut next = file.clone();
        // Only the placeholder changes. This does not rewrite the other fields of the provider.
        if !next.add_placeholder_key(&id) {
            return;
        }
        let text = next.to_text();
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
            move |this, result, window, cx| {
                this.busy = false;
                match result {
                    Ok(saved) => {
                        let pending = sync_note(saved.sync, "Provider");
                        let head = pending
                            .clone()
                            .unwrap_or_else(|| format!("Provider {id} saved with no key."));
                        let text = format!("{head} {APPLY_NOTE}");
                        cx.emit(SectionEvent::Flash(if pending.is_some() {
                            Flash::Warn(text)
                        } else {
                            Flash::Info(text)
                        }));
                        this.reload(window, cx);
                    }
                    Err(e) if e.is_precondition_failed() => this.conflict = true,
                    Err(e) => this.error = Some(error_text(&e)),
                }
                cx.notify();
            },
        );
        cx.notify();
    }

    fn remove_key(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy || !self.can_secrets {
            return;
        }
        self.confirm_remove_key = false;
        self.busy = true;
        self.error = None;
        let (store, server) = (self.ctx.store.clone(), self.ctx.server);
        let global = matches!(self.scope, PiScope::Global { .. });
        let ws = self.runner_workspace();
        let name = secret_name(&id);
        spawn_op(
            window,
            cx,
            async move {
                if global {
                    store.delete_global_secret(server, &name).await
                } else if let Some(ws) = ws {
                    store.delete_secret(server, ws, &name).await
                } else {
                    Ok(perry_client_core::SyncState::Ok)
                }
            },
            move |this, result, window, cx| {
                this.busy = false;
                match result {
                    Ok(sync) => {
                        let flash = match sync_note(sync, "Deletion") {
                            Some(note) => Flash::Warn(note),
                            None => Flash::Info(format!("The key of {id} is removed.")),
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

    // ---- list models ----

    fn list_models(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ws) = self.runner_workspace() else {
            return;
        };
        let Some(editor) = &mut self.editor else {
            return;
        };
        let base_url = editor.base_url.read(cx).text().trim().to_owned();
        if !(base_url.starts_with("http://") || base_url.starts_with("https://")) {
            self.error = Some("Enter a base URL that starts with http:// or https://.".to_owned());
            cx.notify();
            return;
        }
        let typed = editor.key.read(cx).text().to_owned();
        let key = (editor.send_key && !typed.is_empty()).then_some(typed);
        editor.listed = Some(Load::Loading);
        self.list_epoch += 1;
        let epoch = self.list_epoch;
        self.error = None;
        let (store, server) = (self.ctx.store.clone(), self.ctx.server);
        spawn_op(
            window,
            cx,
            async move {
                store
                    .provider_models(server, ws, &base_url, key.as_deref())
                    .await
            },
            move |this, result, _, cx| {
                if this.list_epoch != epoch {
                    return;
                }
                let Some(editor) = &mut this.editor else {
                    return;
                };
                editor.listed = Some(match result {
                    Ok(ids) => Load::Ready(ids.into_iter().map(|id| (id, false)).collect()),
                    Err(Error::Api { status: 501, .. }) => Load::Failed(
                        "The workspace container is too old to list models. Recreate it, or \
                         type the model ids."
                            .to_owned(),
                    ),
                    Err(e) => {
                        Load::Failed(format!("{} You can type the model ids.", error_text(&e)))
                    }
                });
                cx.notify();
            },
        );
        cx.notify();
    }

    /// Add the picked ids of the list to the model rows.
    fn add_picked(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = &self.editor else {
            return;
        };
        let Some(Load::Ready(listed)) = &editor.listed else {
            return;
        };
        let picked: Vec<String> = listed
            .iter()
            .filter(|(_, on)| *on)
            .map(|(id, _)| id.clone())
            .collect();
        let (mut form, _) = self.form_values(editor, cx);
        add_models(&mut form.models, &picked);
        let rows: Vec<ModelRow> = form
            .models
            .iter()
            .map(|m| Self::model_row(m, window, cx))
            .collect();
        if let Some(editor) = &mut self.editor {
            editor.models = rows;
            if let Some(Load::Ready(listed)) = &mut editor.listed {
                for (_, on) in listed.iter_mut() {
                    *on = false;
                }
            }
        }
        cx.notify();
    }

    fn add_model_row(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let row = Self::model_row(&ModelForm::default(), window, cx);
        if let Some(editor) = &mut self.editor {
            editor.models.push(row);
        }
        cx.notify();
    }

    // ---- render ----

    fn render_list(&self, stack: bool, cx: &mut Context<Self>) -> AnyElement {
        let Some(file) = &self.file else {
            return div().into_any_element();
        };
        let mut rows: Vec<AnyElement> = Vec::new();
        let ids = file.provider_ids();
        let disc_ids = self
            .disc
            .as_ref()
            .map(|d| d.provider_ids())
            .unwrap_or_default();
        if ids.is_empty() && disc_ids.is_empty() {
            rows.push(
                div()
                    .px_4()
                    .py_3()
                    .child(muted("No providers yet.", cx))
                    .into_any_element(),
            );
        }
        // The providers that discover their models come first. Their index follows the others.
        for (n, id) in disc_ids.iter().enumerate() {
            let i = ids.len() + n;
            let form = self
                .disc
                .as_ref()
                .and_then(|d| d.provider(id))
                .unwrap_or_default();
            let key = if form.key_choice == KeyChoice::NoKey {
                "no key needed"
            } else if self.key_is_set(id) {
                "key set"
            } else if self.secrets_known() {
                "no key"
            } else {
                ""
            };
            let warn = form.key_choice == KeyChoice::NeedsKey
                && self.secrets_known()
                && !self.key_is_set(id);
            let detail = format!(
                "{} · discovers its models{}{}",
                if form.base_url.is_empty() {
                    "no base URL"
                } else {
                    form.base_url.as_str()
                },
                if key.is_empty() { "" } else { " · " },
                key
            );
            let mut description = div().flex().flex_col().gap_1().child(muted(detail, cx));
            if warn {
                description =
                    description.child(div().text_size(px(12.)).text_color(theme(cx).warn).child(
                        "Perry skips this provider until it has a key. Set the key, or choose \
                         that no key is needed. A key in a global secret also counts, and this \
                         page cannot see it.",
                    ));
            }
            let edit_id = id.clone();
            let remove_id = id.clone();
            let confirming = self.confirm_remove == Some((id.clone(), true));
            let mut actions =
                button_row().child(
                    button(
                        ("edit-provider", i),
                        if self.can_write { "Edit" } else { "View" },
                        Kind::Plain,
                        cx,
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.edit_provider(&edit_id, window, cx)
                    })),
                );
            if self.can_write {
                actions = actions.child(
                    button(
                        ("remove-provider", i),
                        if confirming {
                            "Confirm remove"
                        } else {
                            "Remove"
                        },
                        Kind::Danger,
                        cx,
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if this.confirm_remove == Some((remove_id.clone(), true)) {
                            this.remove_provider(remove_id.clone(), true, window, cx);
                        } else {
                            this.confirm_remove = Some((remove_id.clone(), true));
                            cx.notify();
                        }
                    })),
                );
            }
            rows.push(
                settings_row(
                    id.clone(),
                    Some(description.into_any_element()),
                    actions,
                    stack,
                )
                .into_any_element(),
            );
        }
        for (i, id) in ids.iter().enumerate() {
            let form = file.provider(id).unwrap_or_default();
            let state = file.api_key_state(id);
            let key = match state {
                _ if self.key_is_set(id) => "key set",
                FileApiKey::Placeholder => "no key needed",
                FileApiKey::Other => "key in the file",
                FileApiKey::Missing if self.secrets_known() => "no key",
                FileApiKey::Missing => "",
            };
            let warn = self.lacks_key(id);
            let detail = format!(
                "{} · {} model{}{}{}",
                if form.base_url.is_empty() {
                    "no base URL"
                } else {
                    form.base_url.as_str()
                },
                form.models.len(),
                if form.models.len() == 1 { "" } else { "s" },
                if key.is_empty() { "" } else { " · " },
                key
            );
            let mut description = div().flex().flex_col().gap_1().child(muted(detail, cx));
            if warn {
                description = description.child(
                    div()
                        .text_size(px(12.))
                        .text_color(theme(cx).warn)
                        .child(format!(
                            "{NO_KEY_WARNING} If the server needs no key, use no key. A key in a \
                         global secret or a pi login also counts, and this page cannot see it."
                        )),
                );
            }
            let edit_id = id.clone();
            let remove_id = id.clone();
            let confirming = self.confirm_remove == Some((id.clone(), false));
            let fix_id = id.clone();
            let mut actions =
                button_row().child(
                    button(
                        ("edit-provider", i),
                        if self.can_write { "Edit" } else { "View" },
                        Kind::Plain,
                        cx,
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.edit_provider(&edit_id, window, cx)
                    })),
                );
            if self.can_write && warn && self.editor.is_none() {
                actions = actions.child(
                    button(("use-no-key", i), "Use no key", Kind::Plain, cx).on_click(cx.listener(
                        move |this, _, window, cx| this.use_no_key(fix_id.clone(), window, cx),
                    )),
                );
            }
            if self.can_write {
                actions = actions.child(
                    button(
                        ("remove-provider", i),
                        if confirming {
                            "Confirm remove"
                        } else {
                            "Remove"
                        },
                        Kind::Danger,
                        cx,
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if this.confirm_remove == Some((remove_id.clone(), false)) {
                            this.remove_provider(remove_id.clone(), false, window, cx);
                        } else {
                            this.confirm_remove = Some((remove_id.clone(), false));
                            cx.notify();
                        }
                    })),
                );
            }
            rows.push(
                settings_row(
                    id.clone(),
                    Some(description.into_any_element()),
                    actions,
                    stack,
                )
                .into_any_element(),
            );
        }
        rows_card(rows, cx).into_any_element()
    }

    /// The providers of the Instance layer, read only. A workspace provider with the same id
    /// replaces them.
    fn render_inherited(&self, stack: bool, cx: &mut Context<Self>) -> AnyElement {
        let own = self
            .file
            .as_ref()
            .map(|f| f.provider_ids())
            .unwrap_or_default();
        let rows: Vec<AnyElement> = self
            .inherited
            .iter()
            .map(|form| {
                let state = if own.contains(&form.id) {
                    "replaced by the provider of this workspace"
                } else {
                    "applies to this workspace"
                };
                let detail = format!(
                    "{} · {} model{} · {state}",
                    if form.base_url.is_empty() {
                        "no base URL"
                    } else {
                        form.base_url.as_str()
                    },
                    form.models.len(),
                    if form.models.len() == 1 { "" } else { "s" },
                );
                settings_row(
                    form.id.clone(),
                    Some(muted(detail, cx).into_any_element()),
                    div(),
                    stack,
                )
                .into_any_element()
            })
            .collect();
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(title("From the Instance"))
            .child(muted(
                "An admin changes these on the Instance page. Their keys are the Instance \
                 secrets, and a workspace secret with the same name replaces them.",
                cx,
            ))
            .child(rows_card(rows, cx))
            .into_any_element()
    }

    fn text_row(
        &self,
        label: &str,
        description: Option<&str>,
        input: &Entity<TextInput>,
        stack: bool,
        cx: &gpui::App,
    ) -> AnyElement {
        settings_row(
            label.to_owned(),
            description.map(|d| muted(d.to_owned(), cx).into_any_element()),
            div().w(px(320.)).max_w_full().child(input.clone()),
            stack,
        )
        .into_any_element()
    }

    fn render_editor(&self, editor: &Editor, stack: bool, cx: &mut Context<Self>) -> AnyElement {
        let id_text = editor.baseline.id.clone();
        let mut rows: Vec<AnyElement> = Vec::new();
        if editor.is_new {
            rows.push(self.text_row(
                "Provider id",
                Some(
                    "Lower case letters, digits, `-`, `.` and `_`. The key secret is \
                     provider.<id>.",
                ),
                &editor.id,
                stack,
                cx,
            ));
        } else {
            rows.push(
                settings_row("Provider id", None, muted(id_text.clone(), cx), stack)
                    .into_any_element(),
            );
        }
        if editor.is_new {
            let mode = |cx: &mut Context<Self>, key: &'static str, label: &str, discover: bool| {
                choice(key, label, editor.discovery.is_some() == discover, cx).on_click(
                    cx.listener(move |this, _, window, cx| this.set_mode(discover, window, cx)),
                )
            };
            rows.push(
                settings_row(
                    "Models",
                    Some(
                        muted(
                            "\"Discover\" asks the endpoint for its models each time a session \
                             starts, and fills the metadata. \"List by hand\" writes each model \
                             into models.json.",
                            cx,
                        )
                        .into_any_element(),
                    ),
                    button_row()
                        .child(mode(
                            cx,
                            "mode-discover",
                            "Discover from the endpoint",
                            true,
                        ))
                        .child(mode(cx, "mode-hand", "List by hand", false)),
                    true,
                )
                .into_any_element(),
            );
        }
        rows.push(self.text_row("Display name", None, &editor.name, stack, cx));
        rows.push(self.text_row(
            "Base URL",
            Some("The URL of the API, for example http://llm.example.org/v1."),
            &editor.base_url,
            stack,
            cx,
        ));
        let mut types = button_row();
        for (value, label) in API_TYPES {
            types = types.child(
                choice(format!("api-{value}"), label, editor.api == value, cx).on_click(
                    cx.listener(move |this, _, _, cx| {
                        if let Some(e) = &mut this.editor {
                            e.api = value.to_owned();
                        }
                        cx.notify();
                    }),
                ),
            );
        }
        if !API_TYPES.iter().any(|(v, _)| *v == editor.api) && !editor.api.is_empty() {
            types = types.child(muted(format!("Other: {}", editor.api), cx));
        }
        rows.push(
            settings_row(
                "API type",
                Some(muted("How pi talks to the endpoint.", cx).into_any_element()),
                types,
                true,
            )
            .into_any_element(),
        );
        rows.push(self.text_row(
            "Headers",
            Some(
                "Optional. The file keeps them as plain text. A value can be $NAME to read an \
                 environment variable.",
            ),
            &editor.headers,
            stack,
            cx,
        ));
        rows.extend(self.render_key_row(editor, &id_text, stack, cx));
        if let Some(d) = &editor.discovery {
            rows.extend(self.render_discovery_rows(d, stack, cx));
        }
        let mut col = div().flex().flex_col().gap_4();
        col = col.child(title(if editor.is_new {
            "New provider"
        } else {
            "Edit provider"
        }));
        col = col.child(rows_card(rows, cx));
        col = col.child(self.render_models(editor, cx));
        let mut bar = button_row();
        if self.can_write {
            bar = bar.child(
                button(
                    "save-provider",
                    if self.busy {
                        "Saving…"
                    } else {
                        "Save provider"
                    },
                    Kind::Primary,
                    cx,
                )
                .on_click(cx.listener(|this, _, window, cx| this.save(window, cx))),
            );
        }
        bar = bar.child(
            button("cancel-provider", "Close", Kind::Plain, cx).on_click(cx.listener(
                |this, _, _, cx| {
                    this.editor = None;
                    this.error = None;
                    this.conflict = false;
                    cx.notify();
                },
            )),
        );
        if self.is_dirty(cx) {
            bar = bar.child(muted("Unsaved changes", cx));
        }
        col = col.child(bar);
        if !self.can_write {
            col = col.child(muted(
                "You can read these providers, but not change them.",
                cx,
            ));
        }
        col.into_any_element()
    }

    /// The rows for the key: the choice (needs a key, or no key needed), and the key field.
    fn render_key_row(
        &self,
        editor: &Editor,
        id: &str,
        stack: bool,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let mut rows: Vec<AnyElement> = Vec::new();
        // A key that the user wrote in the file stays, so the choice would change nothing.
        let own_key = editor.file_key == FileApiKey::Other;
        if self.can_write && !own_key {
            let pick =
                |cx: &mut Context<Self>, key: &'static str, label: &str, value: KeyChoice| {
                    choice(key, label, editor.key_choice == value, cx).on_click(cx.listener(
                        move |this, _, window, cx| {
                            if let Some(e) = &mut this.editor {
                                e.key_choice = value;
                                if value == KeyChoice::NoKey {
                                    // A typed key is not for this choice. Do not keep it.
                                    e.send_key = false;
                                    e.key.update(cx, |i, cx| i.set_text("", window, cx));
                                }
                            }
                            cx.notify();
                        },
                    ))
                };
            let choices = button_row()
                .child(pick(
                    cx,
                    "key-needed",
                    "The server needs a key",
                    KeyChoice::NeedsKey,
                ))
                .child(pick(cx, "key-none", "No key needed", KeyChoice::NoKey));
            rows.push(
                settings_row(
                    "API key",
                    Some(
                        muted(
                            if editor.discovery.is_some() {
                                "Pi shows the models of a provider only when it has a key. For \
                                 a server with no key, the Perry extension gives pi the \
                                 placeholder key \"none\". A secret still has priority over it."
                            } else {
                                "Pi shows the models of a provider only when it has a key. For a \
                                 server with no key, Perry writes the placeholder apiKey \
                                 \"none\" into models.json. A secret still has priority over it."
                            },
                            cx,
                        )
                        .into_any_element(),
                    ),
                    choices,
                    true,
                )
                .into_any_element(),
            );
        }
        if editor.key_choice == KeyChoice::NoKey && !own_key {
            if !editor.is_new && self.key_is_set(id) {
                rows.push(
                    settings_row(
                        "Stored key",
                        Some(
                            muted(
                                format!(
                                    "The secret {} is still set. Pi uses it before the \
                                     placeholder. Remove it on the Secrets page if the server \
                                     needs no key.",
                                    secret_name(id)
                                ),
                                cx,
                            )
                            .into_any_element(),
                        ),
                        div(),
                        stack,
                    )
                    .into_any_element(),
                );
            }
            return rows;
        }
        if !self.can_secrets {
            rows.push(
                settings_row(
                    if rows.is_empty() {
                        "API key"
                    } else {
                        "Key secret"
                    },
                    Some(
                        muted(
                            "Only owners and instance admins can set the key of a provider.",
                            cx,
                        )
                        .into_any_element(),
                    ),
                    div(),
                    stack,
                )
                .into_any_element(),
            );
            return rows;
        }
        let set = !editor.is_new && self.key_is_set(id);
        let status = if set {
            "A key is set. It is not shown. Type a new key to replace it."
        } else if editor.file_key == FileApiKey::Other {
            "No key is set here. models.json has an apiKey for this provider, and pi uses it."
        } else {
            "No key is set."
        };
        let mut control = div()
            .flex()
            .flex_col()
            .gap_1()
            .child(div().w(px(320.)).max_w_full().child(editor.key.clone()));
        let mut actions = button_row();
        if set {
            let remove_id = id.to_owned();
            actions = actions.child(
                button(
                    "remove-key",
                    if self.confirm_remove_key {
                        "Confirm remove key"
                    } else {
                        "Remove key"
                    },
                    Kind::Danger,
                    cx,
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    if this.confirm_remove_key {
                        this.remove_key(remove_id.clone(), window, cx);
                    } else {
                        this.confirm_remove_key = true;
                        cx.notify();
                    }
                })),
            );
        }
        control = control.child(actions);
        let mut description = div().flex().flex_col().gap_1().child(muted(
            format!(
                "{status} The key is the secret {}. Save the provider to store it.",
                secret_name(if id.is_empty() { "<id>" } else { id })
            ),
            cx,
        ));
        // The same warning as the list: no secret, no typed key and no key in the file.
        let missing_key = !set
            && editor.file_key == FileApiKey::Missing
            && editor.key.read(cx).text().is_empty()
            && self.secrets_known();
        if missing_key {
            description =
                description.child(div().text_size(px(12.)).text_color(theme(cx).warn).child(
                    format!("{NO_KEY_WARNING} Type a key, or choose that no key is needed."),
                ));
        }
        rows.push(
            settings_row(
                if rows.is_empty() {
                    "API key"
                } else {
                    "Key secret"
                },
                Some(description.into_any_element()),
                control,
                stack,
            )
            .into_any_element(),
        );
        rows
    }

    /// The rows of a provider with discovery: the defaults and the id filters.
    fn render_discovery_rows(
        &self,
        d: &DiscoveryInputs,
        stack: bool,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let mut rows = vec![
            self.text_row(
                "Default context window",
                Some(
                    "For a model whose endpoint gives no context window. Empty: 128000. \
                     The page does not read the pi catalog.",
                ),
                &d.context_window,
                stack,
                cx,
            ),
            self.text_row(
                "Default max output",
                Some("For a model whose endpoint gives no limit. Empty: 16384."),
                &d.max_tokens,
                stack,
                cx,
            ),
        ];
        let flag =
            |cx: &mut Context<Self>, key: &'static str, label: &str, on: bool, image: bool| {
                choice(key, label, on, cx).on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(d) = this.editor.as_mut().and_then(|e| e.discovery.as_mut()) {
                        if image {
                            d.image_input = !d.image_input;
                        } else {
                            d.reasoning = !d.reasoning;
                        }
                    }
                    cx.notify();
                }))
            };
        rows.push(
            settings_row(
                "Default capabilities",
                Some(
                    muted(
                        "For a model whose endpoint does not say. An override below wins over \
                         the endpoint.",
                        cx,
                    )
                    .into_any_element(),
                ),
                button_row()
                    .child(flag(
                        cx,
                        "default-reasoning",
                        "Reasoning",
                        d.reasoning,
                        false,
                    ))
                    .child(flag(cx, "default-image", "Images", d.image_input, true)),
                true,
            )
            .into_any_element(),
        );
        rows.push(self.text_row(
            "Include ids",
            Some(
                "Patterns, separated by commas. `*` is any text. Empty: all ids. Not case \
                 sensitive.",
            ),
            &d.include,
            stack,
            cx,
        ));
        rows.push(self.text_row(
            "Exclude ids",
            Some(
                "Patterns, as above. The default leaves out embedding, tts, whisper, dall-e, \
                 moderation, image, realtime, audio and transcribe ids, and ids that the pi \
                 catalog lists only as image models. An id in Include (without `*`) stays.",
            ),
            &d.exclude,
            stack,
            cx,
        ));
        rows
    }

    /// Change how a new provider gets its models. The override rows stay as model rows.
    fn set_mode(&mut self, discover: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = &self.editor else {
            return;
        };
        if !editor.is_new || editor.discovery.is_some() == discover {
            return;
        }
        let input = |placeholder: &str, text: &str, window: &mut Window, cx: &mut Context<Self>| {
            let e = cx.new(|cx| TextInput::single_line(placeholder, cx));
            e.update(cx, |i, cx| i.set_text(text, window, cx));
            e
        };
        let inputs = discover.then(|| DiscoveryInputs {
            context_window: input("Context window (128000)", "", window, cx),
            max_tokens: input("Max output tokens (16384)", "", window, cx),
            include: input("All ids", "", window, cx),
            exclude: input("No ids", &default_exclude_text(), window, cx),
            reasoning: false,
            image_input: false,
        });
        if let Some(editor) = &mut self.editor {
            editor.discovery = inputs;
            editor.listed = None;
        }
        self.list_epoch += 1;
        cx.notify();
    }

    fn render_models(&self, editor: &Editor, cx: &mut Context<Self>) -> AnyElement {
        let discovery = editor.discovery.is_some();
        let mut rows: Vec<AnyElement> = Vec::new();
        for (i, row) in editor.models.iter().enumerate() {
            let small = |input: &Entity<TextInput>| div().w(px(150.)).child(input.clone());
            let controls = div()
                .flex()
                .flex_row()
                .flex_wrap()
                .gap_2()
                .items_center()
                .child(div().w(px(200.)).child(row.id.clone()))
                .child(div().w(px(200.)).child(row.name.clone()))
                .child(small(&row.context_window))
                .child(small(&row.max_tokens))
                .child(
                    choice(("model-reasoning", i), "Reasoning", row.reasoning, cx).on_click(
                        cx.listener(move |this, _, _, cx| {
                            if let Some(r) = this.editor.as_mut().and_then(|e| e.models.get_mut(i))
                            {
                                r.reasoning = !r.reasoning;
                            }
                            cx.notify();
                        }),
                    ),
                )
                .child(
                    choice(("model-image", i), "Images", row.image_input, cx).on_click(
                        cx.listener(move |this, _, _, cx| {
                            if let Some(r) = this.editor.as_mut().and_then(|e| e.models.get_mut(i))
                            {
                                r.image_input = !r.image_input;
                            }
                            cx.notify();
                        }),
                    ),
                )
                .child(
                    button(("model-remove", i), "Remove", Kind::Danger, cx).on_click(cx.listener(
                        move |this, _, _, cx| {
                            if let Some(e) = &mut this.editor
                                && i < e.models.len()
                            {
                                e.models.remove(i);
                            }
                            cx.notify();
                        },
                    )),
                );
            rows.push(div().px_4().py_3().child(controls).into_any_element());
        }
        if editor.models.is_empty() {
            rows.push(
                div()
                    .px_4()
                    .py_3()
                    .child(muted(
                        if discovery {
                            "No overrides. The models come from the endpoint."
                        } else {
                            "No models. Add a model, or list the models of the endpoint."
                        },
                        cx,
                    ))
                    .into_any_element(),
            );
        }
        let can_list = self.runner_workspace().is_some();
        let typed_key = !editor.key.read(cx).text().is_empty();
        let mut actions = button_row();
        if self.can_write {
            actions = actions.child(
                button(
                    "add-model",
                    if discovery {
                        "Add an override"
                    } else {
                        "Add a model"
                    },
                    Kind::Plain,
                    cx,
                )
                .on_click(cx.listener(|this, _, window, cx| this.add_model_row(window, cx))),
            );
        }
        if can_list {
            actions = actions.child(
                button("list-models", "List models", Kind::Plain, cx)
                    .on_click(cx.listener(|this, _, window, cx| this.list_models(window, cx))),
            );
            if typed_key {
                actions = actions.child(
                    choice("send-key", "Send the key I typed", editor.send_key, cx).on_click(
                        cx.listener(|this, _, _, cx| {
                            if let Some(e) = &mut this.editor {
                                e.send_key = !e.send_key;
                            }
                            cx.notify();
                        }),
                    ),
                );
            }
        } else {
            actions = actions.child(muted(
                "Make a workspace to list models. The workspace container asks the endpoint.",
                cx,
            ));
        }
        rows.push(div().px_4().py_3().child(actions).into_any_element());
        if can_list {
            rows.push(
                div()
                    .px_4()
                    .py_2()
                    .child(muted(
                        "\"List models\" asks the endpoint from the workspace container, with no \
                         key unless you turn on \"Send the key I typed\". The key then goes to the \
                         base URL above. A stored key is never sent.",
                        cx,
                    ))
                    .into_any_element(),
            );
        }
        if let Some(listed) = &editor.listed {
            let mut body = div().px_4().py_3().flex().flex_col().gap_2();
            if let Some(state) = load_state(listed, cx) {
                body = body.child(state);
            }
            if let Load::Ready(ids) = listed {
                if ids.is_empty() {
                    body = body.child(muted("The endpoint listed no models.", cx));
                }
                let mut pick = button_row();
                for (i, (id, on)) in ids.iter().enumerate() {
                    pick = pick.child(choice(("pick-model", i), id.clone(), *on, cx).on_click(
                        cx.listener(move |this, _, _, cx| {
                            if let Some(Load::Ready(l)) =
                                this.editor.as_mut().and_then(|e| e.listed.as_mut())
                                && let Some(item) = l.get_mut(i)
                            {
                                item.1 = !item.1;
                            }
                            cx.notify();
                        }),
                    ));
                }
                body = body.child(pick);
                if discovery {
                    let all: Vec<String> = ids.iter().map(|(id, _)| id.clone()).collect();
                    let (form, _) = self.form_values(editor, cx);
                    let rows = preview(&all, &form);
                    let shown = rows.iter().filter(|r| r.shown).count();
                    body = body.child(muted(
                        format!(
                            "Pi will offer {shown} of {} listed models. The endpoint's own \
                             context window, output limit and capabilities are read when a \
                             session starts. This preview shows the filters and your overrides.",
                            rows.len()
                        ),
                        cx,
                    ));
                    for row in rows {
                        let line = format!(
                            "{} {}{}",
                            if row.shown { "✓" } else { "–" },
                            row.id,
                            if row.note.is_empty() {
                                String::new()
                            } else {
                                format!(" ({})", row.note)
                            }
                        );
                        body = body.child(muted(line, cx));
                    }
                }
                if !ids.is_empty() && self.can_write {
                    body = body.child(
                        button_row().child(
                            button(
                                "add-picked",
                                if discovery {
                                    "Add overrides for the picked models"
                                } else {
                                    "Add the picked models"
                                },
                                Kind::Primary,
                                cx,
                            )
                            .on_click(
                                cx.listener(|this, _, window, cx| this.add_picked(window, cx)),
                            ),
                        ),
                    );
                }
            }
            rows.push(body.into_any_element());
        }
        section_card(
            if discovery {
                "Model overrides"
            } else {
                "Models"
            },
            rows,
            cx,
        )
        .child(muted(
            if discovery {
                "Optional. One row changes one discovered model: id, display name, \
                     context window, max output tokens. A checked box turns the capability on; \
                     an unchecked box leaves it to the endpoint."
            } else {
                "Columns: id, display name, context window, max output tokens. \
                     Other model fields in the file stay as they are."
            },
            cx,
        ))
        .into_any_element()
    }
}

impl Render for ProvidersView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx).clone();
        let stack = rows_stack(window);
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
                            button("providers-retry", "Retry", Kind::Plain, cx).on_click(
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
        col = col.child(muted(
            match self.scope {
                PiScope::Workspace(_) => {
                    "These providers are in this workspace: the models.json (models by hand) \
                     and the perry-providers.json (models from the endpoint). The providers \
                     of the Instance apply here too. A provider here with the same id \
                     replaces the one of the Instance. A built-in provider such as openai \
                     needs only a key on the Secrets page, not an entry here."
                }
                PiScope::Global { .. } => {
                    "These providers are in the Instance models.json and \
                     perry-providers.json. They apply to all workspaces. A workspace provider \
                     with the same id replaces the one here, in that workspace only. A \
                     built-in provider such as openai needs only a key, not an entry here."
                }
            },
            cx,
        ));
        if self.conflict {
            col =
                col.child(
                    card(cx)
                        .child(div().text_color(t.warn).child(format!(
                            "{CHANGED_BY_SOMEONE_ELSE} Your changes are kept, but this form \
                                 is out of date. Close it and open the provider again to save."
                        )))
                        .child(button_row().child(
                            button("providers-reload", "Reload", Kind::Primary, cx).on_click(
                                cx.listener(|this, _, window, cx| this.reload(window, cx)),
                            ),
                        )),
                );
        }
        col = col.child(self.render_list(stack, cx));
        if !self.inherited.is_empty() {
            col = col.child(self.render_inherited(stack, cx));
        }
        if self.can_write && self.editor.is_none() {
            col = col.child(button_row().child(
                button("new-provider", "Add a provider", Kind::Primary, cx).on_click(
                    cx.listener(|this, _, window, cx| this.new_provider(true, window, cx)),
                ),
            ));
        }
        if let Some(editor) = &self.editor {
            col = col.child(self.render_editor(editor, stack, cx));
        }
        col.children(error_line(&self.error, cx))
    }
}

#[cfg(test)]
impl ProvidersView {
    pub(crate) fn test_ready(&self) -> bool {
        matches!(self.phase, Phase::Ready)
    }

    pub(crate) fn test_bad_file(&self) -> Option<&str> {
        match &self.phase {
            Phase::BadFile(m) => Some(m),
            _ => None,
        }
    }

    pub(crate) fn test_ids(&self) -> Vec<String> {
        self.file
            .as_ref()
            .map(ModelsFile::provider_ids)
            .unwrap_or_default()
    }

    pub(crate) fn test_secrets(&self) -> Vec<String> {
        self.secrets.ready().cloned().unwrap_or_default()
    }

    /// A new provider with the models listed by hand.
    pub(crate) fn test_new(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.new_provider(false, window, cx);
    }

    /// A new provider that discovers its models (the default of the page).
    pub(crate) fn test_new_discovery(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.new_provider(true, window, cx);
    }

    pub(crate) fn test_set_mode(
        &mut self,
        discover: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.set_mode(discover, window, cx);
    }

    pub(crate) fn test_disc_ids(&self) -> Vec<String> {
        self.disc
            .as_ref()
            .map(DiscoveryFile::provider_ids)
            .unwrap_or_default()
    }

    /// Set the inputs of a discovery form: context window, max tokens, include, exclude.
    pub(crate) fn test_fill_discovery(
        &mut self,
        values: [&str; 4],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(d) = self.editor.as_mut().and_then(|e| e.discovery.as_mut()) else {
            return;
        };
        for (input, text) in [&d.context_window, &d.max_tokens, &d.include, &d.exclude]
            .into_iter()
            .zip(values)
        {
            input.update(cx, |i, cx| i.set_text(text, window, cx));
        }
    }

    /// The preview of the listed ids with the filters of the open form.
    pub(crate) fn test_preview(&self, cx: &gpui::App) -> Vec<(String, bool)> {
        let Some(editor) = &self.editor else {
            return Vec::new();
        };
        let Some(Load::Ready(listed)) = &editor.listed else {
            return Vec::new();
        };
        let all: Vec<String> = listed.iter().map(|(id, _)| id.clone()).collect();
        let (form, _) = self.form_values(editor, cx);
        preview(&all, &form)
            .into_iter()
            .map(|r| (r.id, r.shown))
            .collect()
    }

    pub(crate) fn test_edit(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.edit_provider(id, window, cx);
    }

    pub(crate) fn test_editing(&self) -> bool {
        self.editor.is_some()
    }

    /// Set the inputs of the form. A model row is `(id, name, context window, max tokens)`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn test_fill(
        &mut self,
        id: &str,
        base_url: &str,
        api: &str,
        key: &str,
        models: &[(&str, &str, &str, &str)],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let rows: Vec<ModelRow> = models
            .iter()
            .map(|(i, n, c, m)| {
                Self::model_row(
                    &ModelForm {
                        id: (*i).into(),
                        name: (*n).into(),
                        context_window: (*c).into(),
                        max_tokens: (*m).into(),
                        ..ModelForm::default()
                    },
                    window,
                    cx,
                )
            })
            .collect();
        let Some(e) = &mut self.editor else {
            return;
        };
        if e.is_new {
            e.id.update(cx, |i, cx| i.set_text(id, window, cx));
        }
        e.base_url
            .update(cx, |i, cx| i.set_text(base_url, window, cx));
        e.api = api.to_owned();
        e.key.update(cx, |i, cx| i.set_text(key, window, cx));
        e.models = rows;
    }

    pub(crate) fn test_set_send_key(&mut self, on: bool) {
        if let Some(e) = &mut self.editor {
            e.send_key = on;
        }
    }

    pub(crate) fn test_save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.save(window, cx);
    }

    pub(crate) fn test_busy(&self) -> bool {
        self.busy
    }

    pub(crate) fn test_error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub(crate) fn test_conflict(&self) -> bool {
        self.conflict
    }

    pub(crate) fn test_reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.reload(window, cx);
    }

    pub(crate) fn test_remove(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let in_disc = self
            .disc
            .as_ref()
            .is_some_and(|d| d.provider_ids().iter().any(|i| i == id));
        self.remove_provider(id.to_owned(), in_disc, window, cx);
    }

    /// Remove the row of a file: `in_disc` is `true` for `perry-providers.json`.
    pub(crate) fn test_remove_from(
        &mut self,
        id: &str,
        in_disc: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.remove_provider(id.to_owned(), in_disc, window, cx);
    }

    pub(crate) fn test_remove_key(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.remove_key(id.to_owned(), window, cx);
    }

    pub(crate) fn test_list(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.list_models(window, cx);
    }

    /// The listed ids, or `None` while it loads or when there is no list. A failed list
    /// gives the text of the error in `test_list_error`.
    pub(crate) fn test_listed(&self) -> Option<Vec<String>> {
        match self.editor.as_ref()?.listed.as_ref()? {
            Load::Ready(ids) => Some(ids.iter().map(|(id, _)| id.clone()).collect()),
            _ => None,
        }
    }

    pub(crate) fn test_list_error(&self) -> Option<String> {
        match self.editor.as_ref()?.listed.as_ref()? {
            Load::Failed(e) => Some(e.clone()),
            _ => None,
        }
    }

    pub(crate) fn test_pick(&mut self, id: &str) {
        if let Some(Load::Ready(l)) = self.editor.as_mut().and_then(|e| e.listed.as_mut()) {
            for (i, on) in l.iter_mut() {
                if i == id {
                    *on = true;
                }
            }
        }
    }

    pub(crate) fn test_add_picked(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.add_picked(window, cx);
    }

    pub(crate) fn test_model_ids(&self, cx: &gpui::App) -> Vec<String> {
        self.editor
            .as_ref()
            .map(|e| {
                e.models
                    .iter()
                    .map(|m| m.id.read(cx).text().to_owned())
                    .collect()
            })
            .unwrap_or_default()
    }

    pub(crate) fn test_set_key_choice(
        &mut self,
        choice: KeyChoice,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(e) = &mut self.editor {
            e.key_choice = choice;
            if choice == KeyChoice::NoKey {
                e.send_key = false;
                e.key.update(cx, |i, cx| i.set_text("", window, cx));
            }
        }
    }

    /// The ids of the Instance providers that the workspace page shows.
    pub(crate) fn test_inherited(&self) -> Vec<String> {
        self.inherited.iter().map(|f| f.id.clone()).collect()
    }

    pub(crate) fn test_key_choice(&self) -> Option<KeyChoice> {
        self.editor.as_ref().map(|e| e.key_choice)
    }

    /// The ids of the providers that show the "no key" warning.
    pub(crate) fn test_warned(&self) -> Vec<String> {
        let Some(file) = &self.file else {
            return Vec::new();
        };
        file.provider_ids()
            .into_iter()
            .filter(|id| self.lacks_key(id))
            .collect()
    }

    pub(crate) fn test_use_no_key(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.use_no_key(id.to_owned(), window, cx);
    }

    pub(crate) fn test_key_text(&self, cx: &gpui::App) -> String {
        self.editor
            .as_ref()
            .map(|e| e.key.read(cx).text().to_owned())
            .unwrap_or_default()
    }
}
