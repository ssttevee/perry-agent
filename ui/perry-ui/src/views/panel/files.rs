//! The Files tab: the changes list and the file tree of the session. It also holds the state
//! of the `file:` tabs (`file.rs` draws them).
//!
//! `FilesPanel` is one GPUI entity for the whole window. `PanelUi` creates it when the panel
//! shows a Files or File tab for the first time. It keeps a [`SessionFiles`] for each session.
//! The state without GPUI is in `model::files` and `model::file_diff`.
//!
//! - Changes: `session_changes` loads the list. A click opens `PanelTab::File(path)` in diff
//!   mode.
//! - All files: `session_files` loads one folder when the user opens it. The filter field
//!   filters the loaded names. A click on a file opens it in file mode.
//! - The changes list loads again when the session ends an `edit`, `write` or `bash` tool call
//!   (`on_session_changed`) and when the user presses refresh. The open file tabs load again
//!   with it.

use crate::model::file_diff::{DiffLine, parse_diff};
use crate::model::files::{
    FileBody, FileMode, FileTree, ListMode, Loadable, ToolWatch, TreeRow, split_path, status_letter,
};
use crate::model::markdown_doc::{self, Document};
use crate::theme::{size, theme};
use crate::views::store_model::{ModelEvent, StoreModel};
use crate::widgets::{Changed, SelectionModel, TextInput, icon};
use gpui::{
    AnyElement, App, Context, Entity, EventEmitter, FocusHandle, IntoElement, ListAlignment,
    ListState, Rgba, SharedString, Subscription, UniformListScrollHandle, div, prelude::*, px,
    uniform_list,
};
use perry_client_core::session::ToolStatus;
use perry_client_core::{ClientStore, SessionKey};
use perry_protocol::rest::{ChangeStatus, FileChange, FileKind};
use std::collections::HashMap;
use std::sync::Arc;

/// The height of one row of a list.
const ROW_HEIGHT: f32 = 28.;

/// What the Files views ask of the panel frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum FilesEvent {
    /// Open (or show) the `file:` tab of this path.
    OpenFile { key: SessionKey, path: String },
}

impl EventEmitter<FilesEvent> for FilesPanel {}

/// A diff with its lines. `texts` has the text of each line for the selection and for copy.
pub(super) struct ParsedDiff {
    pub(super) lines: Vec<DiffLine>,
    pub(super) texts: Vec<String>,
    pub(super) truncated: bool,
    /// The number of digits of the largest line number, for the width of the gutters.
    pub(super) digits: usize,
}

impl ParsedDiff {
    pub(super) fn new(diff: &str, truncated: bool) -> Self {
        let lines = parse_diff(diff);
        let top = lines
            .iter()
            .flat_map(|l| [l.old, l.new])
            .flatten()
            .max()
            .unwrap_or(0);
        Self {
            texts: lines.iter().map(|l| l.text.clone()).collect(),
            digits: top.to_string().len(),
            lines,
            truncated,
        }
    }
}

/// The parsed markdown of a file, with the scroll state of its preview. The text is parsed
/// once for each load, not at each draw.
pub(super) struct Preview {
    pub(super) doc: Arc<Document>,
    pub(super) list: ListState,
}

impl Preview {
    fn new(doc: Document) -> Self {
        let list = ListState::new(doc.blocks.len(), ListAlignment::Top, px(800.));
        Self {
            doc: Arc::new(doc),
            list,
        }
    }
}

/// The state of one `file:` tab.
pub(super) struct FileTab {
    pub(super) mode: FileMode,
    pub(super) content: Loadable<FileBody>,
    pub(super) diff: Loadable<ParsedDiff>,
    /// One selection for each mode: the line indexes of the two modes do not match.
    pub(super) file_selection: Entity<SelectionModel>,
    pub(super) diff_selection: Entity<SelectionModel>,
    /// The selection of the markdown preview.
    pub(super) preview_selection: Entity<SelectionModel>,
    /// The preview of a markdown file, after its content loaded.
    pub(super) preview: Option<Preview>,
    /// A heading to scroll to when the preview is there (from a link with an anchor).
    pub(super) pending_anchor: Option<String>,
    pub(super) scroll: UniformListScrollHandle,
    /// The variable height lists of the source and the diff, for wrap mode (WI-081). The
    /// item count is the line count. Each accepted load that changes the text resets them.
    pub(super) file_list: ListState,
    pub(super) diff_list: ListState,
    _observe: [Subscription; 3],
}

