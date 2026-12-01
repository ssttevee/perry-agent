//! The pi settings page (design-v4 section 4, WI-058): a form that the pi JSON Schema makes, for
//! one layer (the Instance layer or one workspace layer).
//!
//! - The schema and the Perry notes come from `GET /workspaces/{ws}/pi/settings-schema`. The
//!   Instance page also uses the schema of a workspace, because the schema depends on the runner
//!   image.
//! - The values of the layer come from the real `settings.json` of the layer (the config file
//!   API), so a redacted value never goes back to the server. The workspace page also asks
//!   `GET /workspaces/{ws}/pi/settings` for the Instance values, which it shows as defaults.
//! - A save writes the full file with `If-Match`. It keeps all keys that the form does not edit.
//! - On a 412 the edits stay. "Reload" puts them on the new version of the file.

use super::common::{Ctx, Flash, SectionEvent, button_row, card, muted};
use crate::model::schema_form::{Field, build_fields, other_field, parse_layer};
use crate::model::settings::{CHANGED_BY_SOMEONE_ELSE, error_text, sync_note};
use crate::theme::theme;
use crate::widgets::schema_form::{FormConfig, FormEvent, SchemaForm};
use crate::widgets::{Kind, button};
use gpui::{
    AppContext as _, Context, Entity, EventEmitter, IntoElement, Render, Subscription, Window, div,
    prelude::*, px,
};
use perry_client_core::{ConfigTarget, ConfigWrite, Error};
use perry_protocol::WorkspaceId;
use perry_protocol::rest::{PiSettingsResponse, PiSettingsSchemaResponse};
use serde_json::{Map, Value};

/// The file that the page edits.
const FILE: &str = "settings.json";

/// The sections of the form, in this order. They are the groups of the server table.
const GROUPS: [&str; 9] = [
    "Model",
    "Interaction",
    "Tools",
    "Sessions and compaction",
    "Network and retries",
    "Shell",
    "Resources",
    "Other",
    OTHER_KEYS,
];

/// The section for the keys of the file that the schema does not know.
const OTHER_KEYS: &str = "Other keys";

/// Lists that join across layers (the lists of the layer below stay).
const JOINED: [&str; 5] = ["extensions", "skills", "prompts", "packages", "themes"];

/// Which layer the page edits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PiScope {
    /// The layer of one workspace.
    Workspace(WorkspaceId),
    /// The Instance layer. The schema comes from the runner of `schema_workspace`.
    Global {
        schema_workspace: Option<WorkspaceId>,
    },
}

enum Phase {
    Loading,
    Ready,
    /// The runner is too old to give the schema (501).
    Unsupported,
    /// The Instance page has no workspace that can give the schema.
    NoWorkspace,
    /// A load failed. The text is for the user.
    Failed(String),
    /// The file is not valid JSON. The form would lose data, so it does not show.
    BadFile(String),
}

struct Loaded {
    schema: PiSettingsSchemaResponse,
    file: Option<(String, u64)>,
    values: Option<PiSettingsResponse>,
}

pub struct PiSettingsView {
    ctx: Ctx,
    scope: PiScope,
    can_write: bool,
    phase: Phase,
    form: Entity<SchemaForm>,
    /// `true` after the first load: later loads keep the edits.
    loaded_once: bool,
    /// The revision of the file. `None` if the file does not exist (the save creates it).
    revision: Option<u64>,
    generation: u64,
    busy: bool,
    error: Option<String>,
    conflict: bool,
    _form_sub: Subscription,
}

impl EventEmitter<SectionEvent> for PiSettingsView {}

