//! Environment settings (design v9, section 11.6). Two pages use this view:
//!
//! - Instance > Environment: the variables of the instance. Instance admins change them.
//! - Workspace > Environment: the inherited variables (read-only, with "Override" and
//!   "Unset"), the own variables, and the effective result. Owners and admins change the own
//!   variables. Other members can read.
//!
//! The page keeps a draft of the rows. "Save" sends the whole list with the revision that the
//! page loaded. A 409 means that someone else saved first. The draft stays, and the user
//! chooses to keep the edits on top of the new values, or to drop them.

use super::common::{
    Ctx, Flash, Load, SectionEvent, button_row, load_state, muted, rows_card, rows_stack,
    section_card, settings_row, spawn_op,
};
use crate::model::settings::error_text;
use crate::views::dialogs::error_line;
use crate::widgets::{Kind, TextInput, button};
use gpui::{
    AnyElement, AppContext as _, Context, Entity, EventEmitter, IntoElement, Render, Window, div,
    prelude::*, px,
};
use perry_client_core::Error;
use perry_protocol::WorkspaceId;
use perry_protocol::env_settings::{
    ENV_ERROR_INVALID_NAME, ENV_ERROR_RESERVED_NAME, ENV_ERROR_TOO_MANY, ENV_ERROR_VALUE_TOO_LONG,
    EffectiveEnvVar, EnvSource, EnvVar, PutGlobalEnv, PutWorkspaceEnv, WorkspaceEnvVar,
};

/// The text of a page that an older server cannot give.
pub(crate) const UNSUPPORTED: &str = "This server does not support environment settings, or the workspace is not available. Update the server.";

/// The text for an error of an environment call.
pub(crate) fn env_error_text(error: &Error) -> String {
    match error {
        Error::Api { status: 404, .. } => UNSUPPORTED.to_owned(),
        Error::Api { status: 409, .. } => {
            "Someone else changed these variables. Your edits are still here. Keep them on top of the new values, or drop them."
                .to_owned()
        }
        Error::Api { status: 403, .. } => {
            "You cannot change these variables. You must be an owner of the workspace, or an instance admin."
                .to_owned()
        }
        Error::Api { code, .. } if code == ENV_ERROR_INVALID_NAME => {
            "A name must start with a letter or an underscore. It can have letters, digits and underscores, and at most 128 characters."
                .to_owned()
        }
        Error::Api { code, .. } if code == ENV_ERROR_RESERVED_NAME => {
            "This name is reserved. Perry owns PERRY_* and PI_*, and the names PATH, HOME, USER, SHELL and PWD."
                .to_owned()
        }
        Error::Api { code, .. } if code == ENV_ERROR_VALUE_TOO_LONG => {
            "A value can have at most 4 KiB.".to_owned()
        }
        Error::Api { code, .. } if code == ENV_ERROR_TOO_MANY => {
            "A level can have at most 200 variables.".to_owned()
        }
        _ => error_text(error),
    }
}

/// What a load does to the draft.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reload {
    /// The rows come from the server. The draft is gone.
    Drop,
    /// The edits of the user go on top of the new list (see [`merge`]).
    Keep,
    /// Like `Drop`, but the answer is ignored when the user has edits, or a save runs.
    Refresh,
}

/// The new list with the edits of the user. An edit is a row that differs from the old saved
/// list, and a row that the user removed. Rows that the user did not touch come from the new
/// list, so the edits of another user stay.
fn merge(old: &[Item], draft: &[Item], new: &[Item]) -> Vec<Item> {
    let mut out: Vec<Item> = new.to_vec();
    for o in old {
        if !draft.iter().any(|d| d.0 == o.0) {
            out.retain(|n| n.0 != o.0);
        }
    }
    // A name that two edited rows use: keep both rows, so the user can fix the names.
    let mut placed: Vec<&str> = Vec::new();
    for d in draft {
        if old.iter().find(|o| o.0 == d.0) == Some(d) {
            continue;
        }
        match out.iter_mut().find(|n| n.0 == d.0) {
            Some(n) if !placed.contains(&d.0.as_str()) => *n = d.clone(),
            _ => out.push(d.clone()),
        }
        placed.push(&d.0);
    }
    out
}

