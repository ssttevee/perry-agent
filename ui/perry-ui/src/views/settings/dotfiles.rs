//! Dotfiles: the files that Perry writes into `$HOME` of the workspace container (design-v11
//! section 4, WI-167). Two pages use this view:
//!
//! - Instance > Dotfiles: the files of the instance. Instance admins read and change them.
//! - Workspace > Dotfiles: the effective files with the source of each file, and the own files
//!   of the workspace. A workspace file replaces the instance file of the same path. An "unset"
//!   entry hides an instance file. Owners and admins read and change them, because a dotfile can
//!   hold a token.
//!
//! The editor never drops text that the user typed, as the config file editor:
//! - A switch to another file, or a new file, asks first when the text has unsaved changes.
//! - A reload keeps unsaved text. It only warns if the server has another version.
//! - A save that gets a 412 keeps the text. "Reload" takes the new revision. The next save
//!   replaces the new version, on purpose.

use super::common::{
    Ctx, Flash, Load, SectionEvent, button_row, card, choice, load_state, muted, rows_stack,
    section_card, settings_row, spawn_op, title,
};
use crate::model::settings::{CHANGED_BY_SOMEONE_ELSE, Editor, Reconcile, short_time, sync_note};
use crate::theme::theme;
use crate::views::dialogs::{error_line, field};
use crate::widgets::{Kind, TextInput, button};
use gpui::{
    AnyElement, AppContext as _, Context, Entity, EventEmitter, IntoElement, Render, Window, div,
    prelude::*, px,
};
use perry_client_core::Error;
use perry_client_core::http::DotfileLevel;
use perry_protocol::dotfiles::{
    DOTFILE_ERROR_CONFLICT, DOTFILE_ERROR_INVALID_CONTENT, DOTFILE_ERROR_INVALID_PATH,
    DOTFILE_ERROR_RESERVED_PATH, DOTFILE_ERROR_TOO_MANY, Dotfile, DotfileSource, EffectiveDotfile,
    InheritedDotfile, MAX_FILE_BYTES, check_content, check_path, is_private_path,
};

/// The text of a page that an older server cannot give.
pub(crate) const UNSUPPORTED: &str =
    "This server does not support dotfiles, or the workspace is not available. Update the server.";

/// The text for an error of a dotfile write or delete. A 404 of a list is `UNSUPPORTED`.
pub(crate) fn dotfile_error_text(error: &Error) -> String {
    match error {
        Error::Api { status: 404, .. } => {
            "The file or the workspace is not available. Reload the page.".to_owned()
        }
        Error::Api { status: 403, .. } => {
            "You cannot read or change dotfiles. You must be an owner or an admin of the workspace, or an instance admin."
                .to_owned()
        }
        Error::Api { code, .. } if code == DOTFILE_ERROR_INVALID_PATH => {
            "This path is not valid. Use a relative path under the home folder, with at most 8 parts and 256 bytes. A part is not empty, `.` or `..`."
                .to_owned()
        }
        Error::Api { code, .. } if code == DOTFILE_ERROR_RESERVED_PATH => {
            "Perry owns this path (.config/git-credentials, .config/gh or .perry). Use another path."
                .to_owned()
        }
        Error::Api { code, .. } if code == DOTFILE_ERROR_INVALID_CONTENT => {
            "The content is not valid. A file has at most 256 KiB and no NUL character."
                .to_owned()
        }
        Error::Api { code, .. } if code == DOTFILE_ERROR_TOO_MANY => {
            "A level, or the effective set of a workspace, can have at most 100 files.".to_owned()
        }
        Error::Api { code, .. } if code == DOTFILE_ERROR_CONFLICT => {
            "A path cannot be a file and the folder of another path. Paths that differ only in case are one path."
                .to_owned()
        }
        _ => crate::model::settings::error_text(error),
    }
}

/// A check of a path and a text before the request. The server checks again.
fn check_input(path: &str, text: &str) -> Result<(), String> {
    check_path(path).map_err(|e| e.message().to_owned())?;
    check_content(text)
}

/// What the server has for one path, as this page sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PathState {
    /// An entry of this level with content.
    Own {
        content: String,
        revision: u64,
    },
    /// An entry of the workspace that hides the instance file.
    Unset {
        revision: u64,
    },
    /// No entry of this level, but the instance has the file (workspace page only).
    Inherited {
        content: String,
    },
    Missing,
}