impl PiSettingsView {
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
            inherited_label: matches!(scope, PiScope::Workspace(_)).then(|| "Instance".to_owned()),
            group_order: GROUPS.iter().map(|g| (*g).to_owned()).collect(),
            joined: JOINED.iter().map(|k| (*k).to_owned()).collect(),
        };
        let form = cx.new(|cx| SchemaForm::new(config, cx));
        form.update(cx, |f, cx| f.set_can_write(can_write, cx));
        let sub = cx.subscribe(&form, |_, _, _: &FormEvent, cx| cx.notify());
        let mut view = Self {
            ctx,
            scope,
            can_write,
            phase: Phase::Loading,
            form,
            loaded_once: false,
            revision: None,
            generation: 0,
            busy: false,
            error: None,
            conflict: false,
            _form_sub: sub,
        };
        view.reload(window, cx);
        view
    }

    pub fn set_can_write(&mut self, can_write: bool, cx: &mut Context<Self>) {
        if self.can_write != can_write {
            self.can_write = can_write;
            self.form.update(cx, |f, cx| f.set_can_write(can_write, cx));
            cx.notify();
        }
    }

    /// `true` if the form has edits that are not saved.
    pub fn is_dirty(&self, cx: &gpui::App) -> bool {
        self.form.read(cx).is_dirty()
    }

    fn target(&self) -> ConfigTarget {
        match self.scope {
            PiScope::Workspace(ws) => ConfigTarget::Workspace(ws),
            PiScope::Global { .. } => ConfigTarget::Global,
        }
    }

    fn schema_workspace(&self) -> Option<WorkspaceId> {
        match self.scope {
            PiScope::Workspace(ws) => Some(ws),
            PiScope::Global { schema_workspace } => schema_workspace,
        }
    }

    /// Load the schema, the layer file and the values of the layer below. The edits of the user
    /// stay (they apply on top of the new file).
    pub fn reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(schema_ws) = self.schema_workspace() else {
            self.phase = Phase::NoWorkspace;
            cx.notify();
            return;
        };
        self.generation += 1;
        let generation = self.generation;
        let (store, server, target) = (self.ctx.store.clone(), self.ctx.server, self.target());
        let workspace_scope = matches!(self.scope, PiScope::Workspace(_));
        super::common::spawn_op(
            window,
            cx,
            async move {
                let schema = store.pi_schema(server, schema_ws).await?;
                let files = store.config_files(server, target).await?;
                let values = if workspace_scope {
                    Some(store.refresh_pi_settings(server, schema_ws).await?)
                } else {
                    None
                };
                let file = files
                    .into_iter()
                    .find(|f| f.path == FILE)
                    .map(|f| (f.content, f.revision));
                Ok(Loaded {
                    schema,
                    file,
                    values,
                })
            },
            move |this, result, window, cx| {
                if this.generation != generation {
                    return;
                }
                match result {
                    Ok(loaded) => this.apply(loaded, window, cx),
                    Err(Error::Api { status: 501, .. }) => this.phase = Phase::Unsupported,
                    Err(e) => this.phase = Phase::Failed(error_text(&e)),
                }
                cx.notify();
            },
        );
        cx.notify();
    }

    fn apply(&mut self, loaded: Loaded, window: &mut Window, cx: &mut Context<Self>) {
        let (text, revision) = match &loaded.file {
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
        let mut fields = pi_fields(&loaded.schema);
        let state = crate::model::schema_form::FormState::new(layer.clone());
        for key in state.unknown_keys(&loaded.schema.schema) {
            fields.push(other_field(&key, OTHER_KEYS));
        }
        let inherited: Map<String, Value> = loaded
            .values
            .map(|v| {
                v.values
                    .into_iter()
                    .filter_map(|(k, v)| v.global.map(|g| (k, g)))
                    .collect()
            })
            .unwrap_or_default();
        let first = !self.loaded_once;
        self.loaded_once = true;
        self.form.update(cx, |f, cx| {
            f.set_fields(fields, window, cx);
            f.set_inherited(inherited, window, cx);
            if first {
                f.set_layer(layer, window, cx);
            } else {
                f.rebase_layer(layer, window, cx);
            }
        });
        self.phase = Phase::Ready;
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
        let text = self.form.read(cx).to_text();
        let when = self
            .revision
            .map_or(ConfigWrite::Create, ConfigWrite::Replace);
        self.busy = true;
        self.error = None;
        let (store, server, target) = (self.ctx.store.clone(), self.ctx.server, self.target());
        spawn_save(window, cx, store, server, target, text, when);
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
                    self.form
                        .update(cx, |f, cx| f.commit_layer(layer, window, cx));
                }
                let flash = match sync_note(saved.sync, "Pi settings") {
                    Some(note) => Flash::Warn(note),
                    None => Flash::Info("Pi settings saved.".to_owned()),
                };
                cx.emit(SectionEvent::Flash(flash));
                // A fresh load updates the source markers.
                self.reload(window, cx);
            }
            Err(e) if e.is_precondition_failed() => self.conflict = true,
            Err(e) => self.error = Some(error_text(&e)),
        }
        cx.notify();
    }

    fn render_bar(&self, cx: &mut Context<Self>) -> gpui::Div {
        let dirty = self.is_dirty(cx);
        let mut row = button_row();
        if self.can_write {
            row = row.child(
                button(
                    "pi-save",
                    if self.busy { "Saving…" } else { "Save" },
                    Kind::Primary,
                    cx,
                )
                .on_click(cx.listener(|this, _, window, cx| this.save(window, cx))),
            );
            if dirty {
                row = row.child(
                    button("pi-discard", "Discard changes", Kind::Plain, cx).on_click(cx.listener(
                        |this, _, window, cx| {
                            this.form.update(cx, |f, cx| f.discard(window, cx));
                            this.error = None;
                            cx.notify();
                        },
                    )),
                );
            }
        }
        row = row.child(
            button("pi-reload", "Reload", Kind::Plain, cx)
                .on_click(cx.listener(|this, _, window, cx| this.reload(window, cx))),
        );
        if dirty {
            row = row.child(muted("Unsaved changes", cx));
        }
        row
    }
}