/// The level that a page shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnvLevel {
    Global,
    Workspace(WorkspaceId),
}

/// One own row, as the server stores it: the name, the value, and `unset`.
type Item = (String, Option<String>, bool);

/// What the server sent at the last load or save.
struct Loaded {
    revision: u64,
    items: Vec<Item>,
    inherited: Vec<EnvVar>,
    effective: Vec<EffectiveEnvVar>,
}

/// One row of the draft.
struct DraftRow {
    name: Entity<TextInput>,
    value: Entity<TextInput>,
    unset: bool,
}

pub struct EnvView {
    ctx: Ctx,
    level: EnvLevel,
    can_write: bool,
    loaded: Load<()>,
    data: Option<Loaded>,
    rows: Vec<DraftRow>,
    /// Counts the loads. A late answer of an old load is dropped.
    generation: u64,
    error: Option<String>,
    /// The last save found a newer revision. The draft is not saved.
    conflict: bool,
    busy: bool,
}

impl EventEmitter<SectionEvent> for EnvView {}

impl EnvView {
    pub fn new(
        ctx: Ctx,
        level: EnvLevel,
        can_write: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut view = Self {
            ctx,
            level,
            can_write,
            loaded: Load::Loading,
            data: None,
            rows: Vec::new(),
            generation: 0,
            error: None,
            conflict: false,
            busy: false,
        };
        view.reload(Reload::Drop, window, cx);
        view
    }

    /// Close the open message (`Escape`). The draft stays. Returns `true` if something closed.
    pub fn dismiss(&mut self, cx: &mut Context<Self>) -> bool {
        let closed = self.error.take().is_some();
        if closed {
            cx.notify();
        }
        closed
    }

    pub fn set_can_write(&mut self, can_write: bool, cx: &mut Context<Self>) {
        if self.can_write != can_write {
            self.can_write = can_write;
            cx.notify();
        }
    }

    /// `true` if the rows differ from the last saved list.
    pub fn is_dirty(&self, cx: &gpui::App) -> bool {
        // A user who lost the right to write keeps the guard for the edits that are open.
        self.data
            .as_ref()
            .is_some_and(|d| self.draft(cx) != d.items)
    }

    /// Load again when the user has no edits. The settings pane calls this when the page opens.
    pub fn refresh_if_clean(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.busy && !self.is_dirty(cx) {
            self.reload(Reload::Refresh, window, cx);
        }
    }

    /// The rows of the draft: the trimmed name, the value, and `unset`.
    fn draft(&self, cx: &gpui::App) -> Vec<Item> {
        self.rows
            .iter()
            .map(|r| {
                let name = r.name.read(cx).text().trim().to_owned();
                if r.unset {
                    (name, None, true)
                } else {
                    (name, Some(r.value.read(cx).text().to_owned()), false)
                }
            })
            .collect()
    }

    fn make_rows(&mut self, items: &[Item], window: &mut Window, cx: &mut Context<Self>) {
        self.rows = items
            .iter()
            .map(|(name, value, unset)| self.make_row(name, value.as_deref(), *unset, window, cx))
            .collect();
    }

