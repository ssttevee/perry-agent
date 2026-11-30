//! The draft session (design v2 section 6.3).
//!
//! The draft is an empty transcript and a prompt box with more controls: the project, the mode
//! (`Local` checkout or `Worktree`) and, for a worktree, the base branch. The session is made
//! when the user sends the first prompt. The draft makes one `client_request_id` and uses it
//! for each try, so a retry after a lost answer does not start a second session.
//!
//! - The request fails before the server made a session: the draft keeps the text and shows the
//!   error. A `base_not_commit` error offers the repair of WI-028.
//! - The session exists, but its first step failed (`prompt_error`): the pane tells the shell,
//!   which opens the session and puts the text back into its prompt box.
//! - No answer: the draft keeps the text. The next send uses the same id.

use crate::host::new_request_id;
use crate::model::forms::{
    DraftFields, ProjectChoice, build_chat_request, build_session_request, project_choices,
    workspace_project_choices,
};
use crate::model::pick_list;
use crate::model::prompt;
use crate::theme::theme;
use crate::views::model_picker::{ModelPicker, ModelPickerEvent};
use crate::views::session::attachments::{
    AttachUi, FilesDone, attach_button, attachment_chips, choose_files, image_mode, read_dropped,
    start_uploads,
};
use crate::views::session::{
    PROMPT_MAX_HEIGHT, chip, column, link_button, link_chips, menu_chip, prompt_card, send_button,
    thread_title,
};
use crate::views::store_model::StoreModel;
use crate::views::thread_picker::{ThreadPicker, ThreadPickerEvent};
use crate::widgets::input::{Changed, Nav, NavKey, focus_input};
use crate::widgets::{PastedFiles, PastedImages, Submitted, TextInput, icon, popover};
use gpui::{
    AnyElement, Context, Entity, EventEmitter, FocusHandle, IntoElement, MouseButton, Render,
    Subscription, Window, div, prelude::*, px,
};
use perry_client_core::{ClientStore, ServerId, SessionKey};
use perry_protocol::rest::BranchItem;
use perry_protocol::{ProjectId, SessionId, SessionMode, WorkspaceId};
use std::sync::Arc;

/// What the draft asks of the window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DraftEvent {
    /// The session exists. Open it. When `restore` is set, the first step failed: put the
    /// text back into the prompt box and show the error.
    Created {
        key: SessionKey,
        restore: Option<(String, Option<String>)>,
    },
    /// The user chose "Manage projects…": open Settings > Workspace > Projects of this
    /// workspace.
    ManageProjects(ServerId, WorkspaceId),
}

impl EventEmitter<DraftEvent> for DraftPane {}

/// The hint with the `base_not_commit` error.
const FIRST_COMMIT_HINT: &str = "The project has no commit yet, so a worktree has no base. \
     Make an empty first commit, or choose \"Local\".";

/// The prompt text of a new session that has files and no text.
pub(crate) const FILES_ONLY_PROMPT: &str = "Please review the attached files.";

/// The entry of the project list that starts a chat.
const CHAT_LABEL: &str = "No project (chat)";

/// Which small panel is open above the prompt box.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Panel {
    Projects,
    Model,
    Links,
}

/// The width of the popovers above the prompt box.
const POPOVER_WIDTH: f32 = 380.;

/// The base branch popover: the branches that match the text of the base input.
#[derive(Default)]
struct Branches {
    /// The popover is wanted (the user is typing in the base input).
    open: bool,
    items: Vec<BranchItem>,
    selected: Option<usize>,
    /// Grows at each call. An answer of an older call is dropped.
    ticket: u64,
    /// The text that a pick put into the input. The change that it makes does not open the
    /// popover again.
    filled: Option<String>,
    /// The query of the answer that `items` has. `None` before the first answer.
    answered: Option<String>,
}

pub struct DraftPane {
    store: ClientStore,
    model: Entity<StoreModel>,
    selected: Option<(ServerId, ProjectId)>,
    /// The draft starts a chat (a session without a project). `selected` stays for the
    /// moment that the user picks a project again.
    chat: bool,
    /// The workspace whose projects the list shows. `None` shows all workspaces.
    workspace: Option<(ServerId, WorkspaceId)>,
    mode: SessionMode,
    base: Entity<TextInput>,
    /// The model and the thinking level (design-v3 section 3).
    picker: Entity<ModelPicker>,
    input: Entity<TextInput>,
    panel: Option<Panel>,
    /// The popovers and the fields in them share this handle. A loss of focus closes them.
    popover_focus: FocusHandle,
    project_filter: Entity<TextInput>,
    /// The thread links popover, and the threads that the first prompt links.
    links: Entity<ThreadPicker>,
    link_ids: Vec<SessionId>,
    branches: Branches,
    /// The files of the first prompt. A draft has no image field in its request, so all go as
    /// uploaded files.
    attach: AttachUi,
    /// The idempotency key of this draft.
    request_id: String,
    busy: bool,
    error: Option<String>,
    /// The project that needs a first commit. Set after a `base_not_commit` error.
    repair: Option<(ServerId, ProjectId)>,
    notice: Option<String>,
    _subscriptions: Vec<Subscription>,
}