/// The lists of the last load.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Data {
    /// The entries of this level.
    items: Vec<Dotfile>,
    inherited: Vec<InheritedDotfile>,
    effective: Vec<EffectiveDotfile>,
}

impl Data {
    /// Paths match without regard to case, as on the server.
    pub(crate) fn state(&self, path: &str) -> PathState {
        let same = |p: &str| p.eq_ignore_ascii_case(path);
        if let Some(f) = self.items.iter().find(|f| same(&f.path)) {
            return match &f.content {
                Some(content) if !f.unset => PathState::Own {
                    content: content.clone(),
                    revision: f.revision,
                },
                _ => PathState::Unset {
                    revision: f.revision,
                },
            };
        }
        match self.inherited.iter().find(|f| same(&f.path)) {
            Some(f) => PathState::Inherited {
                content: f.content.clone(),
            },
            None => PathState::Missing,
        }
    }

    fn inherits(&self, path: &str) -> bool {
        self.inherited
            .iter()
            .any(|f| f.path.eq_ignore_ascii_case(path))
    }
}

/// One line of the file list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Row {
    pub path: String,
    /// The source in words: "instance", "workspace", "workspace (replaces the instance file)"
    /// or "hidden in this workspace".
    pub source: String,
    pub detail: String,
}

fn rows(level: DotfileLevel, data: &Data) -> Vec<Row> {
    let detail_of = |path: &str| {
        data.items
            .iter()
            .find(|f| f.path.eq_ignore_ascii_case(path))
            .map(|f| {
                format!(
                    "updated {} · revision {}",
                    short_time(&f.updated_at),
                    f.revision
                )
            })
    };
    let mut out: Vec<Row> = Vec::new();
    match level {
        DotfileLevel::Global => {
            for f in &data.items {
                out.push(Row {
                    path: f.path.clone(),
                    source: "instance".to_owned(),
                    detail: detail_of(&f.path).unwrap_or_default(),
                });
            }
        }
        DotfileLevel::Workspace(_) => {
            for e in &data.effective {
                let (source, detail) = match e.source {
                    DotfileSource::Instance => (
                        "instance".to_owned(),
                        "from the instance, open to override it".to_owned(),
                    ),
                    DotfileSource::Workspace if data.inherits(&e.path) => (
                        "workspace (replaces the instance file)".to_owned(),
                        detail_of(&e.path).unwrap_or_default(),
                    ),
                    DotfileSource::Workspace => (
                        "workspace".to_owned(),
                        detail_of(&e.path).unwrap_or_default(),
                    ),
                };
                out.push(Row {
                    path: e.path.clone(),
                    source,
                    detail,
                });
            }
            for f in data.items.iter().filter(|f| f.unset) {
                out.push(Row {
                    path: f.path.clone(),
                    source: "hidden in this workspace".to_owned(),
                    detail: detail_of(&f.path).unwrap_or_default(),
                });
            }
        }
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    out
}

/// What waits for the answer to "discard your changes?".
#[derive(Debug, Clone, PartialEq, Eq)]
enum Pending {
    Select(String),
    New,
}

/// A button that needs a second click.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Confirm {
    Delete,
    Unset,
}

pub struct DotfilesView {
    ctx: Ctx,
    level: DotfileLevel,
    can_write: bool,
    data: Load<Data>,
    generation: u64,
    editor: Option<Editor>,
    /// The editor was opened on an "unset" entry. A save replaces that entry.
    base_unset: bool,
    path: Entity<TextInput>,
    text: Entity<TextInput>,
    error: Option<String>,
    busy: bool,
    pending: Option<Pending>,
    confirm: Option<Confirm>,
}

impl EventEmitter<SectionEvent> for DotfilesView {}

impl DotfilesView {
    /// Close the open confirm or form (`Escape`). Returns `true` if something closed.
    pub fn dismiss(&mut self, cx: &mut Context<Self>) -> bool {
        let closed = if self.confirm.take().is_some() {
            true
        } else {
            self.pending.take().is_some()
        };
        if closed {
            cx.notify();
        }
        closed
    }

    pub fn new(
        ctx: Ctx,
        level: DotfileLevel,
        can_write: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut view = Self {
            ctx,
            level,
            can_write,
            data: Load::Loading,
            generation: 0,
            editor: None,
            base_unset: false,
            path: cx.new(|cx| TextInput::single_line(".config/tool/config.yml", cx)),
            text: cx.new(|cx| TextInput::editor("File content", 18, cx)),
            error: None,
            busy: false,
            pending: None,
            confirm: None,
        };
        view.reload(window, cx);
        view
    }