    fn make_row(
        &self,
        name: &str,
        value: Option<&str>,
        unset: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> DraftRow {
        let name_input = cx.new(|cx| TextInput::single_line("NAME", cx));
        let value_input = cx.new(|cx| TextInput::single_line("value", cx));
        name_input.update(cx, |i, cx| i.set_text(name, window, cx));
        value_input.update(cx, |i, cx| i.set_text(value.unwrap_or(""), window, cx));
        DraftRow {
            name: name_input,
            value: value_input,
            unset,
        }
    }

    /// Load the lists. See [`Reload`] for what happens to the draft.
    pub fn reload(&mut self, mode: Reload, window: &mut Window, cx: &mut Context<Self>) {
        self.generation += 1;
        let generation = self.generation;
        let (store, server, level) = (self.ctx.store.clone(), self.ctx.server, self.level);
        spawn_op(
            window,
            cx,
            async move {
                match level {
                    EnvLevel::Global => store.global_env(server).await.map(|g| Loaded {
                        revision: g.revision,
                        items: g
                            .items
                            .into_iter()
                            .map(|v| (v.name, Some(v.value), false))
                            .collect(),
                        inherited: Vec::new(),
                        effective: Vec::new(),
                    }),
                    EnvLevel::Workspace(ws) => {
                        store.workspace_env(server, ws).await.map(workspace_loaded)
                    }
                }
            },
            move |this, result, window, cx| {
                if this.generation != generation {
                    return;
                }
                match result {
                    Ok(data) => {
                        match (mode, &this.data) {
                            (Reload::Refresh, _) if this.busy || this.is_dirty(cx) => return,
                            (Reload::Keep, Some(old)) => {
                                let merged = merge(&old.items, &this.draft(cx), &data.items);
                                this.make_rows(&merged, window, cx);
                            }
                            _ => this.make_rows(&data.items, window, cx),
                        }
                        this.loaded = Load::Ready(());
                        this.error = None;
                        this.conflict = false;
                        this.data = Some(data);
                    }
                    Err(e) if this.data.is_none() => {
                        this.loaded = Load::Failed(env_error_text(&e));
                    }
                    Err(e) => this.error = Some(env_error_text(&e)),
                }
                cx.notify();
            },
        );
        cx.notify();
    }

    /// Add an empty own row and focus its name.
    fn add_row(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_write || self.data.is_none() {
            return;
        }
        let row = self.make_row("", Some(""), false, window, cx);
        crate::widgets::input::focus_input(&row.name, window, cx);
        self.rows.push(row);
        cx.notify();
    }

    fn remove_row(&mut self, index: usize, cx: &mut Context<Self>) {
        if self.can_write && index < self.rows.len() {
            self.rows.remove(index);
            self.error = None;
            cx.notify();
        }
    }

    /// Workspace page: set an own value for an inherited variable. The row starts with the
    /// inherited value.
    fn override_inherited(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(value) = self
            .data
            .as_ref()
            .and_then(|d| d.inherited.iter().find(|v| v.name == name))
            .map(|v| v.value.clone())
        else {
            return;
        };
        if !self.can_write || self.has_row(name, cx) {
            return;
        }
        let row = self.make_row(name, Some(&value), false, window, cx);
        self.rows.push(row);
        cx.notify();
    }

    /// Workspace page: remove an inherited variable from this workspace.
    fn unset_inherited(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_write || self.has_row(name, cx) {
            return;
        }
        let row = self.make_row(name, None, true, window, cx);
        self.rows.push(row);
        cx.notify();
    }

    fn has_row(&self, name: &str, cx: &gpui::App) -> bool {
        self.rows
            .iter()
            .any(|r| r.name.read(cx).text().trim() == name)
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(revision) = self.data.as_ref().map(|d| d.revision) else {
            return;
        };
        if self.busy || !self.can_write {
            return;
        }
        let draft = self.draft(cx);
        if draft.iter().any(|(name, _, _)| name.is_empty()) {
            self.error = Some("Enter a name for each variable.".to_owned());
            cx.notify();
            return;
        }
        for (i, (name, _, _)) in draft.iter().enumerate() {
            if draft[..i].iter().any(|(other, _, _)| other == name) {
                self.error = Some(format!("The name {name} is in the list two times."));
                cx.notify();
                return;
            }
        }
        self.busy = true;
        self.error = None;
        // A load that is still on its way is older than this save. Drop its answer.
        self.generation += 1;
        let (store, server, level) = (self.ctx.store.clone(), self.ctx.server, self.level);
        let sent = draft.clone();
        spawn_op(
            window,
            cx,
            async move {
                match level {
                    EnvLevel::Global => {
                        let items = draft
                            .into_iter()
                            .map(|(name, value, _)| EnvVar {
                                name,
                                value: value.unwrap_or_default(),
                            })
                            .collect();
                        store
                            .put_global_env(server, &PutGlobalEnv { items, revision })
                            .await
                            .map(|g| Loaded {
                                revision: g.revision,
                                items: g
                                    .items
                                    .into_iter()
                                    .map(|v| (v.name, Some(v.value), false))
                                    .collect(),
                                inherited: Vec::new(),
                                effective: Vec::new(),
                            })
                    }
                    EnvLevel::Workspace(ws) => {
                        let items = draft
                            .into_iter()
                            .map(|(name, value, unset)| WorkspaceEnvVar { name, value, unset })
                            .collect();
                        store
                            .put_workspace_env(server, ws, &PutWorkspaceEnv { items, revision })
                            .await
                            .map(workspace_loaded)
                    }
                }
            },
            move |this, result, window, cx| {
                this.busy = false;
                match result {
                    Ok(data) => {
                        this.conflict = false;
                        // An edit that the user made while the save ran stays in the draft.
                        if this.draft(cx) == sent {
                            this.make_rows(&data.items, window, cx);
                        }
                        this.data = Some(data);
                        this.loaded = Load::Ready(());
                        cx.emit(SectionEvent::Flash(Flash::Info(
                            "Environment variables saved.".into(),
                        )));
                    }
                    Err(e) => {
                        this.conflict = matches!(e, Error::Api { status: 409, .. });
                        this.error = Some(env_error_text(&e));
                    }
                }
                cx.notify();
            },
        );
        cx.notify();
    }

    fn render_note(&self, cx: &gpui::App) -> AnyElement {
        let text = match self.level {
            EnvLevel::Global => {
                "These variables apply to all workspaces. A workspace can override or unset them. Use {WORKSPACE} in a value for the ID of the workspace. Use ${NAME} for a variable of the place where the command runs: the workspace container or the executor. The values are not secrets. Keep keys and tokens on the Secrets page."
            }
            EnvLevel::Workspace(_) => {
                "A workspace gets the variables of the instance. Override a variable to give it another value, or unset it to remove it from this workspace. Use ${NAME} for a variable of the place where the command runs. The values are not secrets. Keep keys and tokens on the Secrets page."
            }
        };
        muted(text, cx).into_any_element()
    }

    fn render_inherited(&self, stack: bool, cx: &mut Context<Self>) -> Option<AnyElement> {
        let data = self.data.as_ref()?;
        let mut rows: Vec<AnyElement> = Vec::new();
        if data.inherited.is_empty() {
            rows.push(
                div()
                    .px_4()
                    .py_3()
                    .child(muted("The instance sets no variables.", cx))
                    .into_any_element(),
            );
        }
        for (i, var) in data.inherited.iter().enumerate() {
            let own = self
                .rows
                .iter()
                .find(|r| r.name.read(cx).text().trim() == var.name)
                .map(|r| r.unset);
            let control: AnyElement = match own {
                Some(true) => muted("Unset here", cx).into_any_element(),
                Some(false) => muted("Overridden here", cx).into_any_element(),
                None if self.can_write => {
                    let (a, b) = (var.name.clone(), var.name.clone());
                    button_row()
                        .child(
                            button(("override-env", i), "Override", Kind::Plain, cx).on_click(
                                cx.listener(move |this, _, window, cx| {
                                    this.override_inherited(&a, window, cx)
                                }),
                            ),
                        )
                        .child(button(("unset-env", i), "Unset", Kind::Plain, cx).on_click(
                            cx.listener(move |this, _, window, cx| {
                                this.unset_inherited(&b, window, cx)
                            }),
                        ))
                        .into_any_element()
                }
                None => div().into_any_element(),
            };
            rows.push(
                settings_row(
                    var.name.clone(),
                    Some(muted(var.value.clone(), cx).into_any_element()),
                    control,
                    stack,
                )
                .into_any_element(),
            );
        }
        Some(section_card("Inherited from the instance", rows, cx).into_any_element())
    }

    fn render_rows(&self, stack: bool, cx: &mut Context<Self>) -> AnyElement {
        let title = match self.level {
            EnvLevel::Global => "Variables",
            EnvLevel::Workspace(_) => "Own variables",
        };
        let mut rows: Vec<AnyElement> = Vec::new();
        if self.rows.is_empty() {
            rows.push(
                div()
                    .px_4()
                    .py_3()
                    .child(muted("No variables.", cx))
                    .into_any_element(),
            );
        }
        for (i, row) in self.rows.iter().enumerate() {
            if !self.can_write {
                let name = row.name.read(cx).text().to_owned();
                let value = if row.unset {
                    "Unset in this workspace".to_owned()
                } else {
                    row.value.read(cx).text().to_owned()
                };
                rows.push(
                    settings_row(
                        name,
                        Some(muted(value, cx).into_any_element()),
                        div(),
                        stack,
                    )
                    .into_any_element(),
                );
                continue;
            }
            let value: AnyElement = if row.unset {
                div()
                    .w(px(320.))
                    .max_w_full()
                    .child(muted("Unset in this workspace", cx))
                    .into_any_element()
            } else {
                div()
                    .w(px(320.))
                    .max_w_full()
                    .child(row.value.clone())
                    .into_any_element()
            };
            let control = div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .child(value)
                .child(
                    button(("remove-env", i), "Remove", Kind::Danger, cx)
                        .on_click(cx.listener(move |this, _, _, cx| this.remove_row(i, cx))),
                );
            rows.push(
                settings_row(
                    div().w(px(240.)).max_w_full().child(row.name.clone()),
                    None,
                    control,
                    stack,
                )
                .into_any_element(),
            );
        }
        section_card(title, rows, cx).into_any_element()
    }

    fn render_effective(
        &self,
        stack: bool,
        dirty: bool,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let data = self.data.as_ref()?;
        let mut rows: Vec<AnyElement> = Vec::new();
        if data.effective.is_empty() {
            rows.push(
                div()
                    .px_4()
                    .py_3()
                    .child(muted("No variables.", cx))
                    .into_any_element(),
            );
        }
        for var in &data.effective {
            let source = match var.source {
                EnvSource::Instance => "from the instance",
                EnvSource::Workspace => "from this workspace",
            };
            rows.push(
                settings_row(
                    var.name.clone(),
                    Some(muted(var.value.clone(), cx).into_any_element()),
                    muted(source, cx),
                    stack,
                )
                .into_any_element(),
            );
        }
        let note = if dirty {
            "This is the saved result. Save your edits to update it."
        } else {
            "The environment of the workspace. {WORKSPACE} is already replaced. ${NAME} stays as it is: the place where the command runs expands it."
        };
        Some(
            div()
                .flex()
                .flex_col()
                .gap_2()
                .child(section_card("Effective environment", rows, cx))
                .child(muted(note, cx))
                .into_any_element(),
        )
    }
}

/// The loaded state of a workspace answer.
fn workspace_loaded(w: perry_protocol::env_settings::WorkspaceEnv) -> Loaded {
    Loaded {
        revision: w.revision,
        items: w
            .items
            .into_iter()
            .map(|v| {
                if v.unset {
                    (v.name, None, true)
                } else {
                    (v.name, Some(v.value.unwrap_or_default()), false)
                }
            })
            .collect(),
        inherited: w.inherited,
        effective: w.effective,
    }
}

impl Render for EnvView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let stack = rows_stack(window);
        let mut body = div().flex().flex_col().gap_4().child(self.render_note(cx));
        if let Some(state) = load_state(&self.loaded, cx) {
            return body.child(rows_card(
                vec![div().px_4().py_3().child(state).into_any_element()],
                cx,
            ));
        }
        let dirty = self.is_dirty(cx);
        if !self.can_write {
            body = body.child(muted(
                match self.level {
                    EnvLevel::Global => "Only instance admins can change these variables.",
                    EnvLevel::Workspace(_) => {
                        "Only owners and instance admins can change these variables."
                    }
                },
                cx,
            ));
        }
        if matches!(self.level, EnvLevel::Workspace(_)) {
            body = body.children(self.render_inherited(stack, cx));
        }
        body = body.child(self.render_rows(stack, cx));
        if self.can_write {
            let busy = self.busy;
            let mut actions = button_row()
                .child(
                    button("add-env", "Add variable", Kind::Plain, cx)
                        .on_click(cx.listener(|this, _, window, cx| this.add_row(window, cx))),
                )
                .child(
                    button(
                        "save-env",
                        if busy { "Working…" } else { "Save" },
                        Kind::Primary,
                        cx,
                    )
                    .on_click(cx.listener(|this, _, window, cx| this.save(window, cx))),
                );
            if self.conflict {
                actions = actions
                    .child(
                        button("keep-env", "Keep my edits and reload", Kind::Plain, cx).on_click(
                            cx.listener(|this, _, window, cx| {
                                this.reload(Reload::Keep, window, cx)
                            }),
                        ),
                    )
                    .child(
                        button("drop-env", "Drop my edits", Kind::Danger, cx).on_click(
                            cx.listener(|this, _, window, cx| {
                                this.reload(Reload::Drop, window, cx)
                            }),
                        ),
                    );
            }
            body = body.child(actions);
            if dirty {
                body = body.child(muted("You have changes that are not saved.", cx));
            }
        }
        body = body.children(error_line(&self.error, cx));
        if matches!(self.level, EnvLevel::Workspace(_)) {
            body = body.children(self.render_effective(stack, dirty, cx));
        }
        body
    }
}

