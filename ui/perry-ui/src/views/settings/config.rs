//! Config layer files: a file list and a text editor, for the global layer and for one
//! workspace layer (design section 10).
//!
//! The editor never drops text that the user typed:
//! - A switch to another file, or a new file, asks first when the text has unsaved changes.
//! - A reload keeps unsaved text. It only warns if the server has another version.
//! - A save keeps text that the user typed while the request ran.
//! - A failed save keeps the text and shows the message of the server.

use super::common::{
    Ctx, Flash, Load, SectionEvent, button_row, card, choice, load_state, muted, rows_stack,
    section_card, settings_row, spawn_op, title,
};
use crate::model::settings::CHANGED_BY_SOMEONE_ELSE;
use crate::model::settings::{
    Editor, Reconcile, check_layer_path, error_text, sort_files, sync_note,
};
use crate::theme::theme;
use crate::views::dialogs::{error_line, field};
use crate::widgets::{Kind, TextInput, button};
use gpui::{
    AnyElement, AppContext as _, Context, Entity, EventEmitter, IntoElement, Render, Window, div,
    prelude::*, px,
};
use perry_client_core::ConfigTarget;
use perry_protocol::ConfigFile;

/// What waits for the answer to "discard your changes?".
#[derive(Debug, Clone, PartialEq, Eq)]
enum Pending {
    Select(String),
    New,
}

pub struct ConfigView {
    ctx: Ctx,
    target: ConfigTarget,
    can_write: bool,
    files: Load<Vec<ConfigFile>>,
    generation: u64,
    editor: Option<Editor>,
    path: Entity<TextInput>,
    text: Entity<TextInput>,
    error: Option<String>,
    busy: bool,
    pending: Option<Pending>,
    confirm_delete: bool,
}

impl EventEmitter<SectionEvent> for ConfigView {}

impl ConfigView {
    /// Close the open confirm or form (`Escape`). Returns `true` if something closed.
    pub fn dismiss(&mut self, cx: &mut Context<Self>) -> bool {
        let closed = if std::mem::take(&mut self.confirm_delete) {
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
        target: ConfigTarget,
        can_write: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut view = Self {
            ctx,
            target,
            can_write,
            files: Load::Loading,
            generation: 0,
            editor: None,
            path: cx.new(|cx| TextInput::single_line("skills/review/SKILL.md", cx)),
            text: cx.new(|cx| TextInput::editor("File content", 18, cx)),
            error: None,
            busy: false,
            pending: None,
            confirm_delete: false,
        };
        view.reload(window, cx);
        view
    }

    pub fn set_can_write(&mut self, can_write: bool, cx: &mut Context<Self>) {
        if self.can_write != can_write {
            self.can_write = can_write;
            cx.notify();
        }
    }

    /// `true` if the editor has text that is not saved.
    pub fn is_dirty(&self, cx: &gpui::App) -> bool {
        // Not tied to `can_write`: text that the user typed stays protected when a role change
        // makes the editor read-only.
        match &self.editor {
            Some(editor) => editor.dirty(self.path.read(cx).text(), self.text.read(cx).text()),
            None => false,
        }
    }

    fn set_text(&self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.text.update(cx, |i, cx| i.set_text(text, window, cx));
    }

    /// Load the file list again. Unsaved text stays (see `Editor::reconcile`).
    pub fn reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.generation += 1;
        let generation = self.generation;
        let (store, server, target) = (self.ctx.store.clone(), self.ctx.server, self.target);
        spawn_op(
            window,
            cx,
            async move { store.config_files(server, target).await },
            move |this, result, window, cx| {
                if this.generation != generation {
                    return;
                }
                match result {
                    Ok(mut files) => {
                        sort_files(&mut files);
                        this.apply_files(files, window, cx);
                    }
                    Err(e) => this.files = Load::Failed(error_text(&e)),
                }
                cx.notify();
            },
        );
        cx.notify();
    }