impl DraftPane {
    pub fn new(
        model: Entity<StoreModel>,
        project: Option<(ServerId, ProjectId)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| {
            TextInput::multiline(
                "Message the agent. Enter sends. Shift+Enter adds a line.",
                2,
                cx,
            )
            .with_growth(PROMPT_MAX_HEIGHT, true)
        });
        let base = cx.new(|cx| TextInput::single_line("Base branch (default)", cx));
        // The base input takes the keys of its popover (Up, Down, Enter, Tab and Escape).
        base.update(cx, |b, cx| b.set_capture(true, cx));
        let project_filter = cx.new(|cx| TextInput::single_line("Filter projects", cx).clearable());
        project_filter.update(cx, |f, cx| f.set_capture(true, cx));
        let links = cx.new(|cx| ThreadPicker::new(model.clone(), cx));
        let popover_focus = cx.focus_handle();
        let base_focus = base.read(cx).focus_handle.clone();
        focus_input(&input, window, cx);
        let mut subs = vec![
            cx.subscribe_in(&input, window, |this, _, event: &Submitted, _, cx| {
                this.send(event.0.clone(), cx)
            }),
            cx.subscribe(&input, |this, _, event: &PastedImages, cx| {
                this.on_pasted_images(&event.0, cx)
            }),
            cx.subscribe(&input, |this, _, event: &PastedFiles, cx| {
                read_dropped(this, event.0.clone(), cx, Self::add_files_and_error)
            }),
            cx.subscribe(&base, |this, _, _: &Changed, cx| this.on_base_changed(cx)),
            cx.subscribe_in(&base, window, |this, _, event: &Nav, window, cx| {
                this.on_base_nav(event.0, window, cx)
            }),
            cx.on_focus_in(&base_focus, window, |this, _, cx| this.query_branches(cx)),
            cx.on_focus_out(&base_focus, window, |this, _, _, cx| {
                if std::mem::take(&mut this.branches.open) {
                    cx.notify();
                }
            }),
            cx.on_focus_out(&popover_focus, window, |this, _, _, cx| {
                if this.panel.take().is_some() {
                    cx.notify();
                }
            }),
            cx.subscribe(&project_filter, |_, _, _: &Changed, cx| cx.notify()),
            cx.subscribe_in(
                &project_filter,
                window,
                |this, _, event: &Nav, window, cx| {
                    if event.0 == NavKey::Escape {
                        this.close_panel_focus(window, cx);
                    }
                },
            ),
            cx.subscribe_in(&links, window, |this, _, event, window, cx| match event {
                ThreadPickerEvent::Picked(id) => {
                    if !this.link_ids.contains(id) {
                        this.link_ids.push(*id);
                    }
                    this.close_panel_focus(window, cx);
                }
                ThreadPickerEvent::Closed => this.close_panel_focus(window, cx),
            }),
        ];
        let all = project_choices(&model.read(cx).snapshot);
        let selected = project
            .filter(|(s, p)| all.iter().any(|c| c.server == *s && c.project.id == *p))
            .or_else(|| all.first().map(|c| (c.server, c.project.id)));
        // The list shows the workspace of the project.
        let workspace = selected.and_then(|(s, p)| {
            all.iter()
                .find(|c| c.server == s && c.project.id == p)
                .map(|c| (c.server, c.workspace))
        });
        let target = selected.and_then(|(s, p)| workspace_of(&model.read(cx).snapshot, s, p));
        let store = model.read(cx).store.clone();
        let picker = cx.new(|cx| ModelPicker::new(store, target, true, cx));
        // The chip shows the model and the level, so the draft repaints with the picker.
        subs.push(cx.observe(&picker, |_, _, cx| cx.notify()));
        subs.push(
            cx.subscribe_in(&picker, window, |this, _, event, window, cx| {
                if *event == ModelPickerEvent::Closed {
                    this.close_panel_focus(window, cx);
                }
            }),
        );
        Self {
            store: model.read(cx).store.clone(),
            model,
            selected,
            chat: false,
            workspace,
            mode: SessionMode::Worktree,
            base,
            picker,
            input,
            panel: None,
            popover_focus,
            project_filter,
            links,
            link_ids: Vec::new(),
            branches: Branches::default(),
            attach: AttachUi::default(),
            request_id: new_request_id(cx),
            busy: false,
            error: None,
            repair: None,
            notice: None,
            _subscriptions: subs,
        }
    }

    /// The projects that the list offers: those of the current workspace. The entry
    /// "No project (chat)" comes before them (see `render_panel`).
    fn choices(&self, cx: &gpui::App) -> Vec<ProjectChoice> {
        let snap = &self.model.read(cx).snapshot;
        match self.workspace {
            Some((server, ws)) => workspace_project_choices(snap, server, ws),
            None => project_choices(snap),
        }
    }

    /// The names in the project list, for tests.
    #[cfg(test)]
    pub(crate) fn project_labels(&self, cx: &gpui::App) -> Vec<String> {
        self.choices(cx).into_iter().map(|c| c.label).collect()
    }

    /// Show the projects of this workspace. When the selected project is not in it, the draft
    /// takes the first project of the workspace.
    pub fn set_workspace(&mut self, workspace: (ServerId, WorkspaceId), cx: &mut Context<Self>) {
        if self.busy || self.workspace == Some(workspace) {
            return;
        }
        // Links and uploaded files belong to the old workspace.
        self.reset_extras();
        self.workspace = Some(workspace);
        self.picker
            .update(cx, |p, cx| p.set_target(Some(workspace), cx));
        let choices = self.choices(cx);
        if !choices
            .iter()
            .any(|c| Some((c.server, c.project.id)) == self.selected)
        {
            self.selected = choices.first().map(|c| (c.server, c.project.id));
            self.clear_repair();
        }
        cx.notify();
    }

    /// Start a chat: a session without a project. Needs a workspace (`set_workspace`).
    pub fn set_chat(&mut self, cx: &mut Context<Self>) {
        if self.busy || self.chat {
            return;
        }
        self.chat = true;
        self.clear_repair();
        cx.notify();
    }

    /// The draft starts a chat.
    pub fn is_chat(&self) -> bool {
        self.chat
    }

    /// The workspace of a chat: the workspace of the list, else the one of the project.
    fn chat_workspace(&self, cx: &gpui::App) -> Option<(ServerId, WorkspaceId)> {
        self.workspace
            .or_else(|| self.choice(cx).map(|c| (c.server, c.workspace)))
    }

    /// The project that the draft starts with.
    pub fn project(&self) -> Option<(ServerId, ProjectId)> {
        self.selected
    }

    /// Start with another project. Ignored during a request.
    pub fn set_project(&mut self, project: (ServerId, ProjectId), cx: &mut Context<Self>) {
        if self.busy || (self.selected == Some(project) && !self.chat) {
            return;
        }
        let known = project_choices(&self.model.read(cx).snapshot)
            .into_iter()
            .find(|c| (c.server, c.project.id) == project);
        if let Some(c) = known {
            self.selected = Some(project);
            self.chat = false;
            if self.workspace != Some((c.server, c.workspace)) {
                self.reset_extras();
            }
            self.workspace = Some((c.server, c.workspace));
            let target = workspace_of(&self.model.read(cx).snapshot, project.0, project.1);
            self.picker.update(cx, |p, cx| p.set_target(target, cx));
            self.clear_repair();
            cx.notify();
        }
    }

    /// Give the focus to the prompt field.
    pub fn focus(&self, window: &mut Window, cx: &mut gpui::App) {
        focus_input(&self.input, window, cx);
    }

    fn set_mode(&mut self, mode: SessionMode, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.mode = mode;
        self.clear_repair();
        cx.notify();
    }

    /// Forget the repair offer. It belongs to one project and to the worktree mode.
    fn clear_repair(&mut self) {
        self.repair = None;
        self.notice = None;
    }

    fn choice(&self, cx: &gpui::App) -> Option<ProjectChoice> {
        let (server, project) = self.selected?;
        project_choices(&self.model.read(cx).snapshot)
            .into_iter()
            .find(|c| c.server == server && c.project.id == project)
    }

    /// The checks that a send needs for the files: no upload runs and none failed. Shows the
    /// reason when a check fails.
    fn files_ready(&mut self, cx: &mut Context<Self>) -> bool {
        if self.attach.items.uploading() {
            self.error = Some("A file is still uploading. Send again when it is done.".to_owned());
            cx.notify();
            return false;
        }
        if let Some(e) = self.attach.items.upload_error() {
            self.error = Some(format!("{e} Remove the file, or add it again."));
            cx.notify();
            return false;
        }
        true
    }

    fn send(&mut self, text: String, cx: &mut Context<Self>) {
        // The create request needs a prompt text. A draft with files and no text sends a short
        // default text, which also shows in the transcript (WI-080).
        let text = if !prompt::can_send(&text) && !self.attach.items.is_empty() {
            FILES_ONLY_PROMPT.to_owned()
        } else {
            text
        };
        if self.busy || !prompt::can_send(&text) || !self.files_ready(cx) {
            return;
        }
        if self.chat {
            self.send_chat(text, cx);
            return;
        }
        let Some(choice) = self.choice(cx) else {
            self.error = Some("There is no project. Create a project first.".to_owned());
            cx.notify();
            return;
        };
        let model_text = self.picker.read(cx).model_text().unwrap_or_default();
        let thinking = self.picker.read(cx).thinking().map(str::to_owned);
        let base_text = self.base.read(cx).text().to_owned();
        let request = build_session_request(&DraftFields {
            mode: self.mode,
            base_branch: &base_text,
            model: &model_text,
            thinking: thinking.as_deref(),
            prompt: &text,
            client_request_id: &self.request_id,
            links: &self.link_ids,
            attachments: &self.attach.items.file_ids(),
        });
        self.busy = true;
        self.error = None;
        self.notice = None;
        self.panel = None;
        let store = self.store.clone();
        let project = (choice.server, choice.project.id);
        cx.spawn(async move |this, cx| {
            let result = store
                .create_session(choice.server, choice.project.id, request)
                .await;
            let _ = this.update(cx, |this, cx| {
                this.busy = false;
                match result {
                    Ok(response) => {
                        let key = SessionKey::new(choice.server, response.session.id);
                        // The user can edit the field while the request runs. A failed first
                        // step, or an edit, puts the text of the field back into the session.
                        let current = this.input.read(cx).text().to_owned();
                        let restore = match response.prompt_error {
                            Some(e) => {
                                let lost = this.keep_extras_for(key);
                                Some((
                                    text.clone(),
                                    Some(format!(
                                        "The session was made, but the prompt was not sent: {e}{lost}"
                                    )),
                                ))
                            }
                            None if current != text && !current.trim().is_empty() => {
                                Some((current, None))
                            }
                            None => None,
                        };
                        cx.emit(DraftEvent::Created { key, restore });
                    }
                    Err(perry_client_core::Error::Api { code, message, .. })
                        if code == "base_not_commit" =>
                    {
                        this.repair = Some(project);
                        this.error = Some(format!(
                            "Cannot create the session: {message}. {FIRST_COMMIT_HINT}"
                        ));
                    }
                    Err(e) => this.error = Some(create_failure(&e)),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Create a chat in the workspace of the list. The rules are those of a project session:
    /// the same request id for each try, and the same handling of `prompt_error`.
    fn send_chat(&mut self, text: String, cx: &mut Context<Self>) {
        let Some((server, workspace)) = self.chat_workspace(cx) else {
            self.error = Some("There is no workspace for a chat.".to_owned());
            cx.notify();
            return;
        };
        let model_text = self.picker.read(cx).model_text().unwrap_or_default();
        let thinking = self.picker.read(cx).thinking().map(str::to_owned);
        let request = build_chat_request(&DraftFields {
            mode: self.mode,
            base_branch: "",
            model: &model_text,
            thinking: thinking.as_deref(),
            prompt: &text,
            client_request_id: &self.request_id,
            links: &self.link_ids,
            attachments: &self.attach.items.file_ids(),
        });
        self.busy = true;
        self.error = None;
        self.notice = None;
        self.panel = None;
        let store = self.store.clone();
        cx.spawn(async move |this, cx| {
            let result = store.create_chat(server, workspace, request).await;
            let _ = this.update(cx, |this, cx| {
                this.busy = false;
                match result {
                    Ok(response) => {
                        let key = SessionKey::new(server, response.session.id);
                        let current = this.input.read(cx).text().to_owned();
                        let restore = match response.prompt_error {
                            Some(e) => {
                                let lost = this.keep_extras_for(key);
                                Some((
                                    text.clone(),
                                    Some(format!(
                                        "The chat was made, but the prompt was not sent: {e}{lost}"
                                    )),
                                ))
                            }
                            None if current != text && !current.trim().is_empty() => {
                                Some((current, None))
                            }
                            None => None,
                        };
                        cx.emit(DraftEvent::Created { key, restore });
                    }
                    Err(e) => this.error = Some(create_failure(&e)),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Make the empty first commit of the project that failed, then let the user send again.
    fn make_first_commit(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let Some((server, project)) = self.repair else {
            return;
        };
        self.busy = true;
        self.error = None;
        self.notice = None;
        let store = self.store.clone();
        cx.spawn(async move |this, cx| {
            let result = store.initial_commit(server, project).await;
            let _ = this.update(cx, |this, cx| {
                this.busy = false;
                match result {
                    Ok(true) => {
                        this.repair = None;
                        this.notice =
                            Some("The project has a first commit. Send the prompt now.".into());
                    }
                    Ok(false) => {
                        this.repair = None;
                        this.error = Some(
                            "The project already has a commit. Check the base branch.".to_owned(),
                        );
                    }
                    Err(e) => this.error = Some(format!("Cannot make the first commit: {e}")),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Close the popovers above the prompt box (`Escape`). Returns `true` if one was open.
    pub(crate) fn close_panel(&mut self, cx: &mut Context<Self>) -> bool {
        let branches = std::mem::take(&mut self.branches.open);
        if self.panel.take().is_none() && !branches {
            return false;
        }
        cx.notify();
        true
    }

    /// Close the popovers and give the focus back to the prompt field.
    fn close_panel_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.close_panel(cx) {
            focus_input(&self.input, window, cx);
        }
    }

    fn toggle_panel(&mut self, panel: Panel, window: &mut Window, cx: &mut Context<Self>) {
        let open = self.panel != Some(panel);
        self.branches.open = false;
        self.panel = open.then_some(panel);
        if open {
            match panel {
                Panel::Projects => {
                    self.project_filter.update(cx, |f, cx| f.clear(window, cx));
                    focus_input(&self.project_filter, window, cx);
                }
                Panel::Model => self.picker.update(cx, |p, cx| {
                    p.ensure_loaded(cx);
                    p.focus_filter(window, cx);
                }),
                Panel::Links => {
                    let scope = self.chat_workspace(cx);
                    let skip = self.link_ids.clone();
                    self.links.update(cx, |p, cx| {
                        p.set_scope(scope, None, skip, cx);
                        p.open(window, cx);
                    });
                }
            }
        }
        cx.notify();
    }

    // ---- links and files ----

    /// The workspace of the first prompt: where the files upload and the links point.
    fn extras_target(&self, cx: &gpui::App) -> Option<(ServerId, WorkspaceId)> {
        self.chat_workspace(cx)
    }

    /// Links and uploaded files belong to one workspace. Drop them when it changes.
    fn reset_extras(&mut self) {
        self.link_ids.clear();
        // The numbers of the items are not used again: an upload of the old workspace that
        // ends later cannot match a new item.
        self.attach.items.clear();
    }

    /// The session exists but its first prompt failed. The links go to its prompt box as pending
    /// links. The uploaded files cannot move there: the text tells it. Returns that text (empty
    /// when there is nothing to tell).
    fn keep_extras_for(&self, key: SessionKey) -> &'static str {
        for id in &self.link_ids {
            self.store.add_pending_link(key, *id);
        }
        if self.attach.items.files().is_empty() {
            ""
        } else {
            " The files were not kept. Attach them again."
        }
    }

    fn add_files(&mut self, files: Vec<crate::host::PickedFile>, cx: &mut Context<Self>) {
        if files.is_empty() {
            return;
        }
        let intake = self.attach.add(files, image_mode(false, false, true));
        self.error = intake.error;
        if !intake.jobs.is_empty() {
            let target = self.extras_target(cx);
            start_uploads(
                intake.jobs,
                self.store.clone(),
                target,
                |this: &mut Self| &mut this.attach,
                cx,
            );
        }
        cx.notify();
    }

    fn add_files_and_error(
        &mut self,
        files: Vec<crate::host::PickedFile>,
        error: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.add_files(files, cx);
        if let Some(e) = error {
            self.error = Some(e);
            cx.notify();
        }
    }

    /// Images from the clipboard. A clipboard image has no name, so it gets "pasted-N".
    fn on_pasted_images(&mut self, images: &[Arc<gpui::Image>], cx: &mut Context<Self>) {
        let files = images
            .iter()
            .enumerate()
            .map(|(i, image)| {
                let ext = match image.format() {
                    gpui::ImageFormat::Jpeg => "jpg",
                    gpui::ImageFormat::Gif => "gif",
                    gpui::ImageFormat::Webp => "webp",
                    _ => "png",
                };
                (
                    format!("pasted-{}.{ext}", self.attach.items.files().len() + i + 1),
                    image.bytes().to_vec(),
                )
            })
            .collect();
        self.add_files(files, cx);
    }

    fn attach_clicked(&mut self, cx: &mut Context<Self>) {
        let done: FilesDone<Self> = Self::add_files_and_error;
        choose_files(cx, done);
    }

    fn remove_file(&mut self, id: u64, cx: &mut Context<Self>) {
        self.attach.items.remove(id);
        cx.notify();
    }

    // ---- the base branch popover ----

    /// The project whose branches the base input shows. A checkout and a chat have no base.
    fn branch_project(&self) -> Option<(ServerId, ProjectId)> {
        if self.chat || self.mode != SessionMode::Worktree {
            return None;
        }
        self.selected
    }

    /// The text of the base input changed (the user types): ask for the matching branches.
    fn on_base_changed(&mut self, cx: &mut Context<Self>) {
        let text = self.base.read(cx).text().to_owned();
        if self.branches.filled.as_deref() == Some(text.as_str()) {
            return;
        }
        self.branches.filled = None;
        self.query_branches(cx);
    }

    /// Ask the server for the branches that match the base input and show the popover.
    fn query_branches(&mut self, cx: &mut Context<Self>) {
        let Some((server, project)) = self.branch_project() else {
            self.branches.open = false;
            return;
        };
        self.branches.open = true;
        self.branches.ticket += 1;
        let ticket = self.branches.ticket;
        let query = self.base.read(cx).text().trim().to_owned();
        let store = self.store.clone();
        cx.spawn(async move |this, cx| {
            let result = store.project_branches(server, project, &query).await;
            let _ = this.update(cx, |this, cx| {
                if this.branches.ticket != ticket {
                    return;
                }
                match result {
                    Ok(items) => {
                        this.branches.items = items;
                        this.branches.answered = Some(query);
                    }
                    Err(e) => {
                        tracing::debug!("cannot list the branches: {e}");
                        this.branches.items.clear();
                        this.branches.answered = Some(query);
                    }
                }
                this.branches.selected =
                    pick_list::clamp(this.branches.selected, this.branches.items.len());
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// The keys of the base input: Up and Down move in the list, Enter and Tab fill, and
    /// Escape closes the popover.
    fn on_base_nav(&mut self, key: NavKey, window: &mut Window, cx: &mut Context<Self>) {
        let len = self.branches.items.len();
        match key {
            NavKey::Up => {
                self.branches.selected = pick_list::step(self.branches.selected, -1, len);
            }
            NavKey::Down => {
                self.branches.selected = pick_list::step(self.branches.selected, 1, len);
            }
            NavKey::Escape => self.branches.open = false,
            NavKey::Enter | NavKey::Tab => {
                let row = if key == NavKey::Tab {
                    Some(pick_list::clamp(self.branches.selected, len).unwrap_or(0))
                } else {
                    pick_list::clamp(self.branches.selected, len)
                };
                match row.and_then(|i| self.branches.items.get(i)).cloned() {
                    Some(item) => self.fill_branch(&item.name, window, cx),
                    None => {
                        // Enter with no row chosen keeps the text. The user goes on to the prompt.
                        self.branches.open = false;
                        focus_input(&self.input, window, cx);
                    }
                }
            }
            NavKey::AltEnter | NavKey::ShiftEnter => {}
        }
        cx.notify();
    }

    /// Put the branch name into the base input and close the popover.
    fn fill_branch(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.branches.filled = Some(name.to_owned());
        self.branches.open = false;
        let name = name.to_owned();
        self.base.update(cx, |b, cx| b.set_text(&name, window, cx));
        cx.notify();
    }

    /// The chips of the linked threads, above the card.
    fn links_slot(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let server = self.chat_workspace(cx).map(|(s, _)| s)?;
        let snap = &self.model.read(cx).snapshot;
        let items: Vec<(SessionId, String)> = self
            .link_ids
            .iter()
            .map(|id| (*id, thread_title(snap, server, *id)))
            .collect();
        link_chips(items, cx, |this: &mut Self, id, cx| {
            this.link_ids.retain(|x| *x != id);
            cx.notify();
        })
    }

    /// The popover with the matching branches.
    fn render_branches(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.branches.open || self.branch_project().is_none() {
            return None;
        }
        // Wait for the first answer. A list with no match shows a note only for a typed text.
        let answered = self.branches.answered.as_ref()?;
        if self.branches.items.is_empty() && answered.is_empty() {
            return None;
        }
        let t = theme(cx).clone();
        let mut list = div()
            .id("branch-list")
            .max_h(px(200.))
            .overflow_y_scroll()
            .p_1()
            .flex()
            .flex_col();
        if self.branches.items.is_empty() {
            list = list.child(
                div()
                    .px_2()
                    .py_1()
                    .text_size(px(12.))
                    .text_color(t.muted)
                    .child("No branch matches. The text is used as the base."),
            );
        }
        for (i, item) in self.branches.items.iter().enumerate() {
            let name = item.name.clone();
            let remote = item.remote;
            list = list.child(
                div()
                    .id(("branch-row", i))
                    .debug_selector(move || format!("branch-row-{i}"))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .h(px(28.))
                    .px_2()
                    .rounded_lg()
                    .text_size(px(12.))
                    .cursor_pointer()
                    .when(self.branches.selected == Some(i), |d| d.bg(t.active))
                    .hover(|d| d.bg(t.hover))
                    .child(icon("git-branch", t.muted).size(px(14.)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_color(t.text)
                            .child(item.name.clone()),
                    )
                    .when(remote, |d| {
                        d.child(div().flex_none().text_color(t.muted).child("remote"))
                    })
                    // A mouse down, so that the loss of focus of the base input cannot close the
                    // popover before the pick.
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| this.fill_branch(&name, window, cx)),
                    ),
            );
        }
        Some(list.into_any_element())
    }

    /// The content of the open popover. The frame comes from `widgets::popover`.
    fn render_panel(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let panel = self.panel?;
        let t = theme(cx).clone();
        Some(match panel {
            Panel::Projects => {
                let query = self.project_filter.read(cx).text().trim().to_lowercase();
                let mut list = div()
                    .id("draft-projects")
                    .max_h(px(200.))
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap_1();
                // "No project (chat)" is first. It needs a workspace.
                if self.chat_workspace(cx).is_some()
                    && (query.is_empty() || CHAT_LABEL.to_lowercase().contains(&query))
                {
                    list = list.child(
                        chip("draft-project-chat", CHAT_LABEL, self.chat, cx)
                            .debug_selector(|| "draft-project-chat".to_owned())
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.set_chat(cx);
                                this.close_panel_focus(window, cx);
                            })),
                    );
                }
                let choices: Vec<_> = self
                    .choices(cx)
                    .into_iter()
                    .filter(|c| query.is_empty() || c.label.to_lowercase().contains(&query))
                    .collect();
                if choices.is_empty() && query.is_empty() {
                    list = list.child(div().text_color(t.muted).child("No projects yet."));
                }
                for (i, c) in choices.iter().enumerate() {
                    let on = !self.chat && self.selected == Some((c.server, c.project.id));
                    let target = (c.server, c.project.id);
                    list = list.child(
                        chip(("draft-project", i), c.label.clone(), on, cx).on_click(cx.listener(
                            move |this, _, window, cx| {
                                this.set_project(target, cx);
                                this.close_panel_focus(window, cx);
                            },
                        )),
                    );
                }
                // The last entry opens the project settings of the workspace.
                let ws = self.chat_workspace(cx);
                let manage = chip("draft-manage-projects", "Manage projects…", false, cx)
                    .debug_selector(|| "draft-manage-projects".to_owned())
                    .child(icon("settings", t.secondary).size(px(12.)));
                div()
                    .debug_selector(|| "draft-project-panel".to_owned())
                    .p_2()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(self.project_filter.clone())
                    .child(list)
                    .when_some(ws, |d, (server, workspace)| {
                        d.child(manage.on_click(cx.listener(move |this, _, _, cx| {
                            this.panel = None;
                            cx.emit(DraftEvent::ManageProjects(server, workspace));
                            cx.notify();
                        })))
                    })
                    .into_any_element()
            }
            Panel::Model => self.picker.clone().into_any_element(),
            Panel::Links => self.links.clone().into_any_element(),
        })
    }
}

/// The workspace of a project, for the model list.
fn workspace_of(
    snap: &crate::model::snapshot::Snapshot,
    server: ServerId,
    project: ProjectId,
) -> Option<(ServerId, WorkspaceId)> {
    project_choices(snap)
        .into_iter()
        .find(|c| c.server == server && c.project.id == project)
        .map(|c| (server, c.project.workspace_id))
}

/// The text for a failed create call. A lost answer does not tell if the server made the
/// session, but a send again is safe: the draft reuses its id.
fn create_failure(error: &perry_client_core::Error) -> String {
    use perry_client_core::Error;
    // A server error (5xx) can come from a gateway after the server made the session.
    match error {
        Error::Network(_) | Error::Decode(_) | Error::Api { status: 500.., .. } => format!(
            "No answer from the server ({error}). Your text is kept. Send again: the same request \
             id makes sure that only one session starts."
        ),
        _ => format!("Cannot create the session: {error}"),
    }
}

impl Render for DraftPane {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx).clone();
        let empty =
            !(prompt::can_send(self.input.read(cx).text()) || !self.attach.items.is_empty());
        let project_label = if self.chat {
            CHAT_LABEL.to_owned()
        } else {
            self.choice(cx)
                .map_or_else(|| "No project".to_owned(), |c| c.label)
        };
        let worktree = self.mode == SessionMode::Worktree && !self.chat;
        // The prompt box controls are the same as in a session: attach, link, model, send. The
        // project, the mode and the base branch are in the middle of the view (design-v5 13.3).
        let mut controls: Vec<AnyElement> = vec![
            attach_button(cx, |this: &mut Self, cx| this.attach_clicked(cx)),
            link_button(
                self.panel == Some(Panel::Links),
                cx,
                |this: &mut Self, window, cx| {
                    if !this.busy {
                        this.toggle_panel(Panel::Links, window, cx);
                    }
                },
            ),
        ];
        let mut setup: Vec<AnyElement> = vec![
            menu_chip("draft-project-picker", project_label, cx)
                .debug_selector(|| "draft-project-picker".to_owned())
                .on_click(cx.listener(|this, _, window, cx| {
                    if !this.busy {
                        this.toggle_panel(Panel::Projects, window, cx);
                    }
                }))
                .into_any_element(),
        ];
        // A chat has no checkout and no worktree: no mode and no base branch.
        if !self.chat {
            setup.push(
                chip("draft-mode-local", "Local", !worktree, cx)
                    .debug_selector(|| "draft-mode-local".to_owned())
                    .on_click(
                        cx.listener(|this, _, _, cx| this.set_mode(SessionMode::Checkout, cx)),
                    )
                    .into_any_element(),
            );
            setup.push(
                chip("draft-mode-worktree", "Worktree", worktree, cx)
                    .debug_selector(|| "draft-mode-worktree".to_owned())
                    .on_click(
                        cx.listener(|this, _, _, cx| this.set_mode(SessionMode::Worktree, cx)),
                    )
                    .into_any_element(),
            );
        }
        if worktree {
            setup.push(
                div()
                    .debug_selector(|| "draft-base".to_owned())
                    .w(px(150.))
                    .child(self.base.clone())
                    .into_any_element(),
            );
        }
        let model_label = self.picker.read(cx).label();
        controls.push(
            menu_chip("draft-model-picker", model_label, cx)
                .debug_selector(|| "draft-model-picker".to_owned())
                .on_click(
                    cx.listener(|this, _, window, cx| this.toggle_panel(Panel::Model, window, cx)),
                )
                .into_any_element(),
        );
        let pane = cx.entity();
        let action = send_button(
            "draft-send",
            !empty && !self.busy,
            move |_, _, cx| {
                pane.update(cx, |this, cx| {
                    let text = this.input.read(cx).text().to_owned();
                    this.send(text, cx);
                })
            },
            cx,
        )
        .into_any_element();
        let pane = cx.entity();
        let root = div()
            .relative()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col();
        // A drop of files on the desktop. The web gives a drop as a paste of file names.
        #[cfg(not(target_family = "wasm"))]
        let root = root.on_drop(cx.listener(|this, paths: &gpui::ExternalPaths, _, cx| {
            read_dropped(this, paths.paths().to_vec(), cx, Self::add_files_and_error)
        }));
        root.when(self.panel.is_some(), |d| {
            // A click outside the popover closes it.
            d.child(popover::backdrop("draft-backdrop", move |window, cx| {
                pane.update(cx, |this, cx| this.close_panel_focus(window, cx))
            }))
        })
        .child(
            // The empty transcript: the text and, below it, the selectors of the new session.
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_4()
                .px_4()
                .child(div().text_color(t.muted).child(
                    "Start a new session. The session is made when you send the first prompt.",
                ))
                .child(
                    // The project and branch popovers float over the top edge of this row.
                    div()
                        .debug_selector(|| "draft-setup".to_owned())
                        .relative()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .justify_center()
                        .gap_2()
                        .children(setup)
                        .when(self.panel == Some(Panel::Projects), |d| {
                            d.children(self.render_panel(cx).map(|content| {
                                popover::above(
                                    "draft-popover",
                                    &self.popover_focus,
                                    POPOVER_WIDTH,
                                    content,
                                    &t,
                                )
                            }))
                        })
                        .when_some(self.render_branches(cx), |d, content| {
                            d.child(popover::above(
                                "branch-popover",
                                &self.popover_focus,
                                POPOVER_WIDTH,
                                content,
                                &t,
                            ))
                        }),
                ),
        )
        .child(
            div().flex_none().w_full().px_4().pb_3().child(
                column()
                    .flex()
                    .flex_col()
                    .children(
                        self.error
                            .clone()
                            .map(|e| div().pb_2().text_size(px(12.)).text_color(t.error).child(e)),
                    )
                    .children(
                        self.notice
                            .clone()
                            .map(|n| div().pb_2().text_size(px(12.)).text_color(t.muted).child(n)),
                    )
                    .when(self.repair.is_some() && worktree, |d| {
                        d.child(
                            div().pb_2().flex().flex_row().child(
                                chip(
                                    "first-commit",
                                    if self.busy {
                                        "Making first commit…"
                                    } else {
                                        "Make first commit"
                                    },
                                    true,
                                    cx,
                                )
                                .on_click(cx.listener(|this, _, _, cx| this.make_first_commit(cx))),
                            ),
                        )
                    })
                    .children(self.links_slot(cx))
                    .children(attachment_chips(
                        &self.attach,
                        cx,
                        |this: &mut Self, id, cx| this.remove_file(id, cx),
                        |_, _, _| {},
                    ))
                    .child(
                        // The popovers float over the top edge of the card. They do not
                        // change the height of the box.
                        div()
                            .relative()
                            .w_full()
                            .child(prompt_card(&self.input, controls, action, cx))
                            .when(self.panel.is_some_and(|p| p != Panel::Projects), |d| {
                                d.children(self.render_panel(cx).map(|content| {
                                    popover::above(
                                        "draft-popover",
                                        &self.popover_focus,
                                        POPOVER_WIDTH,
                                        content,
                                        &t,
                                    )
                                }))
                            }),
                    ),
            ),
        )
    }
}

#[cfg(test)]
impl DraftPane {
    pub(crate) fn test_send(&mut self, text: &str, cx: &mut Context<Self>) {
        self.send(text.to_owned(), cx);
    }
    pub(crate) fn test_add_files(
        &mut self,
        files: Vec<crate::host::PickedFile>,
        cx: &mut Context<Self>,
    ) {
        self.add_files(files, cx);
    }
    pub(crate) fn test_file_chips(&self) -> Vec<(String, String, Option<&'static str>)> {
        use crate::model::attachments::FileState;
        self.attach
            .items
            .files()
            .iter()
            .map(|f| {
                let state = match &f.state {
                    FileState::Uploading => "uploading".to_owned(),
                    FileState::Ready(_) => "ready".to_owned(),
                    FileState::Failed(e) => e.clone(),
                };
                (f.name.clone(), state, f.note)
            })
            .collect()
    }
    pub(crate) fn test_add_link(&mut self, id: SessionId, cx: &mut Context<Self>) {
        self.link_ids.push(id);
        cx.notify();
    }
    pub(crate) fn test_link_ids(&self) -> Vec<SessionId> {
        self.link_ids.clone()
    }
    pub(crate) fn test_base_text(&self, cx: &gpui::App) -> String {
        self.base.read(cx).text().to_owned()
    }
    pub(crate) fn test_set_base(
        &mut self,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        focus_input(&self.base, window, cx);
        self.base.update(cx, |b, cx| b.set_text(text, window, cx));
    }
    pub(crate) fn test_branch_rows(&self) -> Vec<String> {
        self.branches.items.iter().map(|b| b.name.clone()).collect()
    }
    pub(crate) fn test_paste(
        &mut self,
        item: gpui::ClipboardItem,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.input
            .update(cx, |i, cx| i.paste_item(item, window, cx));
    }

    pub(crate) fn test_send_input(&mut self, cx: &mut Context<Self>) {
        let text = self.input.read(cx).text().to_owned();
        self.send(text, cx);
    }
    pub(crate) fn test_make_first_commit(&mut self, cx: &mut Context<Self>) {
        self.make_first_commit(cx);
    }
    pub(crate) fn test_set_project(
        &mut self,
        project: (ServerId, ProjectId),
        cx: &mut Context<Self>,
    ) {
        self.set_project(project, cx);
    }
    pub(crate) fn test_set_chat(&mut self, cx: &mut Context<Self>) {
        self.set_chat(cx);
    }
    pub(crate) fn test_set_mode(&mut self, mode: SessionMode, cx: &mut Context<Self>) {
        self.set_mode(mode, cx);
    }
    pub(crate) fn test_set_text(
        &mut self,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.input.update(cx, |i, cx| i.set_text(text, window, cx));
    }
    pub(crate) fn test_text(&self, cx: &gpui::App) -> String {
        self.input.read(cx).text().to_owned()
    }
    pub(crate) fn test_error(&self) -> Option<&str> {
        self.error.as_deref()
    }
    pub(crate) fn test_notice(&self) -> Option<&str> {
        self.notice.as_deref()
    }
    pub(crate) fn test_repair_offered(&self) -> bool {
        self.repair.is_some()
    }
    pub(crate) fn test_busy(&self) -> bool {
        self.busy
    }
    pub(crate) fn test_picker(&self) -> Entity<ModelPicker> {
        self.picker.clone()
    }
    pub(crate) fn test_request_id(&self) -> &str {
        &self.request_id
    }
}