fn spawn_save(
    window: &mut Window,
    cx: &mut Context<PiSettingsView>,
    store: perry_client_core::ClientStore,
    server: perry_client_core::ServerId,
    target: ConfigTarget,
    text: String,
    when: ConfigWrite,
) {
    super::common::spawn_op(
        window,
        cx,
        async move {
            store
                .put_config_file(server, target, FILE, &text, when)
                .await
        },
        |this, result, window, cx| this.after_save(result, window, cx),
    );
}

/// The fields of the schema with the Perry notes. A hidden key has no field. A key that the
/// table does not list is in the group "Other".
pub fn pi_fields(response: &PiSettingsSchemaResponse) -> Vec<Field> {
    let mut fields = build_fields(&response.schema);
    fields.retain(|f| !response.perry.get(f.top()).is_some_and(|n| n.hidden));
    for field in &mut fields {
        match response.perry.get(field.top()) {
            Some(note) => {
                field.group = note.group.clone();
                field.warning = note.warning.clone();
                field.forced = note.forced.clone();
            }
            None => field.group = "Other".to_owned(),
        }
    }
    fields
}

impl Render for PiSettingsView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx).clone();
        let mut col = div().flex().flex_col().gap_4();
        match &self.phase {
            Phase::Loading => return col.child(muted("Loading…", cx)),
            Phase::Unsupported => {
                return col.child(muted(
                    "Recreate the workspace container to use this page.",
                    cx,
                ));
            }
            Phase::NoWorkspace => {
                return col.child(muted(
                    "Make a workspace first. The settings schema comes from the workspace container.",
                    cx,
                ));
            }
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
                            button("pi-retry", "Retry", Kind::Plain, cx).on_click(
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
                match self.scope {
                    PiScope::Workspace(_) => {
                        "These settings are for this workspace. They replace the Instance values. \
                         Pi reads them when a session starts. Use /reload or start a new session after a change."
                    }
                    PiScope::Global { .. } => {
                        "These settings are the Instance defaults for all workspaces. \
                         Pi reads them when a session starts. Use /reload or start a new session after a change."
                    }
                },
                cx,
            ))
            .when(!self.can_write, |d| {
                d.child(muted("You can read these settings, but not change them.", cx))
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
                            button("pi-reload-conflict", "Reload", Kind::Primary, cx).on_click(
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
        col.child(self.form.clone())
    }
}

#[cfg(test)]
impl PiSettingsView {
    pub(crate) fn test_form(&self) -> Entity<SchemaForm> {
        self.form.clone()
    }

    pub(crate) fn test_ready(&self) -> bool {
        matches!(self.phase, Phase::Ready)
    }

    pub(crate) fn test_unsupported(&self) -> bool {
        matches!(self.phase, Phase::Unsupported)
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::schema_form::FieldKind;
    use serde_json::json;

    fn response() -> PiSettingsSchemaResponse {
        serde_json::from_value(json!({
            "pi_version": "1.7.0",
            "schema": {"type": "object", "properties": {
                "defaultModel": {"type": "string"},
                "theme": {"type": "string"},
                "mystery": {"type": "boolean"},
                "defaultProjectTrust": {"type": "string"}}},
            "perry": {
                "defaultModel": {"hidden": false, "group": "Model", "warning": "Reload."},
                "theme": {"hidden": true, "group": "Other"},
                "defaultProjectTrust": {"hidden": false, "group": "Interaction", "forced": "always"}}
        }))
        .unwrap()
    }

    #[test]
    fn the_notes_set_group_warning_and_forced_and_hide_keys() {
        let fields = pi_fields(&response());
        let keys: Vec<String> = fields.iter().map(Field::key).collect();
        assert_eq!(keys, ["defaultModel", "mystery", "defaultProjectTrust"]);
        assert_eq!(fields[0].group, "Model");
        assert_eq!(fields[0].warning.as_deref(), Some("Reload."));
        // A key that the table does not list is in "Other" and is not hidden.
        assert_eq!(fields[1].group, "Other");
        assert_eq!(fields[2].forced, Some(json!("always")));
        assert_eq!(fields[2].kind, FieldKind::Text);
    }
}