    fn apply_files(&mut self, files: Vec<ConfigFile>, window: &mut Window, cx: &mut Context<Self>) {
        // A new file got a 412 and the user pressed Reload: the path exists now. The editor
        // becomes the editor of that file, and the text of the user stays.
        let new_path = self.path.read(cx).text().trim().to_owned();
        let text_now = self.text.read(cx).text().to_owned();
        if let Some(editor) = &mut self.editor
            && editor.is_new()
            && editor.conflict
            && let Some(file) = files.iter().find(|f| f.path == new_path)
        {
            editor.adopt_existing(file, &text_now);
        }
        if let Some(editor) = &mut self.editor
            && !editor.is_new()
        {
            let file = files.iter().find(|f| f.path == editor.path);
            let text_now = self.text.read(cx).text().to_owned();
            match editor.reconcile(file.map(|f| f.content.as_str()), &text_now) {
                Reconcile::Keep => {}
                Reconcile::Replace(content) => self.set_text(&content, window, cx),
                Reconcile::Close => {
                    self.editor = None;
                    self.set_text("", window, cx);
                }
            }
            // Take the revision of the server version. After a conflict the user's text stays
            // and the next save replaces the new version on purpose.
            let text_after = self.text.read(cx).text().to_owned();
            match (&mut self.editor, file) {
                (Some(editor), Some(file)) => editor.take_server(file, &text_after),
                (Some(editor), None) => editor.file_gone(),
                _ => {}
            }
        }
        self.files = Load::Ready(files);
    }

    fn select(&mut self, path: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        if self
            .editor
            .as_ref()
            .is_some_and(|e| !e.is_new() && e.path == path)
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
        let Some(file) = self
            .files
            .ready()
            .and_then(|files| files.iter().find(|f| f.path == path))
            .cloned()
        else {
            return;
        };
        self.editor = Some(Editor::open_file(&file));
        self.set_text(&file.content, window, cx);
        self.pending = None;
        self.confirm_delete = false;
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
        self.path.update(cx, |i, cx| i.set_text("", window, cx));
        self.set_text("", window, cx);
        self.pending = None;
        self.confirm_delete = false;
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
        if let Err(e) = check_layer_path(&path) {
            self.error = Some(e.to_owned());
            cx.notify();
            return;
        }
        let text = self.text.read(cx).text().to_owned();
        let when = editor.write_condition();
        self.busy = true;
        self.error = None;
        let (store, server, target) = (self.ctx.store.clone(), self.ctx.server, self.target);
        let (saved_path, saved_text) = (path.clone(), text.clone());
        spawn_op(
            window,
            cx,
            async move {
                store
                    .put_config_file(server, target, &path, &text, when)
                    .await
            },
            move |this, result, window, cx| {
                this.busy = false;
                match result {
                    Ok(saved) => {
                        let text_now = this.text.read(cx).text().to_owned();
                        if let Some(editor) = &mut this.editor {
                            editor.saved(&saved_path, &saved_text, &text_now);
                            editor.revision = saved.value.revision;
                        }
                        this.upsert(saved.value);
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
                    // Keep the text. The message of the server says what is wrong.
                    Err(e) => this.error = Some(error_text(&e)),
                }
                cx.notify();
            },
        );
        cx.notify();
    }

    fn upsert(&mut self, file: ConfigFile) {
        if let Load::Ready(files) = &mut self.files {
            match files.iter_mut().find(|f| f.path == file.path) {
                Some(existing) => *existing = file,
                None => files.push(file),
            }
            sort_files(files);
        }
    }

    fn delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = &self.editor else { return };
        if editor.is_new() || self.busy || !self.can_write {
            return;
        }
        let path = editor.path.clone();
        self.confirm_delete = false;
        self.busy = true;
        self.error = None;
        let (store, server, target) = (self.ctx.store.clone(), self.ctx.server, self.target);
        let deleted = path.clone();
        spawn_op(
            window,
            cx,
            async move { store.delete_config_file(server, target, &path).await },
            move |this, result, window, cx| {
                this.busy = false;
                match result {
                    Ok(sync) => {
                        if let Load::Ready(files) = &mut this.files {
                            files.retain(|f| f.path != deleted);
                        }
                        if this.editor.as_ref().is_some_and(|e| e.path == deleted) {
                            this.editor = None;
                            this.set_text("", window, cx);
                        }
                        let flash = match sync_note(sync, "Deletion") {
                            Some(note) => Flash::Warn(note),
                            None => Flash::Info(format!("{deleted} deleted.")),
                        };
                        cx.emit(SectionEvent::Flash(flash));
                        this.reload(window, cx);
                    }
                    Err(e) => this.error = Some(error_text(&e)),
                }
                cx.notify();
            },
        );
        cx.notify();
    }