#[cfg(test)]
impl EnvView {
    /// The own rows of the draft: `(name, value, unset)`.
    pub(crate) fn test_rows(&self, cx: &gpui::App) -> Vec<(String, Option<String>, bool)> {
        self.draft(cx)
    }

    /// The inherited list: `(name, value)`.
    pub(crate) fn test_inherited(&self) -> Vec<(String, String)> {
        self.data
            .as_ref()
            .map(|d| {
                d.inherited
                    .iter()
                    .map(|v| (v.name.clone(), v.value.clone()))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// The effective list: `(name, value, source)`.
    pub(crate) fn test_effective(&self) -> Vec<(String, String, EnvSource)> {
        self.data
            .as_ref()
            .map(|d| {
                d.effective
                    .iter()
                    .map(|v| (v.name.clone(), v.value.clone(), v.source))
                    .collect()
            })
            .unwrap_or_default()
    }

    pub(crate) fn test_ready(&self) -> bool {
        self.data.is_some()
    }

    pub(crate) fn test_revision(&self) -> Option<u64> {
        self.data.as_ref().map(|d| d.revision)
    }

    pub(crate) fn test_load_error(&self) -> Option<&str> {
        match &self.loaded {
            Load::Failed(e) => Some(e),
            _ => None,
        }
    }

    pub(crate) fn test_error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub(crate) fn test_conflict(&self) -> bool {
        self.conflict
    }

    pub(crate) fn test_busy(&self) -> bool {
        self.busy
    }

    pub(crate) fn test_add(
        &mut self,
        name: &str,
        value: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let before = self.rows.len();
        self.add_row(window, cx);
        if self.rows.len() == before {
            return;
        }
        if let Some(row) = self.rows.last() {
            row.name.update(cx, |i, cx| i.set_text(name, window, cx));
            row.value.update(cx, |i, cx| i.set_text(value, window, cx));
        }
    }

    pub(crate) fn test_edit(
        &mut self,
        index: usize,
        name: &str,
        value: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(row) = self.rows.get(index) {
            row.name.update(cx, |i, cx| i.set_text(name, window, cx));
            row.value.update(cx, |i, cx| i.set_text(value, window, cx));
        }
    }

    pub(crate) fn test_remove(&mut self, index: usize, cx: &mut Context<Self>) {
        self.remove_row(index, cx);
    }

    pub(crate) fn test_override(
        &mut self,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.override_inherited(name, window, cx);
    }

    pub(crate) fn test_unset(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.unset_inherited(name, window, cx);
    }

    pub(crate) fn test_save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.save(window, cx);
    }

    pub(crate) fn test_reload(
        &mut self,
        mode: Reload,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.reload(mode, window, cx);
    }
}

#[cfg(test)]
mod merge_tests {
    use super::*;

    fn row(name: &str, value: &str) -> Item {
        (name.to_owned(), Some(value.to_owned()), false)
    }

    #[test]
    fn the_merge_keeps_edits_of_both_users() {
        let old = [row("A", "1"), row("B", "2")];
        let new = [row("A", "1"), row("B", "2"), row("C", "3")];
        // The user changes A, removes B, and adds D.
        let draft = [row("A", "x"), row("D", "4")];
        assert_eq!(
            merge(&old, &draft, &new),
            [row("A", "x"), row("C", "3"), row("D", "4")]
        );
    }

    #[test]
    fn the_merge_keeps_rows_with_the_same_name() {
        let draft = [row("", "1"), row("", "2")];
        assert_eq!(merge(&[], &draft, &[]), draft);
        let draft = [row("A", "1"), row("A", "2")];
        assert_eq!(merge(&[], &draft, &[row("A", "0")]), draft);
    }
}
