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
use crate::model::prompt;
use crate::theme::theme;
use crate::views::model_picker::ModelPicker;
use crate::views::session::{PROMPT_MAX_HEIGHT, chip, column, menu_chip, prompt_card, send_button};
use crate::views::store_model::StoreModel;
use crate::widgets::input::focus_input;
use crate::widgets::{Submitted, TextInput};
use gpui::{
    AnyElement, Context, Entity, EventEmitter, IntoElement, Render, Subscription, Window, div,
    prelude::*, px,
};
use perry_client_core::{ClientStore, ServerId, SessionKey};
use perry_protocol::{ProjectId, SessionMode, WorkspaceId};

/// What the draft asks of the window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DraftEvent {
    /// The session exists. Open it. When `restore` is set, the first step failed: put the
    /// text back into the prompt box and show the error.
    Created {
        key: SessionKey,
        restore: Option<(String, Option<String>)>,
    },
}

impl EventEmitter<DraftEvent> for DraftPane {}

/// The hint with the `base_not_commit` error.
const FIRST_COMMIT_HINT: &str = "The project has no commit yet, so a worktree has no base. \
     Make an empty first commit, or choose \"Local\".";

/// The entry of the project list that starts a chat.
const CHAT_LABEL: &str = "No project (chat)";

/// Which small panel is open above the prompt box.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Panel {
    Projects,
    Model,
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
        focus_input(&input, window, cx);
        let mut subs =
            vec![
                cx.subscribe_in(&input, window, |this, _, event: &Submitted, _, cx| {
                    this.send(event.0.clone(), cx)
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

    fn send(&mut self, text: String, cx: &mut Context<Self>) {
        if self.busy || !prompt::can_send(&text) {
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
                            Some(e) => Some((
                                text.clone(),
                                Some(format!(
                                    "The session was made, but the prompt was not sent: {e}"
                                )),
                            )),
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
                            Some(e) => Some((
                                text.clone(),
                                Some(format!(
                                    "The chat was made, but the prompt was not sent: {e}"
                                )),
                            )),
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

    /// Close the list above the prompt box (`Escape`). Returns `true` if one was open.
    pub(crate) fn close_panel(&mut self, cx: &mut Context<Self>) -> bool {
        if self.panel.take().is_none() {
            return false;
        }
        cx.notify();
        true
    }

    fn toggle_panel(&mut self, panel: Panel, cx: &mut Context<Self>) {
        self.panel = if self.panel == Some(panel) {
            None
        } else {
            Some(panel)
        };
        if self.panel == Some(Panel::Model) {
            self.picker.update(cx, |p, cx| p.ensure_loaded(cx));
        }
        cx.notify();
    }

    fn render_panel(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let panel = self.panel?;
        let t = theme(cx).clone();
        let frame = div()
            .w_full()
            .mb_2()
            .p_2()
            .rounded_lg()
            .border_1()
            .border_color(t.border)
            .bg(t.card)
            .flex()
            .flex_col()
            .gap_1();
        Some(match panel {
            Panel::Projects => {
                let mut list = frame
                    .id("draft-projects")
                    .max_h(px(200.))
                    .overflow_y_scroll();
                let choices = self.choices(cx);
                // "No project (chat)" is first. It needs a workspace.
                if self.chat_workspace(cx).is_some() {
                    list = list.child(
                        chip("draft-project-chat", CHAT_LABEL, self.chat, cx)
                            .debug_selector(|| "draft-project-chat".to_owned())
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.set_chat(cx);
                                this.panel = None;
                                cx.notify();
                            })),
                    );
                }
                if choices.is_empty() {
                    list = list.child(div().text_color(t.muted).child("No projects yet."));
                }
                for (i, c) in choices.iter().enumerate() {
                    let on = !self.chat && self.selected == Some((c.server, c.project.id));
                    let target = (c.server, c.project.id);
                    list = list.child(
                        chip(("draft-project", i), c.label.clone(), on, cx).on_click(cx.listener(
                            move |this, _, _, cx| {
                                this.set_project(target, cx);
                                this.panel = None;
                                cx.notify();
                            },
                        )),
                    );
                }
                list.into_any_element()
            }
            Panel::Model => self.picker.clone().into_any_element(),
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
        let empty = !prompt::can_send(self.input.read(cx).text());
        let project_label = if self.chat {
            CHAT_LABEL.to_owned()
        } else {
            self.choice(cx)
                .map_or_else(|| "No project".to_owned(), |c| c.label)
        };
        let worktree = self.mode == SessionMode::Worktree && !self.chat;
        let mut controls: Vec<AnyElement> = vec![
            menu_chip("draft-project-picker", project_label, cx)
                .debug_selector(|| "draft-project-picker".to_owned())
                .on_click(cx.listener(|this, _, _, cx| {
                    if !this.busy {
                        this.toggle_panel(Panel::Projects, cx);
                    }
                }))
                .into_any_element(),
        ];
        // A chat has no checkout and no worktree: no mode and no base branch.
        if !self.chat {
            controls.push(
                chip("draft-mode-local", "Local", !worktree, cx)
                    .debug_selector(|| "draft-mode-local".to_owned())
                    .on_click(
                        cx.listener(|this, _, _, cx| this.set_mode(SessionMode::Checkout, cx)),
                    )
                    .into_any_element(),
            );
            controls.push(
                chip("draft-mode-worktree", "Worktree", worktree, cx)
                    .debug_selector(|| "draft-mode-worktree".to_owned())
                    .on_click(
                        cx.listener(|this, _, _, cx| this.set_mode(SessionMode::Worktree, cx)),
                    )
                    .into_any_element(),
            );
        }
        if worktree {
            controls.push(
                div()
                    .w(px(150.))
                    .child(self.base.clone())
                    .into_any_element(),
            );
        }
        let model_label = self.picker.read(cx).label();
        controls.push(
            menu_chip("draft-model-picker", model_label, cx)
                .debug_selector(|| "draft-model-picker".to_owned())
                .on_click(cx.listener(|this, _, _, cx| this.toggle_panel(Panel::Model, cx)))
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
        div()
            .relative()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .child(
                // The empty transcript.
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(t.muted)
                    .child(
                        "Start a new session. The session is made when you send the first prompt.",
                    ),
            )
            .child(
                div().flex_none().w_full().px_4().pb_3().child(
                    column()
                        .flex()
                        .flex_col()
                        .children(
                            self.error.clone().map(|e| {
                                div().pb_2().text_size(px(12.)).text_color(t.error).child(e)
                            }),
                        )
                        .children(
                            self.notice.clone().map(|n| {
                                div().pb_2().text_size(px(12.)).text_color(t.muted).child(n)
                            }),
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
                                    .on_click(
                                        cx.listener(|this, _, _, cx| this.make_first_commit(cx)),
                                    ),
                                ),
                            )
                        })
                        .children(self.render_panel(cx))
                        .child(prompt_card(&self.input, controls, action, cx)),
                ),
            )
    }
}

#[cfg(test)]
impl DraftPane {
    pub(crate) fn test_send(&mut self, text: &str, cx: &mut Context<Self>) {
        self.send(text.to_owned(), cx);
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