    /// Load again when the page opens, if the user has no edits and nothing runs.
    pub fn refresh_if_clean(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.busy && !self.is_dirty(cx) {
            self.reload(window, cx);
        }
    }

    pub fn set_can_write(&mut self, can_write: bool, cx: &mut Context<Self>) {
        if self.can_write != can_write {
            self.can_write = can_write;
            cx.notify();
        }
    }

    /// `true` if the editor has text that is not saved.
    pub fn is_dirty(&self, cx: &gpui::App) -> bool {
        match &self.editor {
            Some(editor) => editor.dirty(self.path.read(cx).text(), self.text.read(cx).text()),
            None => false,
        }
    }

    fn set_text(&self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.text.update(cx, |i, cx| i.set_text(text, window, cx));
    }

    /// Load the lists again. Unsaved text stays (see `Editor::reconcile`).
    pub fn reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.generation += 1;
        let generation = self.generation;
        let (store, server, level) = (self.ctx.store.clone(), self.ctx.server, self.level);
        spawn_op(
            window,
            cx,
            async move {
                match level {
                    DotfileLevel::Global => Ok(Data {
                        items: store.global_dotfiles(server).await?,
                        ..Data::default()
                    }),
                    DotfileLevel::Workspace(ws) => {
                        let all = store.workspace_dotfiles(server, ws).await?;
                        Ok(Data {
                            items: all.items,
                            inherited: all.inherited,
                            effective: all.effective,
                        })
                    }
                }
            },
            move |this, result, window, cx| {
                if this.generation != generation {
                    return;
                }
                match result {
                    Ok(data) => this.apply_data(data, window, cx),
                    // An older server has no dotfile routes. A list that answers 404 or 405
                    // is such a server (or a workspace that the user cannot see).
                    Err(Error::Api {
                        status: 404 | 405, ..
                    }) => this.data = Load::Failed(UNSUPPORTED.to_owned()),
                    Err(e) => this.data = Load::Failed(dotfile_error_text(&e)),
                }
                cx.notify();
            },
        );
        cx.notify();
    }

    fn apply_data(&mut self, data: Data, window: &mut Window, cx: &mut Context<Self>) {
        // A new file got a 412 and the user pressed Reload: the path has an entry now. The
        // editor becomes the editor of that entry, and the text of the user stays.
        let new_path = self.path.read(cx).text().trim().to_owned();
        let text_now = self.text.read(cx).text().to_owned();
        let mut adopted_unset = false;
        if let Some(editor) = &mut self.editor
            && editor.is_new()
            && editor.conflict
        {
            match data.state(&new_path) {
                PathState::Own { content, revision } => {
                    editor.adopt_existing_raw(&new_path, &content, revision, &text_now);
                }
                PathState::Unset { revision } => {
                    editor.adopt_existing_raw(&new_path, "", revision, &text_now);
                    adopted_unset = true;
                }
                _ => {}
            }
        }
        if adopted_unset {
            self.base_unset = true;
        }
        let base_unset = self.base_unset;
        if let Some(editor) = &mut self.editor
            && !editor.is_new()
        {
            let state = data.state(&editor.path);
            let text_now = self.text.read(cx).text().to_owned();
            let outcome = match &state {
                PathState::Own { content, .. } | PathState::Inherited { content } => {
                    editor.reconcile(Some(content), &text_now)
                }
                // An editor that was opened on the unset entry has no content to compare.
                PathState::Unset { .. } if base_unset => Reconcile::Keep,
                PathState::Unset { .. } | PathState::Missing => editor.reconcile(None, &text_now),
            };
            match outcome {
                Reconcile::Keep => {}
                Reconcile::Replace(content) => self.set_text(&content, window, cx),
                Reconcile::Close => {
                    self.editor = None;
                    self.base_unset = false;
                    self.set_text("", window, cx);
                }
            }
            let text_after = self.text.read(cx).text().to_owned();
            if let Some(editor) = &mut self.editor {
                match &state {
                    // Take the revision of the server version. After a conflict the text of the
                    // user stays and the next save replaces the new version on purpose.
                    PathState::Own { content, revision } => {
                        editor.take_server_raw(content, *revision, &text_after);
                    }
                    // No entry here: the next save makes the workspace file, and only if it is
                    // still missing.
                    PathState::Inherited { .. } => {
                        editor.recreate = true;
                        editor.revision = 0;
                        editor.conflict = false;
                    }
                    PathState::Unset { revision } => {
                        editor.recreate = false;
                        editor.revision = *revision;
                        editor.conflict = false;
                    }
                    PathState::Missing => editor.file_gone(),
                }
            }
            if !matches!(state, PathState::Unset { .. }) {
                self.base_unset = false;
            }
        }
        self.data = Load::Ready(data);
    }

    fn select(&mut self, path: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        if self
            .editor
            .as_ref()
            .is_some_and(|e| !e.is_new() && e.path.eq_ignore_ascii_case(path))
        {
            return;
        }
        if self.is_dirty(cx) {
            self.pending = Some(Pending::Select(path.to_owned()));
            cx.notify();
            return;
        }
        self.open_file(path, window, cx);
    }

    fn open_file(&mut self, path: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(state) = self.data.ready().map(|d| d.state(path)) else {
            return;
        };
        let (editor, text, unset) = match state {
            PathState::Own { content, revision } => (
                Editor {
                    revision,
                    ..Editor::open(path, &content)
                },
                content,
                false,
            ),
            PathState::Inherited { content } => (
                Editor {
                    recreate: true,
                    ..Editor::open(path, &content)
                },
                content,
                false,
            ),
            PathState::Unset { revision } => (
                Editor {
                    revision,
                    ..Editor::open(path, "")
                },
                String::new(),
                true,
            ),
            PathState::Missing => return,
        };
        self.editor = Some(editor);
        self.base_unset = unset;
        self.set_text(&text, window, cx);
        self.pending = None;
        self.confirm = None;
        self.error = None;
        cx.notify();
    }

    fn new_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy || !self.can_write {
            return;
        }
        if self.is_dirty(cx) {
            self.pending = Some(Pending::New);
            cx.notify();
            return;
        }
        self.start_new_file(window, cx);
    }

    fn start_new_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.editor = Some(Editor::new_file());
        self.base_unset = false;
        self.path.update(cx, |i, cx| i.set_text("", window, cx));
        self.set_text("", window, cx);
        self.pending = None;
        self.confirm = None;
        self.error = None;
        crate::widgets::input::focus_input(&self.path, window, cx);
        cx.notify();
    }

    fn discard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.pending.take() {
            Some(Pending::Select(path)) => self.open_file(&path, window, cx),
            Some(Pending::New) => self.start_new_file(window, cx),
            None => {}
        }
    }

    /// Put the saved text back into the editor.
    fn revert(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = &mut self.editor else {
            return;
        };
        editor.server_changed = false;
        let original = editor.original.clone().unwrap_or_default();
        self.set_text(&original, window, cx);
        cx.notify();
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy || !self.can_write {
            return;
        }
        let Some(editor) = &self.editor else { return };
        let path = if editor.is_new() {
            self.path.read(cx).text().trim().to_owned()
        } else {
            editor.path.clone()
        };
        let text = self.text.read(cx).text().to_owned();
        if let Err(e) = check_input(&path, &text) {
            self.error = Some(e);
            cx.notify();
            return;
        }
        let when = editor.write_condition();
        self.busy = true;
        self.error = None;
        let (store, server, level) = (self.ctx.store.clone(), self.ctx.server, self.level);
        let (saved_path, saved_text) = (path.clone(), text.clone());
        spawn_op(
            window,
            cx,
            async move { store.put_dotfile(server, level, &path, &text, when).await },
            move |this, result, window, cx| {
                this.busy = false;
                match result {
                    Ok(saved) => {
                        let text_now = this.text.read(cx).text().to_owned();
                        if let Some(editor) = &mut this.editor {
                            editor.saved(&saved_path, &saved_text, &text_now);
                            editor.revision = saved.value.revision;
                        }
                        this.base_unset = false;
                        let flash = match sync_note(saved.sync, "File") {
                            Some(note) => Flash::Warn(note),
                            None => Flash::Info(format!("{saved_path} saved.")),
                        };
                        cx.emit(SectionEvent::Flash(flash));
                        // A fresh list shows the changes of other users too.
                        this.reload(window, cx);
                    }
                    // Someone else changed the file. Keep the text and offer a reload.
                    Err(e) if e.is_precondition_failed() => {
                        if let Some(editor) = &mut this.editor {
                            editor.mark_conflict();
                        }
                    }
                    // Keep the text. The text of the error says what is wrong.
                    Err(e) => this.error = Some(dotfile_error_text(&e)),
                }
                cx.notify();
            },
        );
        cx.notify();
    }

    /// Hide the instance file of the open path in this workspace.
    fn unset(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let DotfileLevel::Workspace(ws) = self.level else {
            return;
        };
        let Some(editor) = &self.editor else { return };
        if editor.is_new() || self.busy || !self.can_write {
            return;
        }
        let path = editor.path.clone();
        let when = editor.write_condition();
        self.confirm = None;
        self.busy = true;
        self.error = None;
        let (store, server) = (self.ctx.store.clone(), self.ctx.server);
        let hidden = path.clone();
        spawn_op(
            window,
            cx,
            async move { store.unset_dotfile(server, ws, &path, when).await },
            move |this, result, window, cx| {
                this.busy = false;
                match result {
                    Ok(done) => {
                        this.close_editor_of(&hidden, window, cx);
                        let flash = match sync_note(done.sync, "Unset") {
                            Some(note) => Flash::Warn(note),
                            None => Flash::Info(format!("{hidden} is hidden in this workspace.")),
                        };
                        cx.emit(SectionEvent::Flash(flash));
                        this.reload(window, cx);
                    }
                    Err(e) if e.is_precondition_failed() => {
                        if let Some(editor) = &mut this.editor {
                            editor.mark_conflict();
                        }
                    }
                    Err(e) => this.error = Some(dotfile_error_text(&e)),
                }
                cx.notify();
            },
        );
        cx.notify();
    }

    fn close_editor_of(&mut self, path: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .editor
            .as_ref()
            .is_some_and(|e| e.path.eq_ignore_ascii_case(path))
        {
            self.editor = None;
            self.base_unset = false;
            self.set_text("", window, cx);
        }
    }

    /// Delete the entry of this level. The route has no revision condition.
    fn delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = &self.editor else { return };
        if editor.is_new() || self.busy || !self.can_write {
            return;
        }
        let path = editor.path.clone();
        self.confirm = None;
        self.busy = true;
        self.error = None;
        let (store, server, level) = (self.ctx.store.clone(), self.ctx.server, self.level);
        let deleted = path.clone();
        spawn_op(
            window,
            cx,
            async move { store.delete_dotfile(server, level, &path).await },
            move |this, result, window, cx| {
                this.busy = false;
                match result {
                    Ok(sync) => {
                        this.close_editor_of(&deleted, window, cx);
                        let flash = match sync_note(sync, "Deletion") {
                            Some(note) => Flash::Warn(note),
                            None => Flash::Info(format!("{deleted} deleted.")),
                        };
                        cx.emit(SectionEvent::Flash(flash));
                        this.reload(window, cx);
                    }
                    Err(e) => {
                        this.error = Some(dotfile_error_text(&e));
                        // The file may be gone already. A fresh list shows the truth.
                        this.reload(window, cx);
                    }
                }
                cx.notify();
            },
        );
        cx.notify();
    }

    // ---- render ----

    fn render_files(&self, stack: bool, cx: &mut Context<Self>) -> AnyElement {
        let mut list: Vec<AnyElement> = Vec::new();
        if let Some(state) = load_state(&self.data, cx) {
            list.push(div().px_4().py_3().child(state).into_any_element());
        }
        if let Load::Ready(data) = &self.data {
            let all = rows(self.level, data);
            if all.is_empty() {
                list.push(
                    div()
                        .px_4()
                        .py_3()
                        .child(muted("No dotfiles at this level.", cx))
                        .into_any_element(),
                );
            }
            for (i, row) in all.iter().enumerate() {
                let path = row.path.clone();
                let open = self
                    .editor
                    .as_ref()
                    .is_some_and(|e| !e.is_new() && e.path.eq_ignore_ascii_case(&row.path));
                let dirty = open && self.is_dirty(cx);
                let desc = muted(
                    if row.detail.is_empty() {
                        row.source.clone()
                    } else {
                        format!("{} · {}", row.source, row.detail)
                    },
                    cx,
                )
                .into_any_element();
                let idle = if row.source == "instance"
                    && matches!(self.level, DotfileLevel::Workspace(_))
                {
                    "Override"
                } else {
                    "Open"
                };
                list.push(
                    settings_row(
                        format!("{}{}", row.path, if dirty { " •" } else { "" }),
                        Some(desc),
                        choice(("file", i), if open { "Editing" } else { idle }, open, cx)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.select(&path, window, cx)
                            })),
                        stack,
                    )
                    .into_any_element(),
                );
            }
        }
        if self.can_write && matches!(self.data, Load::Ready(_)) {
            list.push(
                settings_row(
                    "New file",
                    Some(muted("Add a file under the home folder.", cx).into_any_element()),
                    button("new-file", "New file", Kind::Primary, cx)
                        .on_click(cx.listener(|this, _, window, cx| this.new_file(window, cx))),
                    stack,
                )
                .into_any_element(),
            );
        }
        section_card("Files", list, cx).into_any_element()
    }

    /// A line about the source of the open file.
    fn source_note(&self, editor: &Editor) -> Option<&'static str> {
        let data = self.data.ready()?;
        if editor.is_new() || !matches!(self.level, DotfileLevel::Workspace(_)) {
            return None;
        }
        match data.state(&editor.path) {
            PathState::Inherited { .. } => Some(
                "This file comes from the instance. Save to make a workspace file that replaces it.",
            ),
            PathState::Unset { .. } => Some(
                "The instance file is hidden in this workspace. Save to use your own file, or delete this entry to get the instance file back.",
            ),
            PathState::Own { .. } if data.inherits(&editor.path) => {
                Some("This workspace file replaces the instance file.")
            }
            _ => None,
        }
    }

    fn render_editor(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let t = theme(cx).clone();
        let Some(editor) = &self.editor else {
            return div().child(muted("Select a file.", cx)).into_any_element();
        };
        let dirty = self.is_dirty(cx);
        let mut col = card(cx).min_w_0().gap_2();
        let shown_path = if editor.is_new() {
            self.path.read(cx).text().trim().to_owned()
        } else {
            editor.path.clone()
        };
        if editor.is_new() {
            col = col.child(field("Path under the home folder", &self.path, cx));
        } else {
            col = col.child(title(&editor.path));
        }
        if !shown_path.is_empty() {
            col = col.child(muted(
                if is_private_path(&shown_path) {
                    "Perry writes this file with mode 0600."
                } else {
                    "Perry writes this file with mode 0644."
                },
                cx,
            ));
        }
        if let Some(note) = self.source_note(editor) {
            col = col.child(muted(note, cx));
        }
        if let Some(pending) = &self.pending {
            let what = match pending {
                Pending::Select(path) => format!("open {path}"),
                Pending::New => "start a new file".to_owned(),
            };
            col = col.child(
                card(cx)
                    .child(div().text_color(t.warn).child(format!(
                        "You have unsaved changes. Discard them and {what}?"
                    )))
                    .child(
                        button_row()
                            .child(
                                button("discard", "Discard changes", Kind::Danger, cx).on_click(
                                    cx.listener(|this, _, window, cx| this.discard(window, cx)),
                                ),
                            )
                            .child(
                                button("keep-editing", "Keep editing", Kind::Plain, cx).on_click(
                                    cx.listener(|this, _, _, cx| {
                                        this.pending = None;
                                        cx.notify();
                                    }),
                                ),
                            ),
                    ),
            );
        }
        if editor.conflict {
            col =
                col.child(
                    card(cx)
                        .child(div().text_color(t.warn).child(if editor.is_new() {
                            "A file with this path exists now. Reload to see it. Your text is kept."
                                .to_owned()
                        } else {
                            format!("{CHANGED_BY_SOMEONE_ELSE} Your text is kept.")
                        }))
                        .child(button_row().child(
                            button("reload-conflict", "Reload", Kind::Primary, cx).on_click(
                                cx.listener(|this, _, window, cx| this.reload(window, cx)),
                            ),
                        )),
                );
        }
        if editor.server_changed {
            col = col.child(div().text_color(t.warn).text_size(px(12.)).child(
                "This file changed on the server after you opened it. Your text is not \
                     saved. A save replaces the new server version.",
            ));
        }
        if self.can_write {
            col = col.child(self.text.clone());
        } else {
            let content = self.text.read(cx).text().to_owned();
            col = col.child(
                div()
                    .id("readonly-text")
                    .max_h(px(380.))
                    .overflow_y_scroll()
                    .p_2()
                    .rounded_md()
                    .border_1()
                    .border_color(t.border)
                    .bg(t.bg)
                    .font_family(crate::theme::CODE_FONT)
                    .text_size(px(12.))
                    .child(content),
            );
        }
        col = col.children(error_line(&self.error, cx));
        if self.can_write {
            col = col.child(self.render_buttons(editor, dirty, cx));
        }
        col.into_any_element()
    }

    fn render_buttons(&self, editor: &Editor, dirty: bool, cx: &mut Context<Self>) -> AnyElement {
        let state = self.data.ready().map(|d| d.state(&editor.path));
        let has_entry = matches!(state, Some(PathState::Own { .. } | PathState::Unset { .. }));
        let can_unset = matches!(self.level, DotfileLevel::Workspace(_))
            && !editor.is_new()
            && self.data.ready().is_some_and(|d| d.inherits(&editor.path))
            && !matches!(state, Some(PathState::Unset { .. }));
        let is_unset_entry = matches!(state, Some(PathState::Unset { .. }));
        let inherits = self.data.ready().is_some_and(|d| d.inherits(&editor.path));
        let delete_idle = match (self.level, is_unset_entry, inherits) {
            (DotfileLevel::Workspace(_), true, _) => "Restore instance file",
            (DotfileLevel::Workspace(_), false, true) => "Delete workspace file",
            _ => "Delete file",
        };
        let delete_sure = if self.confirm == Some(Confirm::Delete) {
            if dirty {
                "Confirm delete (drops your text)"
            } else {
                "Confirm delete"
            }
        } else {
            delete_idle
        };
        let unset_label = if self.confirm == Some(Confirm::Unset) {
            if dirty {
                "Confirm unset (drops your text)"
            } else {
                "Confirm unset"
            }
        } else {
            "Unset in this workspace"
        };
        button_row()
            .child(
                button(
                    "save-file",
                    if self.busy { "Working…" } else { "Save" },
                    Kind::Primary,
                    cx,
                )
                .on_click(cx.listener(|this, _, window, cx| this.save(window, cx))),
            )
            .when(dirty && !editor.is_new(), |d| {
                d.child(
                    button("revert-file", "Revert", Kind::Plain, cx)
                        .on_click(cx.listener(|this, _, window, cx| this.revert(window, cx))),
                )
            })
            .when(can_unset, |d| {
                d.child(
                    button("unset-file", unset_label, Kind::Danger, cx).on_click(cx.listener(
                        |this, _, window, cx| {
                            if this.confirm == Some(Confirm::Unset) {
                                this.unset(window, cx);
                            } else {
                                this.confirm = Some(Confirm::Unset);
                                cx.notify();
                            }
                        },
                    )),
                )
            })
            .when(has_entry, |d| {
                d.child(
                    button("delete-file", delete_sure, Kind::Danger, cx).on_click(cx.listener(
                        |this, _, window, cx| {
                            if this.confirm == Some(Confirm::Delete) {
                                this.delete(window, cx);
                            } else {
                                this.confirm = Some(Confirm::Delete);
                                cx.notify();
                            }
                        },
                    )),
                )
            })
            .into_any_element()
    }
}