/// The Files state of one session.
pub(super) struct SessionFiles {
    pub(super) mode: ListMode,
    pub(super) changes: Loadable<Vec<FileChange>>,
    pub(super) tree: FileTree,
    /// The visible rows of the tree, made again at each draw.
    rows: Vec<TreeRow>,
    filter: Entity<TextInput>,
    watch: ToolWatch,
    pub(super) tabs: HashMap<String, FileTab>,
    changes_scroll: UniformListScrollHandle,
    tree_scroll: UniformListScrollHandle,
    _filter_subscription: Subscription,
}

pub(crate) struct FilesPanel {
    pub(super) store: ClientStore,
    model: Entity<StoreModel>,
    pub(super) sessions: HashMap<SessionKey, SessionFiles>,
    pub(super) focus: FocusHandle,
    _subscription: Subscription,
}

/// The tool calls of a session: ID, tool name and whether the call ended.
fn tool_calls(store: &ClientStore, key: SessionKey) -> Vec<(String, String, bool)> {
    store
        .session_view(key)
        .map(|view| {
            view.tools
                .iter()
                .map(|(id, t)| (id.clone(), t.name.clone(), t.status != ToolStatus::Running))
                .collect()
        })
        .unwrap_or_default()
}

fn observe_tools(watch: &mut ToolWatch, calls: &[(String, String, bool)]) -> bool {
    watch.observe(
        calls
            .iter()
            .map(|(id, name, ended)| (id.as_str(), name.as_str(), *ended)),
    )
}

#[cfg(test)]
impl SessionFiles {
    pub(super) fn filter_for_test(&self) -> Entity<TextInput> {
        self.filter.clone()
    }
}

impl FilesPanel {
    pub(crate) fn new(model: Entity<StoreModel>, cx: &mut Context<Self>) -> Self {
        let subscription = cx.subscribe(&model, |this, _, event: &ModelEvent, cx| {
            if let ModelEvent::Session(key) = event {
                this.on_session_changed(*key, cx);
            }
        });
        Self {
            store: model.read(cx).store.clone(),
            model,
            sessions: HashMap::new(),
            focus: cx.focus_handle(),
            _subscription: subscription,
        }
    }

    /// The session is a chat: it has no project, so it has no git changes.
    fn is_chat(&self, key: SessionKey, cx: &App) -> bool {
        self.model
            .read(cx)
            .snapshot
            .session(key)
            .is_some_and(|s| s.project_id.is_none())
    }

    /// The state of a session. It is made on first use. The tool watch starts with the calls
    /// that are there now, so that old calls do not load the changes again.
    pub(super) fn session(&mut self, key: SessionKey, cx: &mut Context<Self>) -> &mut SessionFiles {
        if !self.sessions.contains_key(&key) {
            let chat = self.is_chat(key, cx);
            let filter = cx.new(|cx| TextInput::single_line("Filter files", cx).clearable());
            let subscription = cx.subscribe(&filter, move |this, input, _: &Changed, cx| {
                let text = input.read(cx).text().to_owned();
                if let Some(s) = this.sessions.get_mut(&key) {
                    s.tree.set_filter(&text);
                }
                cx.notify();
            });
            let mut watch = ToolWatch::default();
            observe_tools(&mut watch, &tool_calls(&self.store, key));
            self.sessions.insert(
                key,
                SessionFiles {
                    mode: if chat {
                        ListMode::AllFiles
                    } else {
                        ListMode::Changes
                    },
                    changes: Loadable::default(),
                    tree: FileTree::default(),
                    rows: Vec::new(),
                    filter,
                    watch,
                    tabs: HashMap::new(),
                    changes_scroll: UniformListScrollHandle::new(),
                    tree_scroll: UniformListScrollHandle::new(),
                    _filter_subscription: subscription,
                },
            );
        }
        self.sessions
            .get_mut(&key)
            .expect("the session state exists")
    }

