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
use crate::model::links::{chip_title, link_label};
use crate::model::pick_list;
use crate::model::prompt;
use crate::theme::theme;
use crate::views::model_picker::{ModelPicker, ModelPickerEvent};
use crate::views::session::attachments::{
    AttachUi, FilesDone, attach_button, attachment_chips, choose_files, image_mode, read_dropped,
    start_uploads,
};
use crate::views::session::{
    LinkChip, PROMPT_MAX_HEIGHT, chip, column, link_button, link_chips, menu_chip, prompt_card,
    send_button,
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
    Model,
    Links,
}

/// The selector dialogs in the middle of the view (design-v5 14.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Dialog {
    Projects,
    Branches,
}

/// The width of the popovers above the prompt box.
const POPOVER_WIDTH: f32 = 380.;

/// The width of a selector dialog.
const DIALOG_WIDTH: f32 = 420.;

/// The label of the branch selector while no base branch is chosen.
const DEFAULT_BRANCH_LABEL: &str = "Base branch (default)";

/// The branch dialog: the branches that match the text of the search input.
#[derive(Default)]
struct Branches {
    items: Vec<BranchItem>,
    selected: Option<usize>,
    /// Grows at each call. An answer of an older call is dropped.
    ticket: u64,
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
    /// The "Private" switch (design v10 section 2.3). It has an effect only when the server of
    /// the target has private sessions: see `private_on`.
    private: bool,
    /// The base branch of a worktree. Empty is the default branch of the project.
    base: String,
    /// The model and the thinking level (design-v3 section 3).
    picker: Entity<ModelPicker>,
    input: Entity<TextInput>,
    panel: Option<Panel>,
    /// The popovers and the fields in them share this handle. A loss of focus closes them.
    popover_focus: FocusHandle,
    /// The open selector dialog. It does not take the focus of the search input on open.
    dialog: Option<Dialog>,
    /// The row that Up and Down chose in the project dialog.
    project_selected: Option<usize>,
    /// The scroll of the two lists. A chosen row scrolls into view.
    project_scroll: gpui::ScrollHandle,
    branch_scroll: gpui::ScrollHandle,
    /// The focus of the dialog. It takes the keys (Escape, Up, Down, Enter) while no input has
    /// the focus.
    dialog_focus: FocusHandle,
    project_filter: Entity<TextInput>,
    branch_search: Entity<TextInput>,
    /// The thread links popover, and the threads that the first prompt links.
    links: Entity<ThreadPicker>,
    link_ids: Vec<SessionId>,
    /// The workspace of each linked thread that is in another workspace (WI-148).
    link_workspaces:
        std::collections::HashMap<SessionId, perry_protocol::workspace_links::LinkedWorkspace>,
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
        let branch_search = cx.new(|cx| TextInput::single_line("Search or type a branch", cx));
        // The search input takes the keys of its dialog (Up, Down, Enter, Tab and Escape).
        branch_search.update(cx, |b, cx| b.set_capture(true, cx));
        let project_filter = cx.new(|cx| TextInput::single_line("Filter projects", cx).clearable());
        project_filter.update(cx, |f, cx| f.set_capture(true, cx));
        let links = cx.new(|cx| ThreadPicker::new(model.clone(), cx));
        let popover_focus = cx.focus_handle();
        let dialog_focus = cx.focus_handle();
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
            cx.subscribe(&branch_search, |this, _, _: &Changed, cx| {
                this.query_branches(cx)
            }),
            cx.subscribe_in(
                &branch_search,
                window,
                |this, _, event: &Nav, window, cx| this.dialog_key(event.0, window, cx),
            ),
            cx.on_focus_out(&popover_focus, window, |this, _, _, cx| {
                if this.panel.take().is_some() {
                    cx.notify();
                }
            }),
            cx.subscribe(&project_filter, |this, _, _: &Changed, cx| {
                this.project_selected = None;
                cx.notify()
            }),
            cx.subscribe_in(
                &project_filter,
                window,
                |this, _, event: &Nav, window, cx| this.dialog_key(event.0, window, cx),
            ),
            cx.subscribe_in(&links, window, |this, _, event, window, cx| match event {
                ThreadPickerEvent::Picked(id, workspace) => {
                    if !this.link_ids.contains(id) {
                        this.link_ids.push(*id);
                        if let Some(w) = workspace {
                            this.link_workspaces.insert(*id, w.clone());
                        }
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
            private: false,
            base: String::new(),
            picker,
            input,
            panel: None,
            popover_focus,
            dialog: None,
            project_selected: None,
            project_scroll: gpui::ScrollHandle::new(),
            branch_scroll: gpui::ScrollHandle::new(),
            dialog_focus,
            project_filter,
            branch_search,
            links,
            link_ids: Vec::new(),
            link_workspaces: Default::default(),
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
            // A branch of the old project may not exist in the new one.
            self.base.clear();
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
            if self.selected != Some(project) {
                self.base.clear();
            }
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

    /// The server that the draft creates on: the server of the workspace for a chat, and the
    /// server of the project for a session.
    fn target_server(&self, cx: &gpui::App) -> Option<ServerId> {
        if self.chat {
            self.chat_workspace(cx).map(|(server, _)| server)
        } else {
            self.choice(cx).map(|c| c.server)
        }
    }

    /// True when the server of the target has private sessions. An old server ignores the
    /// field and would make a shared session, so the switch is hidden for it.
    fn private_available(&self, cx: &gpui::App) -> bool {
        self.target_server(cx)
            .is_some_and(|server| self.store.supports_private_sessions(server))
    }

    /// The value that goes into the request.
    fn private_on(&self, cx: &gpui::App) -> bool {
        self.private && self.private_available(cx)
    }

    /// The switch can stay on while the user picks a project of an old server. The draft must
    /// not send a shared session without a word. So it turns the switch off, shows the reason
    /// and does not send. Gives `true` when the send can go on.
    fn private_choice_ok(&mut self, cx: &mut Context<Self>) -> bool {
        if self.private && !self.private_available(cx) {
            self.private = false;
            self.error = Some(
                "This server has no private sessions. Private is now off. Send again to make a \
                 shared session, or pick another project."
                    .to_owned(),
            );
            cx.notify();
            return false;
        }
        true
    }

    fn toggle_private(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.private = !self.private;
        cx.notify();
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
        if self.busy
            || !prompt::can_send(&text)
            || !self.files_ready(cx)
            || !self.private_choice_ok(cx)
        {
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
        let base_text = self.base.clone();
        let request = build_session_request(&DraftFields {
            mode: self.mode,
            base_branch: &base_text,
            model: &model_text,
            thinking: thinking.as_deref(),
            prompt: &text,
            client_request_id: &self.request_id,
            links: &self.link_ids,
            attachments: &self.attach.items.file_ids(),
            private: self.private_on(cx),
        });
        self.busy = true;
        self.error = None;
        self.notice = None;
        self.panel = None;
        self.dialog = None;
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
            private: self.private_on(cx),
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

    /// Close the popovers above the prompt box and the selector dialog (`Escape`). Returns
    /// `true` if one was open.
    pub(crate) fn close_panel(&mut self, cx: &mut Context<Self>) -> bool {
        let dialog = self.dialog.take();
        if self.panel.take().is_none() && dialog.is_none() {
            return false;
        }
        // An answer that comes after the close is dropped.
        self.branches.ticket += 1;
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
        self.dialog = None;
        self.panel = open.then_some(panel);
        if open {
            match panel {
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
        self.link_workspaces.clear();
        // The numbers of the items are not used again: an upload of the old workspace that
        // ends later cannot match a new item.
        self.attach.items.clear();
    }

    /// The session exists but its first prompt failed. The links go to its prompt box as pending
    /// links. The uploaded files cannot move there: the text tells it. Returns that text (empty
    /// when there is nothing to tell).
    fn keep_extras_for(&self, key: SessionKey) -> &'static str {
        for id in &self.link_ids {
            self.store
                .add_pending_link_in(key, *id, self.link_workspaces.get(id).cloned());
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

    // ---- the selector dialogs ----

    /// Open the project or the branch dialog in the middle of the view. The search input does
    /// not get the focus (a phone would show the keyboard). The dialog itself gets it, so the
    /// keys Escape, Up, Down and Enter work. A click on the input gives it the focus.
    fn open_dialog(&mut self, dialog: Dialog, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy || (dialog == Dialog::Branches && self.branch_project().is_none()) {
            return;
        }
        self.panel = None;
        self.dialog = Some(dialog);
        self.branches.selected = None;
        self.project_selected = None;
        match dialog {
            Dialog::Projects => self
                .project_filter
                .update(cx, |f, cx| f.set_text("", window, cx)),
            Dialog::Branches => {
                self.branches.answered = None;
                self.branches.items.clear();
                self.branch_search
                    .update(cx, |f, cx| f.set_text("", window, cx));
                self.query_branches(cx);
            }
        }
        window.focus(&self.dialog_focus, cx);
        cx.notify();
    }

    /// The project whose branches the branch dialog shows. A checkout and a chat have no base.
    fn branch_project(&self) -> Option<(ServerId, ProjectId)> {
        if self.chat || self.mode != SessionMode::Worktree {
            return None;
        }
        self.selected
    }

    /// Ask the server for the branches that match the search input.
    fn query_branches(&mut self, cx: &mut Context<Self>) {
        if self.dialog != Some(Dialog::Branches) {
            return;
        }
        let Some((server, project)) = self.branch_project() else {
            self.dialog = None;
            return;
        };
        self.branches.ticket += 1;
        let ticket = self.branches.ticket;
        // The old rows stay on the screen until the answer, but no row is chosen: Enter must
        // not pick a branch for an older text.
        self.branches.selected = None;
        let query = self.branch_search.read(cx).text().trim().to_owned();
        let store = self.store.clone();
        cx.spawn(async move |this, cx| {
            let result = store.project_branches(server, project, &query).await;
            let _ = this.update(cx, |this, cx| {
                if this.branches.ticket != ticket {
                    return;
                }
                match result {
                    Ok(items) => this.branches.items = items,
                    Err(e) => {
                        tracing::debug!("cannot list the branches: {e}");
                        this.branches.items.clear();
                    }
                }
                this.branches.answered = Some(query);
                this.branches.selected = pick_list::clamp(
                    this.branches.selected,
                    this.branches.items.len()
                        + usize::from(this.branches.answered.as_deref() == Some("")),
                );
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// The keys of the open dialog: Up and Down move in the list, Enter picks, and Escape
    /// closes. They come from the search input or from the dialog itself.
    fn dialog_key(&mut self, key: NavKey, window: &mut Window, cx: &mut Context<Self>) {
        match key {
            NavKey::Escape => self.close_panel_focus(window, cx),
            NavKey::Up | NavKey::Down => {
                if self.dialog == Some(Dialog::Projects) {
                    let delta = if key == NavKey::Up { -1 } else { 1 };
                    let len = self.project_rows(cx).len();
                    self.project_selected = pick_list::step(self.project_selected, delta, len);
                    if let Some(i) = self.project_selected {
                        self.project_scroll.scroll_to_item(i);
                    }
                    cx.notify();
                } else if self.dialog == Some(Dialog::Branches) {
                    let delta = if key == NavKey::Up { -1 } else { 1 };
                    let len = self.branch_rows(cx);
                    self.branches.selected = pick_list::step(self.branches.selected, delta, len);
                    if let Some(i) = self.branches.selected {
                        self.branch_scroll.scroll_to_item(i);
                    }
                    cx.notify();
                }
            }
            NavKey::Enter if self.dialog == Some(Dialog::Projects) => {
                let rows = self.project_rows(cx);
                let row = pick_list::clamp(self.project_selected, rows.len())
                    .and_then(|i| rows.get(i))
                    .map(|(target, _)| *target);
                // With no row chosen, the dialog stays open.
                if let Some(target) = row {
                    self.pick_project(target, window, cx);
                }
            }
            NavKey::Enter if self.dialog == Some(Dialog::Branches) => {
                let len = self.branch_rows(cx);
                let typed = self.branch_search.read(cx).text().trim().to_owned();
                // With no text, the first row is "Default branch".
                let offset = usize::from(typed.is_empty());
                let row = pick_list::clamp(self.branches.selected, len);
                match row {
                    Some(i) if i < offset => self.pick_branch("", window, cx),
                    Some(i) => match self.branches.items.get(i - offset).map(|b| b.name.clone()) {
                        Some(name) => self.pick_branch(&name, window, cx),
                        None => self.close_panel_focus(window, cx),
                    },
                    // No row is chosen: the typed name is the base, also when it is not in
                    // the list. An empty text keeps the base.
                    None if !typed.is_empty() => self.pick_branch(&typed, window, cx),
                    None => self.close_panel_focus(window, cx),
                }
            }
            _ => {}
        }
    }

    /// The number of rows of the branch dialog: the default row (no text) and the matches.
    fn branch_rows(&self, cx: &gpui::App) -> usize {
        let typed = self.branch_search.read(cx).text().trim().is_empty();
        self.branches.items.len() + usize::from(typed)
    }

    /// Take `name` as the base branch and close the dialog. An empty name is the default.
    fn pick_branch(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.base = name.to_owned();
        self.close_panel_focus(window, cx);
        cx.notify();
    }

    /// The dialog in the middle of the view, over a dimmed layer. A click on the layer closes
    /// it. The layer blocks the mouse for the view below it.
    pub(crate) fn render_dialog(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let dialog = self.dialog?;
        let t = theme(cx).clone();
        let (title, selector, body) = match dialog {
            Dialog::Projects => ("Project", "draft-project-dialog", self.render_projects(cx)),
            Dialog::Branches => (
                "Base branch",
                "draft-branch-dialog",
                self.render_branches(cx)?,
            ),
        };
        let card = div()
            .debug_selector(move || selector.to_owned())
            .track_focus(&self.dialog_focus)
            .key_context("DraftDialog")
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                let key = match event.keystroke.key.as_str() {
                    "escape" => NavKey::Escape,
                    "up" => NavKey::Up,
                    "down" => NavKey::Down,
                    "enter" => NavKey::Enter,
                    _ => return,
                };
                this.dialog_key(key, window, cx);
            }))
            .w(px(DIALOG_WIDTH))
            .max_w_full()
            .max_h_full()
            .overflow_hidden()
            .p_4()
            .flex()
            .flex_col()
            .gap_3()
            .rounded_lg()
            .border_1()
            .border_color(t.border)
            .bg(t.bg)
            .shadow_lg()
            .occlude()
            .child(
                div()
                    .flex_none()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_size(px(16.))
                    .child(title),
            )
            .child(
                div()
                    .id("draft-dialog-body")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(body),
            );
        Some(
            gpui::deferred(
                div()
                    .absolute()
                    .inset_0()
                    .p_4()
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(t.overlay)
                    .occlude()
                    .debug_selector(|| "draft-dialog-backdrop".to_owned())
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| this.close_panel_focus(window, cx)),
                    )
                    .child(card),
            )
            .with_priority(1)
            .into_any_element(),
        )
    }

    /// The chips of the linked threads (the label of each).
    fn link_chip_items(&self, cx: &gpui::App) -> Vec<LinkChip> {
        let Some((server, workspace)) = self.chat_workspace(cx) else {
            return Vec::new();
        };
        let model = self.model.read(cx);
        let snap = &model.snapshot;
        let linked = model.store.linked_groups(server, workspace);
        self.link_ids
            .iter()
            .map(|id| LinkChip {
                id: *id,
                label: link_label(
                    self.link_workspaces.get(id).map(|w| w.name.as_str()),
                    &chip_title(snap, &linked, server, *id),
                ),
                // The draft is not a session: a chip has no click.
                open: None,
            })
            .collect()
    }

    /// The chips of the linked threads, above the card.
    fn links_slot(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let items = self.link_chip_items(cx);
        link_chips(
            items,
            cx,
            |this: &mut Self, id, cx| {
                this.link_ids.retain(|x| *x != id);
                this.link_workspaces.remove(&id);
                cx.notify();
            },
            None,
        )
    }

    /// The content of the branch dialog: the search input and the matching branches.
    fn render_branches(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let t = theme(cx).clone();
        let typed = self.branch_search.read(cx).text().trim().to_owned();
        let mut list = div()
            .id("branch-list")
            .track_scroll(&self.branch_scroll)
            // A fixed minimum: the dialog does not jump when the answer comes.
            .min_h(px(160.))
            .max_h(px(260.))
            .overflow_y_scroll()
            .flex()
            .flex_col();
        // The default base is the first entry. It clears the choice.
        if typed.is_empty() {
            list = list.child(
                branch_row(
                    "branch-default",
                    "Default branch",
                    false,
                    self.branches.selected == Some(0),
                    &t,
                )
                .debug_selector(|| "branch-default".to_owned())
                .on_click(cx.listener(|this, _, window, cx| this.pick_branch("", window, cx))),
            );
        }
        let answered = self.branches.answered.is_some();
        for (i, item) in self.branches.items.iter().enumerate() {
            let name = item.name.clone();
            list = list.child(
                branch_row(
                    ("branch-row", i),
                    &item.name,
                    item.remote,
                    self.branches.selected == Some(i + usize::from(typed.is_empty())),
                    &t,
                )
                .debug_selector(move || format!("branch-row-{i}"))
                .on_click(
                    cx.listener(move |this, _, window, cx| this.pick_branch(&name, window, cx)),
                ),
            );
        }
        // The note comes last: the index of a row is its child index (the scroll uses it).
        if answered && !typed.is_empty() && !self.branches.items.iter().any(|b| b.name == typed) {
            list = list.child(
                div()
                    .px_2()
                    .py_1()
                    .text_size(px(12.))
                    .text_color(t.muted)
                    .child("Press Enter to use the text as the base."),
            );
        }
        Some(
            div()
                .flex()
                .flex_col()
                .gap_2()
                .child(self.branch_search.clone())
                .child(list)
                .into_any_element(),
        )
    }

    /// The rows of the project dialog that the filter keeps: "No project (chat)" first (it
    /// needs a workspace), then the projects. `None` is the chat row.
    fn project_rows(&self, cx: &gpui::App) -> Vec<(Option<(ServerId, ProjectId)>, String)> {
        let query = self.project_filter.read(cx).text().trim().to_lowercase();
        let mut rows = Vec::new();
        if self.chat_workspace(cx).is_some()
            && (query.is_empty() || CHAT_LABEL.to_lowercase().contains(&query))
        {
            rows.push((None, CHAT_LABEL.to_owned()));
        }
        rows.extend(
            self.choices(cx)
                .into_iter()
                .filter(|c| query.is_empty() || c.label.to_lowercase().contains(&query))
                .map(|c| (Some((c.server, c.project.id)), c.label)),
        );
        rows
    }

    /// Pick a row of the project dialog.
    fn pick_project(
        &mut self,
        row: Option<(ServerId, ProjectId)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match row {
            Some(target) => self.set_project(target, cx),
            None => self.set_chat(cx),
        }
        self.close_panel_focus(window, cx);
    }

    /// The content of the project dialog.
    fn render_projects(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = theme(cx).clone();
        let rows = self.project_rows(cx);
        let mut list = div()
            .id("draft-projects")
            .track_scroll(&self.project_scroll)
            .max_h(px(260.))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_1();
        if rows.is_empty() && self.project_filter.read(cx).text().trim().is_empty() {
            list = list.child(div().text_color(t.muted).child("No projects yet."));
        }
        let mut project_index = 0u32;
        for (i, (target, label)) in rows.into_iter().enumerate() {
            let selected = self.project_selected == Some(i);
            let on = match target {
                None => self.chat,
                Some(p) => !self.chat && self.selected == Some(p),
            };
            let (id, selector): (gpui::ElementId, String) = match target {
                None => ("draft-project-chat".into(), "draft-project-chat".to_owned()),
                Some(_) => {
                    let n = project_index;
                    project_index += 1;
                    (("draft-project", n).into(), format!("draft-project-{n}"))
                }
            };
            list = list.child(
                chip(id, label, on || selected, cx)
                    .debug_selector(move || selector.clone())
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.pick_project(target, window, cx)
                    })),
            );
        }
        // The last entry opens the project settings of the workspace.
        let ws = self.chat_workspace(cx);
        let manage = chip("draft-manage-projects", "Manage projects…", false, cx)
            .debug_selector(|| "draft-manage-projects".to_owned())
            .child(icon("settings", t.secondary).size(px(12.)));
        div()
            .debug_selector(|| "draft-project-panel".to_owned())
            .flex()
            .flex_col()
            .gap_1()
            .child(self.project_filter.clone())
            .child(list)
            .when_some(ws, |d, (server, workspace)| {
                d.child(manage.on_click(cx.listener(move |this, _, _, cx| {
                    this.dialog = None;
                    cx.emit(DraftEvent::ManageProjects(server, workspace));
                    cx.notify();
                })))
            })
            .into_any_element()
    }

    /// The content of the open popover. The frame comes from `widgets::popover`.
    fn render_panel(&self, _cx: &mut Context<Self>) -> Option<AnyElement> {
        Some(match self.panel? {
            Panel::Model => self.picker.clone().into_any_element(),
            Panel::Links => self.links.clone().into_any_element(),
        })
    }
}

/// A row of the branch list.
fn branch_row(
    id: impl Into<gpui::ElementId>,
    name: &str,
    remote: bool,
    active: bool,
    t: &crate::theme::Theme,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex()
        .flex_row()
        .items_center()
        .gap_2()
        .h(px(32.))
        .px_2()
        .rounded_lg()
        .text_size(px(13.))
        .cursor_pointer()
        .when(active, |d| d.bg(t.active))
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
                .child(name.to_owned()),
        )
        .when(remote, |d| {
            d.child(div().flex_none().text_color(t.muted).child("remote"))
        })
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
        // The selectors are in one column: the project, the mode, the base branch.
        let mut setup: Vec<AnyElement> =
            vec![
                menu_chip("draft-project-picker", project_label, cx)
                    .debug_selector(|| "draft-project-picker".to_owned())
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open_dialog(Dialog::Projects, window, cx)
                    }))
                    .into_any_element(),
            ];
        // A chat has no checkout and no worktree: no mode and no base branch.
        if !self.chat {
            setup.push(
                div()
                    .debug_selector(|| "draft-mode".to_owned())
                    .flex()
                    .flex_row()
                    .gap_2()
                    .child(
                        chip("draft-mode-local", "Local", !worktree, cx)
                            .debug_selector(|| "draft-mode-local".to_owned())
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.set_mode(SessionMode::Checkout, cx)
                            })),
                    )
                    .child(
                        chip("draft-mode-worktree", "Worktree", worktree, cx)
                            .debug_selector(|| "draft-mode-worktree".to_owned())
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.set_mode(SessionMode::Worktree, cx)
                            })),
                    )
                    .into_any_element(),
            );
        }
        if self.private_available(cx) {
            let on = self.private;
            let lock_color = if on { t.text } else { t.muted };
            setup.push(
                div()
                    .flex()
                    .flex_row()
                    .child(
                        chip("draft-private", "Private", on, cx)
                            .debug_selector(|| "draft-private".to_owned())
                            .child(crate::widgets::icon("lock", lock_color).size(px(12.)))
                            .on_click(cx.listener(|this, _, _, cx| this.toggle_private(cx))),
                    )
                    .into_any_element(),
            );
        }
        if worktree {
            let label = if self.base.is_empty() {
                DEFAULT_BRANCH_LABEL.to_owned()
            } else {
                self.base.clone()
            };
            setup.push(
                menu_chip("draft-branch-picker", label, cx)
                    .debug_selector(|| "draft-branch-picker".to_owned())
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open_dialog(Dialog::Branches, window, cx)
                    }))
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
                    div()
                        .debug_selector(|| "draft-setup".to_owned())
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap_2()
                        .children(setup),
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
                            .when(self.panel.is_some(), |d| {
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
    pub(crate) fn test_link_chip_labels(&self, cx: &gpui::App) -> Vec<String> {
        self.link_chip_items(cx)
            .into_iter()
            .map(|c| c.label)
            .collect()
    }
    pub(crate) fn test_link_ids(&self) -> Vec<SessionId> {
        self.link_ids.clone()
    }
    pub(crate) fn test_base_text(&self) -> String {
        self.base.clone()
    }
    /// Type into the search input of the branch dialog (no focus change).
    pub(crate) fn test_set_branch_search(
        &mut self,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.branch_search
            .update(cx, |b, cx| b.set_text(text, window, cx));
    }
    /// `true` if the search input of the open dialog has the focus.
    pub(crate) fn test_search_focused(&self, window: &Window, cx: &gpui::App) -> bool {
        let handle = match self.dialog {
            Some(Dialog::Branches) => self.branch_search.read(cx).focus_handle.clone(),
            Some(Dialog::Projects) => self.project_filter.read(cx).focus_handle.clone(),
            None => return false,
        };
        handle.is_focused(window)
    }
    pub(crate) fn test_set_project_filter(
        &mut self,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.project_filter
            .update(cx, |f, cx| f.set_text(text, window, cx));
    }
    pub(crate) fn test_dialog_focused(&self, window: &Window) -> bool {
        self.dialog_focus.is_focused(window)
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
    pub(crate) fn test_private_available(&self, cx: &gpui::App) -> bool {
        self.private_available(cx)
    }
    pub(crate) fn test_private_on(&self, cx: &gpui::App) -> bool {
        self.private_on(cx)
    }
    pub(crate) fn test_toggle_private(&mut self, cx: &mut Context<Self>) {
        self.toggle_private(cx);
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