impl Render for DotfilesView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let stack = rows_stack(window);
        let intro = match self.level {
            DotfileLevel::Global => {
                "Perry writes these files into the home folder of each workspace container at each start and after each change. A workspace file with the same path replaces the instance file."
            }
            DotfileLevel::Workspace(_) => {
                "Perry writes the effective files into the home folder of this container at each start and after each change. A file here replaces the instance file of the same path. Unset hides an instance file."
            }
        };
        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_end()
                    .child(
                        button("reload-files", "Reload", Kind::Plain, cx)
                            .on_click(cx.listener(|this, _, window, cx| this.reload(window, cx))),
                    ),
            )
            .child(muted(intro, cx))
            .child(muted(
                format!(
                    "A file has at most {} KiB. A level has at most 100 files. A dotfile can hold a token, so only owners and admins can read these files. Perry does not touch files that it did not write.",
                    MAX_FILE_BYTES / 1024
                ),
                cx,
            ))
            .when(!self.can_write, |d| {
                d.child(muted("You can read these files, but not change them.", cx))
            })
            .child(self.render_files(stack, cx))
            .child(self.render_editor(cx))
    }
}

#[cfg(test)]
impl DotfilesView {
    /// The rows of the list: `(path, source)`.
    pub(crate) fn test_rows(&self) -> Vec<(String, String)> {
        self.data
            .ready()
            .map(|d| {
                rows(self.level, d)
                    .into_iter()
                    .map(|r| (r.path, r.source))
                    .collect()
            })
            .unwrap_or_default()
    }