    /// The session ended tool calls, or its view changed in another way.
    fn on_session_changed(&mut self, key: SessionKey, cx: &mut Context<Self>) {
        let calls = tool_calls(&self.store, key);
        let Some(s) = self.sessions.get_mut(&key) else {
            return;
        };
        if observe_tools(&mut s.watch, &calls) {
            self.reload(key, cx);
        }
    }

    /// Load the changes again, and the content and the diff of the open file tabs that have
    /// loaded before.
    pub(crate) fn reload(&mut self, key: SessionKey, cx: &mut Context<Self>) {
        self.load_changes(key, cx);
        let Some(s) = self.sessions.get(&key) else {
            return;
        };
        let paths: Vec<(String, bool, bool)> = s
            .tabs
            .iter()
            .map(|(p, t)| (p.clone(), !t.content.is_idle(), !t.diff.is_idle()))
            .collect();
        for (path, content, diff) in paths {
            if content {
                self.load_content(key, &path, cx);
            }
            if diff {
                self.load_diff(key, &path, cx);
            }
        }
    }

    pub(super) fn load_changes(&mut self, key: SessionKey, cx: &mut Context<Self>) {
        // A chat directory is not a git repository: there is nothing to list.
        if self.is_chat(key, cx) {
            return;
        }
        let store = self.store.clone();
        let generation = self.session(key, cx).changes.begin();
        cx.spawn(async move |this, cx| {
            let result = store
                .session_changes(key.server, key.id)
                .await
                .map(|r| r.items)
                .map_err(|e| e.to_string());
            let _ = this.update(cx, |this, cx| {
                if let Some(s) = this.sessions.get_mut(&key) {
                    s.changes.finish(generation, result);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn load_dir(&mut self, key: SessionKey, dir: &str, cx: &mut Context<Self>) {
        let store = self.store.clone();
        let Some(generation) = self.session(key, cx).tree.start_load(dir) else {
            return;
        };
        let dir = dir.to_owned();
        cx.spawn(async move |this, cx| {
            let path = (!dir.is_empty()).then(|| dir.clone());
            let result = store
                .session_files(key.server, key.id, path)
                .await
                .map(|r| (r.items, r.truncated))
                .map_err(|e| e.to_string());
            let _ = this.update(cx, |this, cx| {
                if let Some(s) = this.sessions.get_mut(&key) {
                    s.tree.finish_load(&dir, generation, result);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn load_content(&mut self, key: SessionKey, path: &str, cx: &mut Context<Self>) {
        let store = self.store.clone();
        let Some(tab) = self.tab(key, path, cx) else {
            return;
        };
        let generation = tab.content.begin();
        let path = path.to_owned();
        cx.spawn(async move |this, cx| {
            let result = store
                .session_file_content(key.server, key.id, &path)
                .await
                .map(|c| crate::model::files::file_body(&c))
                .map_err(|e| e.to_string());
            let doc = match &result {
                Ok(FileBody::Text(lines)) if markdown_doc::is_markdown_path(&path) => {
                    Some(markdown_doc::parse(&lines.join("\n")))
                }
                _ => None,
            };
            let ok = result.is_ok();
            let line_count = match &result {
                Ok(FileBody::Text(lines)) => lines.len(),
                _ => 0,
            };
            let _ = this.update(cx, |this, cx| {
                if let Some(tab) = this.existing_tab(key, &path) {
                    let changed = match (&tab.content.value, &result) {
                        (Some(old), Ok(new)) => old != new,
                        _ => true,
                    };
                    let selections = [tab.file_selection.clone(), tab.preview_selection.clone()];
                    if tab.content.finish(generation, result) && changed {
                        for selection in selections {
                            selection.update(cx, |m, _| m.selection = None);
                        }
                        if ok {
                            tab.file_list.reset(line_count);
                            tab.preview = doc.map(Preview::new);
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn load_diff(&mut self, key: SessionKey, path: &str, cx: &mut Context<Self>) {
        let store = self.store.clone();
        let Some(tab) = self.tab(key, path, cx) else {
            return;
        };
        let generation = tab.diff.begin();
        let path = path.to_owned();
        cx.spawn(async move |this, cx| {
            let result = store
                .session_file_diff(key.server, key.id, &path)
                .await
                .map(|d| ParsedDiff::new(&d.diff, d.truncated))
                .map_err(|e| e.to_string());
            let line_count = result.as_ref().ok().map(|d| d.lines.len());
            let _ = this.update(cx, |this, cx| {
                if let Some(tab) = this.existing_tab(key, &path) {
                    let changed = match (&tab.diff.value, &result) {
                        (Some(old), Ok(new)) => old.texts != new.texts,
                        _ => true,
                    };
                    let selection = tab.diff_selection.clone();
                    if tab.diff.finish(generation, result) && changed {
                        selection.update(cx, |m, _| m.selection = None);
                        if let Some(count) = line_count {
                            tab.diff_list.reset(count);
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// The state of an open `file:` tab. A late answer for a closed tab finds nothing.
    pub(super) fn existing_tab(&mut self, key: SessionKey, path: &str) -> Option<&mut FileTab> {
        self.sessions.get_mut(&key)?.tabs.get_mut(path)
    }

    /// Drop the state of a closed `file:` tab.
    pub(crate) fn forget_file(&mut self, key: SessionKey, path: &str, cx: &mut Context<Self>) {
        if let Some(s) = self.sessions.get_mut(&key) {
            s.tabs.remove(path);
        }
        cx.notify();
    }

    /// The state of a `file:` tab. It is made on first use, in file mode.
    pub(super) fn tab(
        &mut self,
        key: SessionKey,
        path: &str,
        cx: &mut Context<Self>,
    ) -> Option<&mut FileTab> {
        if !self.session(key, cx).tabs.contains_key(path) {
            let file_selection = cx.new(|_| SelectionModel::default());
            let diff_selection = cx.new(|_| SelectionModel::default());
            let preview_selection = cx.new(|_| SelectionModel::default());
            let observe = [
                cx.observe(&file_selection, |_, _, cx| cx.notify()),
                cx.observe(&diff_selection, |_, _, cx| cx.notify()),
                cx.observe(&preview_selection, |_, _, cx| cx.notify()),
            ];
            self.session(key, cx).tabs.insert(
                path.to_owned(),
                FileTab {
                    mode: if markdown_doc::is_markdown_path(path) {
                        FileMode::Preview
                    } else {
                        FileMode::File
                    },
                    content: Loadable::default(),
                    diff: Loadable::default(),
                    file_selection,
                    diff_selection,
                    preview_selection,
                    preview: None,
                    pending_anchor: None,
                    scroll: UniformListScrollHandle::new(),
                    file_list: ListState::new(0, ListAlignment::Top, px(800.)),
                    diff_list: ListState::new(0, ListAlignment::Top, px(800.)),
                    _observe: observe,
                },
            );
        }
        self.session(key, cx).tabs.get_mut(path)
    }

    /// Ask the frame to open the `file:` tab of a path in a mode.
    pub(crate) fn open_file(
        &mut self,
        key: SessionKey,
        path: &str,
        mode: FileMode,
        cx: &mut Context<Self>,
    ) {
        // A markdown file opens as a preview. The "Source" toggle shows the text.
        let mode = match mode {
            FileMode::File if markdown_doc::is_markdown_path(path) => FileMode::Preview,
            m => m,
        };
        if let Some(tab) = self.tab(key, path, cx) {
            tab.mode = mode;
        }
        cx.emit(FilesEvent::OpenFile {
            key,
            path: path.to_owned(),
        });
        cx.notify();
    }

    pub(crate) fn set_list_mode(
        &mut self,
        key: SessionKey,
        mode: ListMode,
        cx: &mut Context<Self>,
    ) {
        self.session(key, cx).mode = mode;
        cx.notify();
    }

    /// Toggle a folder of the tree. A folder loads when it opens for the first time.
    pub(crate) fn toggle_dir(&mut self, key: SessionKey, dir: &str, cx: &mut Context<Self>) {
        if self.session(key, cx).tree.toggle(dir) {
            self.load_dir(key, dir, cx);
        }
        cx.notify();
    }

    /// The refresh button: the changes load again, and the tree too when it was loaded.
    pub(crate) fn refresh(&mut self, key: SessionKey, cx: &mut Context<Self>) {
        let tree_used = !self.session(key, cx).tree.needs_root();
        self.reload(key, cx);
        if tree_used {
            let dirs = self.session(key, cx).tree.refresh();
            for dir in dirs {
                self.load_dir(key, &dir, cx);
            }
        }
        cx.notify();
    }

    /// Load what the list in view needs, when nothing was requested yet.
    fn ensure_list(&mut self, key: SessionKey, cx: &mut Context<Self>) {
        let chat = self.is_chat(key, cx);
        let s = self.session(key, cx);
        if chat {
            s.mode = ListMode::AllFiles;
        }
        match s.mode {
            ListMode::Changes if s.changes.is_idle() => self.load_changes(key, cx),
            ListMode::AllFiles if s.tree.needs_root() => self.load_dir(key, "", cx),
            _ => {}
        }
    }

    pub(crate) fn render_files(&mut self, key: SessionKey, cx: &mut Context<Self>) -> AnyElement {
        self.ensure_list(key, cx);
        let t = theme(cx).clone();
        let chat = self.is_chat(key, cx);
        let s = self.session(key, cx);
        let mode = s.mode;
        let count = s.changes.value.as_ref().map_or(0, Vec::len);
        s.rows = s.tree.rows();
        let filter = s.filter.clone();

        let segment = |id: &'static str, label: String, on: bool, target: ListMode| {
            div()
                .debug_selector(move || id.to_owned())
                .id(id)
                .h(px(24.))
                .px_2()
                .flex()
                .items_center()
                .rounded_md()
                .cursor_pointer()
                .text_size(px(size::SMALL))
                .text_color(if on { t.text } else { t.secondary })
                .when(on, |d| d.bg(t.active))
                .hover(|d| d.bg(t.hover))
                .child(label)
                .on_click(cx.listener(move |this, _, _, cx| this.set_list_mode(key, target, cx)))
        };
        let header = div()
            .flex_none()
            .h(px(40.))
            .px_2()
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            // A chat has no changes view: the toggle shows only "All files".
            .when(!chat, |d| {
                d.child(segment(
                    "files-mode-changes",
                    if count > 0 {
                        format!("Changes {count}")
                    } else {
                        "Changes".to_owned()
                    },
                    mode == ListMode::Changes,
                    ListMode::Changes,
                ))
            })
            .child(segment(
                "files-mode-all",
                "All files".to_owned(),
                mode == ListMode::AllFiles,
                ListMode::AllFiles,
            ))
            .child(div().flex_1())
            .child(
                div()
                    .debug_selector(|| "files-refresh".to_owned())
                    .id("files-refresh")
                    .size(px(24.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_md()
                    .cursor_pointer()
                    .text_color(t.secondary)
                    .hover(|d| d.bg(t.hover))
                    .child(icon("refresh-cw", t.secondary))
                    .on_click(cx.listener(move |this, _, _, cx| this.refresh(key, cx))),
            );

        let body = match mode {
            ListMode::Changes => self.render_changes(key, cx),
            ListMode::AllFiles => {
                let list = self.render_tree(key, cx);
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .child(
                        div().flex_none().px_2().pb_2().child(
                            div()
                                .debug_selector(|| "files-filter".to_owned())
                                .px_2()
                                .py_1()
                                .rounded_md()
                                .border_1()
                                .border_color(t.input_border)
                                .bg(t.card)
                                .text_size(px(size::SMALL))
                                .child(filter),
                        ),
                    )
                    .child(div().flex_1().min_h_0().child(list))
                    .into_any_element()
            }
        };
        div()
            .debug_selector(|| "files-tab".to_owned())
            .size_full()
            .flex()
            .flex_col()
            .child(header)
            .child(div().flex_1().min_h_0().child(body))
            .into_any_element()
    }

    /// A centered line of muted text. Errors use the error color.
    fn note(text: impl Into<SharedString>, error: bool, cx: &App) -> AnyElement {
        let t = theme(cx);
        div()
            .p_4()
            .text_center()
            .text_size(px(size::SMALL))
            .text_color(if error { t.error } else { t.muted })
            .child(text.into())
            .into_any_element()
    }

    fn retry_button(&self, key: SessionKey, cx: &mut Context<Self>) -> AnyElement {
        crate::widgets::button("files-retry", "Try again", crate::widgets::Kind::Plain, cx)
            .on_click(cx.listener(move |this, _, _, cx| this.refresh(key, cx)))
            .into_any_element()
    }

    fn render_changes(&mut self, key: SessionKey, cx: &mut Context<Self>) -> AnyElement {
        let s = self.session(key, cx);
        let (loading, error) = (s.changes.loading, s.changes.error.clone());
        let Some(items) = s.changes.value.as_ref() else {
            return match error {
                Some(error) => div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .child(Self::note(error, true, cx))
                    .child(self.retry_button(key, cx))
                    .into_any_element(),
                None => Self::note("Loading…", false, cx),
            };
        };
        let n = items.len();
        let scroll = s.changes_scroll.clone();
        let t = theme(cx).clone();
        let banner = error.map(|e| {
            div()
                .flex_none()
                .px_2()
                .pb_1()
                .text_size(px(size::XSMALL))
                .text_color(t.error)
                .child(format!("Cannot reload: {e}"))
        });
        if n == 0 {
            return div()
                .children(banner)
                .child(Self::note(
                    if loading { "Loading…" } else { "No changes." },
                    false,
                    cx,
                ))
                .into_any_element();
        }
        div()
            .size_full()
            .flex()
            .flex_col()
            .children(banner)
            .child(
                uniform_list(
                    "files-changes",
                    n,
                    cx.processor(move |this, range, _, cx| this.change_rows(key, range, cx)),
                )
                .track_scroll(&scroll)
                .flex_1()
                .min_h_0(),
            )
            .into_any_element()
    }

    fn change_rows(
        &mut self,
        key: SessionKey,
        range: std::ops::Range<usize>,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let t = theme(cx).clone();
        let items: Vec<(usize, FileChange)> = self
            .session(key, cx)
            .changes
            .value
            .as_ref()
            .map(|v| {
                range
                    .clone()
                    .filter_map(|ix| v.get(ix).map(|c| (ix, c.clone())))
                    .collect()
            })
            .unwrap_or_default();
        items
            .into_iter()
            .map(|(ix, change)| {
                let (dir, name) = split_path(&change.path);
                let detail = match (&change.old_path, dir.is_empty()) {
                    (Some(old), _) => format!("from {old}"),
                    (None, true) => String::new(),
                    (None, false) => dir.to_owned(),
                };
                let color = status_color(change.status, &t);
                let path = change.path.clone();
                let counts = match (change.additions, change.deletions) {
                    (Some(a), Some(d)) => div()
                        .flex_none()
                        .flex()
                        .flex_row()
                        .gap_1()
                        .text_size(px(size::XSMALL))
                        .child(div().text_color(t.ok).child(format!("+{a}")))
                        .child(div().text_color(t.error).child(format!("−{d}"))),
                    _ => div()
                        .flex_none()
                        .text_size(px(size::XSMALL))
                        .text_color(t.muted)
                        .child("binary"),
                };
                div()
                    .id(("change", ix))
                    .debug_selector(move || format!("change-{ix}"))
                    .h(px(ROW_HEIGHT))
                    .w_full()
                    .px_2()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .cursor_pointer()
                    .hover(|d| d.bg(t.hover))
                    .child(
                        div()
                            .flex_none()
                            .w(px(14.))
                            .text_size(px(size::XSMALL))
                            .text_color(color)
                            .child(status_letter(change.status)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_row()
                            .items_baseline()
                            .gap_2()
                            .overflow_hidden()
                            .text_size(px(size::SMALL))
                            .child(div().flex_none().whitespace_nowrap().child(name.to_owned()))
                            .child(
                                div()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .text_size(px(size::XSMALL))
                                    .text_color(t.muted)
                                    .child(detail),
                            ),
                    )
                    .child(counts)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.open_file(key, &path, FileMode::Diff, cx)
                    }))
                    .into_any_element()
            })
            .collect()
    }

    fn render_tree(&mut self, key: SessionKey, cx: &mut Context<Self>) -> AnyElement {
        let s = self.session(key, cx);
        let n = s.rows.len();
        let scroll = s.tree_scroll.clone();
        if s.tree.error("").is_some() && !s.tree.is_loaded("") {
            let error = s.tree.error("").unwrap_or_default().to_owned();
            return div()
                .flex()
                .flex_col()
                .items_center()
                .child(Self::note(error, true, cx))
                .child(self.retry_button(key, cx))
                .into_any_element();
        }
        uniform_list(
            "files-tree",
            n,
            cx.processor(move |this, range, _, cx| this.tree_rows(key, range, cx)),
        )
        .track_scroll(&scroll)
        .size_full()
        .into_any_element()
    }

    fn tree_rows(
        &mut self,
        key: SessionKey,
        range: std::ops::Range<usize>,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let t = theme(cx).clone();
        let rows: Vec<(usize, TreeRow)> = self
            .session(key, cx)
            .rows
            .get(range.clone())
            .map(|r| range.clone().zip(r.iter().cloned()).collect())
            .unwrap_or_default();
        rows.into_iter()
            .map(|(ix, row)| match row {
                TreeRow::Note { depth, text, error } => div()
                    .h(px(ROW_HEIGHT))
                    .pl(px(10. + depth as f32 * 14. + 20.))
                    .pr_2()
                    .flex()
                    .items_center()
                    .text_size(px(size::XSMALL))
                    .text_color(if error { t.error } else { t.muted })
                    .child(text)
                    .into_any_element(),
                TreeRow::Entry {
                    path,
                    name,
                    depth,
                    kind,
                    expanded,
                    loading,
                } => {
                    let is_dir = kind == FileKind::Dir;
                    div()
                        .id(("tree", ix))
                        .debug_selector(move || format!("tree-{ix}"))
                        .h(px(ROW_HEIGHT))
                        .w_full()
                        .pl(px(8. + depth as f32 * 14.))
                        .pr_2()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_1()
                        .cursor_pointer()
                        .hover(|d| d.bg(t.hover))
                        .text_size(px(size::SMALL))
                        .child(div().flex_none().size(px(16.)).when(is_dir, |d| {
                            d.child(icon(
                                if expanded {
                                    "chevron-down"
                                } else {
                                    "chevron-right"
                                },
                                t.secondary,
                            ))
                        }))
                        .child(icon(if is_dir { "folder" } else { "file" }, t.secondary))
                        .child(
                            div()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .child(name),
                        )
                        .when(loading, |d| {
                            d.child(
                                div()
                                    .text_color(t.muted)
                                    .text_size(px(size::XSMALL))
                                    .child("…"),
                            )
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if is_dir {
                                this.toggle_dir(key, &path, cx);
                            } else {
                                this.open_file(key, &path, FileMode::File, cx);
                            }
                        }))
                        .into_any_element()
                }
            })
            .collect()
    }
}

/// The color of the status letter of a change.
fn status_color(status: ChangeStatus, t: &crate::theme::Theme) -> Rgba {
    match status {
        ChangeStatus::Added | ChangeStatus::Untracked => t.ok,
        ChangeStatus::Modified => t.warn,
        ChangeStatus::Deleted => t.error,
        ChangeStatus::Renamed => t.info,
    }
}