    // ---- render ----

    fn render_files(&self, stack: bool, cx: &mut Context<Self>) -> AnyElement {
        let mut rows: Vec<AnyElement> = Vec::new();
        if let Some(state) = load_state(&self.files, cx) {
            rows.push(div().px_4().py_3().child(state).into_any_element());
        }
        if let Load::Ready(files) = &self.files {
            if files.is_empty() {
                rows.push(
                    div()
                        .px_4()
                        .py_3()
                        .child(muted("No files in this layer.", cx))
                        .into_any_element(),
                );
            }
            for (i, f) in files.iter().enumerate() {
                let path = f.path.clone();
                let open = self
                    .editor
                    .as_ref()
                    .is_some_and(|e| !e.is_new() && e.path == f.path);
                let dirty = open && self.is_dirty(cx);
                let desc = muted(
                    format!(
                        "updated {} · revision {}",
                        crate::model::settings::short_time(&f.updated_at),
                        f.revision
                    ),
                    cx,
                )
                .into_any_element();
                rows.push(
                    settings_row(
                        format!("{}{}", f.path, if dirty { " •" } else { "" }),
                        Some(desc),
                        choice(("file", i), if open { "Editing" } else { "Open" }, open, cx)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.select(&path, window, cx)
                            })),
                        stack,
                    )
                    .into_any_element(),
                );
            }
        }
        if self.can_write {
            rows.push(
                settings_row(
                    "New file",
                    Some(muted("Add a file to this layer.", cx).into_any_element()),
                    button("new-file", "New file", Kind::Primary, cx)
                        .on_click(cx.listener(|this, _, window, cx| this.new_file(window, cx))),
                    stack,
                )
                .into_any_element(),
            );
        }
        section_card("Files", rows, cx).into_any_element()
    }

    fn render_editor(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let t = theme(cx).clone();
        let Some(editor) = &self.editor else {
            return div().child(muted("Select a file.", cx)).into_any_element();
        };
        let dirty = self.is_dirty(cx);
        let mut col = card(cx).min_w_0().gap_2();
        if editor.is_new() {
            col = col.child(field("File path in the layer", &self.path, cx));
        } else {
            col = col.child(title(&editor.path));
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
            let confirming = self.confirm_delete;
            col =
                col.child(
                    button_row()
                        .child(
                            button(
                                "save-file",
                                if self.busy { "Saving…" } else { "Save" },
                                Kind::Primary,
                                cx,
                            )
                            .on_click(cx.listener(|this, _, window, cx| this.save(window, cx))),
                        )
                        .when(dirty && !editor.is_new(), |d| {
                            d.child(button("revert-file", "Revert", Kind::Plain, cx).on_click(
                                cx.listener(|this, _, window, cx| this.revert(window, cx)),
                            ))
                        })
                        .when(!editor.is_new(), |d| {
                            d.child(
                                button(
                                    "delete-file",
                                    if confirming {
                                        "Confirm delete"
                                    } else {
                                        "Delete file"
                                    },
                                    Kind::Danger,
                                    cx,
                                )
                                .on_click(cx.listener(
                                    |this, _, window, cx| {
                                        if this.confirm_delete {
                                            this.delete(window, cx);
                                        } else {
                                            this.confirm_delete = true;
                                            cx.notify();
                                        }
                                    },
                                )),
                            )
                        }),
                );
        }
        col.into_any_element()
    }
}

impl Render for ConfigView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let stack = rows_stack(window);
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
            .child(muted(
                "Pi reads AGENTS.md, settings.json, skills, prompts and extensions from these files. \
                 Live sessions get a change after /reload or a restart.",
                cx,
            ))
            .when(!self.can_write, |d| {
                d.child(muted("You can read this layer, but not change it.", cx))
            })
            .child(self.render_files(stack, cx))
            .child(self.render_editor(cx))
    }
}

#[cfg(test)]
impl ConfigView {
    pub(crate) fn test_files(&self) -> Vec<String> {
        self.files
            .ready()
            .map(|f| f.iter().map(|f| f.path.clone()).collect())
            .unwrap_or_default()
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

    pub(crate) fn test_discard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.discard(window, cx);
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

    pub(crate) fn test_reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.reload(window, cx);
    }
}