    pub(crate) fn test_load_error(&self) -> Option<&str> {
        match &self.data {
            Load::Failed(text) => Some(text),
            _ => None,
        }
    }

    pub(crate) fn test_loaded(&self) -> bool {
        matches!(self.data, Load::Ready(_))
    }

    pub(crate) fn test_select(&mut self, path: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.select(path, window, cx);
    }

    pub(crate) fn test_new_file(
        &mut self,
        path: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.new_file(window, cx);
        self.path.update(cx, |i, cx| i.set_text(path, window, cx));
    }

    pub(crate) fn test_type(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.set_text(text, window, cx);
    }

    pub(crate) fn test_text(&self, cx: &gpui::App) -> String {
        self.text.read(cx).text().to_owned()
    }

    pub(crate) fn test_save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.save(window, cx);
    }

    pub(crate) fn test_unset(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.unset(window, cx);
    }

    pub(crate) fn test_delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.delete(window, cx);
    }

    pub(crate) fn test_discard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.discard(window, cx);
    }

    pub(crate) fn test_reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.reload(window, cx);
    }

    pub(crate) fn test_pending(&self) -> bool {
        self.pending.is_some()
    }

    pub(crate) fn test_error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub(crate) fn test_busy(&self) -> bool {
        self.busy
    }

    pub(crate) fn test_conflict(&self) -> bool {
        self.editor.as_ref().is_some_and(|e| e.conflict)
    }

    pub(crate) fn test_server_changed(&self) -> bool {
        self.editor.as_ref().is_some_and(|e| e.server_changed)
    }

    pub(crate) fn test_open_path(&self) -> Option<String> {
        self.editor
            .as_ref()
            .filter(|e| !e.is_new())
            .map(|e| e.path.clone())
    }
}

#[cfg(test)]
mod unit_tests {
    use super::*;

    fn file(path: &str, content: Option<&str>, revision: u64) -> Dotfile {
        Dotfile {
            path: path.to_owned(),
            content: content.map(str::to_owned),
            unset: content.is_none(),
            revision,
            updated_by: None,
            updated_at: "2026-03-05T00:00:00Z".to_owned(),
        }
    }

    fn data() -> Data {
        Data {
            items: vec![file(".NPMRC", None, 4), file(".zshrc", Some(""), 5)],
            inherited: vec![
                InheritedDotfile {
                    path: ".gitconfig".to_owned(),
                    content: "a".to_owned(),
                },
                InheritedDotfile {
                    path: ".npmrc".to_owned(),
                    content: "b".to_owned(),
                },
            ],
            effective: vec![
                EffectiveDotfile {
                    path: ".gitconfig".to_owned(),
                    content: "a".to_owned(),
                    source: DotfileSource::Instance,
                },
                EffectiveDotfile {
                    path: ".zshrc".to_owned(),
                    content: String::new(),
                    source: DotfileSource::Workspace,
                },
            ],
        }
    }

    #[test]
    fn state_matches_without_case_and_tells_the_four_cases() {
        let d = data();
        assert_eq!(d.state(".npmrc"), PathState::Unset { revision: 4 });
        assert_eq!(
            d.state(".ZSHRC"),
            PathState::Own {
                content: String::new(),
                revision: 5
            }
        );
        assert_eq!(
            d.state(".GitConfig"),
            PathState::Inherited {
                content: "a".to_owned()
            }
        );
        assert_eq!(d.state(".other"), PathState::Missing);
    }

    #[test]
    fn rows_name_the_source_and_include_unset_entries() {
        let r = rows(
            DotfileLevel::Workspace("0190b000-0000-7000-8000-000000000001".parse().unwrap()),
            &data(),
        );
        let got: Vec<(&str, &str)> = r
            .iter()
            .map(|r| (r.path.as_str(), r.source.as_str()))
            .collect();
        assert_eq!(
            got,
            vec![
                (".NPMRC", "hidden in this workspace"),
                (".gitconfig", "instance"),
                (".zshrc", "workspace"),
            ]
        );
    }

    #[test]
    fn errors_have_clear_texts() {
        let api = |status, code: &str| Error::Api {
            status,
            code: code.to_owned(),
            message: "raw".to_owned(),
        };
        assert!(dotfile_error_text(&api(400, "reserved_path")).contains("Perry owns"));
        assert!(dotfile_error_text(&api(400, "too_many")).contains("100"));
        assert!(dotfile_error_text(&api(400, "path_conflict")).contains("folder"));
        assert!(dotfile_error_text(&api(403, "forbidden")).contains("owner"));
        assert!(check_input("../x", "").is_err());
        assert!(check_input(".x", "a\0b").is_err());
        assert!(check_input(".x", "").is_ok());
    }
}
