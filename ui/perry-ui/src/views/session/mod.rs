//! The session view: header, message list, prompt box and extension UI dialogs.

use crate::model::dialog::{self, DialogKind, UiDialog};
use crate::model::prompt;
use crate::model::selection::{copy_text, selection_survives};
use crate::model::transcript::{MarkdownCache, Row, Transcript, diff, format_duration};
use crate::theme::theme;
use crate::views::modal::modal_with_footer;
use crate::views::model_picker::{ModelPicker, ModelPickerEvent};
use crate::views::store_model::{ModelEvent, SessionHold, StoreModel};
use crate::widgets::input::focus_input;
use crate::widgets::{
    Changed, Kind, Nav, PastedFiles, PastedImages, SelectionModel, Submitted, TextInput, button,
    icon,
};
use gpui::{
    AnyElement, App, ClipboardItem, Context, Entity, EventEmitter, FocusHandle, FollowMode,
    IntoElement, ListAlignment, ListState, Render, SharedString, Subscription, Task, Window,
    actions, div, list, prelude::*, px,
};
use perry_client_core::{SessionKey, SessionView};
use perry_protocol::{PromptBehavior, SessionStatus};
use std::collections::HashSet;

pub(crate) mod attachments;
pub(crate) mod details;
mod find;
mod fork;
mod history;
mod parity;
mod parity_view;
mod prompt_box;
mod side_chat;
mod transcript;
mod workspace_message;

pub use find::OpenFind;
pub(crate) use prompt_box::{LinkChip, link_button, link_chips};
pub use prompt_box::{chip, menu_chip, prompt_card, send_button, stop_button};
#[cfg(test)]
pub(crate) use transcript::USER_ACTIONS_GAP;
pub use transcript::column;

/// The prompt field grows to this height, then it scrolls.
pub const PROMPT_MAX_HEIGHT: f32 = 208.;

actions!(perry_session, [CopySelection]);

/// The usage text of the session strip: "$0.0123 · 1.8k in · 550 out".
pub(crate) fn usage_label(tokens_in: u64, tokens_out: u64, cost: f64) -> String {
    use crate::model::stats::{cost_label, tokens_label};
    format!(
        "{} · {} in · {} out",
        cost_label(cost),
        tokens_label(tokens_in),
        tokens_label(tokens_out)
    )
}

/// What the pane asks of the window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PaneEvent {
    Rename(SessionKey),
    /// The "Open in main view" button of a panel pane (a delegate or side chat tab).
    OpenInMain(SessionKey),
    /// The "Open" button of a `delegate` row: show the delegate in a panel tab.
    OpenDelegate(SessionKey),
    /// A link chip of a `perry-thread-links` row (WI-076): open that thread. A top-level thread
    /// opens in the main view, a child in a panel tab.
    OpenThread(SessionKey, perry_protocol::SessionTrigger),
    /// The `/side` action: start a side chat of this session.
    StartSideChat(SessionKey),
    /// "Fork from here" (`edit: false`) or "Edit and resend" (`edit: true`) on a user message.
    Fork {
        key: SessionKey,
        entry_id: String,
        edit: bool,
    },
}

impl EventEmitter<PaneEvent> for SessionPane {}

struct ActiveDialog {
    dialog: UiDialog,
    input: Option<Entity<TextInput>>,
    error: Option<String>,
    answering: bool,
}

pub struct SessionPane {
    key: SessionKey,
    model: Entity<StoreModel>,
    transcript: Transcript,
    md_cache: MarkdownCache,
    list_state: ListState,
    selection: Entity<SelectionModel>,
    input: Entity<TextInput>,
    /// The model and the thinking level of the live session (design-v3 section 3).
    picker: Entity<ModelPicker>,
    /// The picker panel is open above the prompt box.
    model_panel: bool,
    /// The thread link popover and the focus handle of the popovers (WI-075).
    popovers: prompt_box::Popovers,
    /// A model call runs. A choice that comes during it waits (the last choice wins).
    model_busy: bool,
    model_again: bool,
    focus: FocusHandle,
    behavior: PromptBehavior,
    sending: bool,
    error: Option<String>,
    /// A note that is not an error (for example after a restore from the base tip).
    notice: Option<String>,
    expanded: HashSet<String>,
    /// The list of runners of the workspace was asked for (the OS icon of a `run_on` row).
    runners_requested: bool,
    /// The copy button that shows a check mark now.
    copied: Option<SharedString>,
    /// Repaints once a second while the agent runs (the "Working for" timer).
    ticker: Option<Task<()>>,
    ui: Option<ActiveDialog>,
    /// The command menu, the toasts, the stats and the other pi parity state.
    parity: parity::ParityUi,
    /// The prompts of the session with their senders (`GET /sessions/{s}/prompts`).
    prompts: Vec<perry_protocol::rest::SessionPromptItem>,
    /// The number of user messages for which the prompts were last answered. A change asks
    /// again. A failed request leaves it as it was, so the next refresh tries again.
    prompts_asked_for: Option<usize>,
    /// The number of user messages for which the pane asked for entry ids (WI-064).
    ids_asked_for: Option<usize>,
    /// The row whose action row a tap pinned (WI-064). A touch screen has no hover.
    active_row: Option<usize>,
    /// A row handled the click that is now bubbling, so the list must not clear `active_row`.
    row_tapped: bool,
    /// The number of the newest request. An answer of an older request is dropped.
    prompts_request: u64,
    /// The user message count of the request that runs now, if any.
    prompts_inflight: Option<usize>,
    /// The sender name of the user rows, by row index. Only sure matches are here.
    row_senders: std::collections::HashMap<usize, String>,
    /// The files of the user rows, by row index (from the prompts, WI-071). Only sure matches.
    row_files: std::collections::HashMap<usize, Vec<perry_protocol::rest::AttachmentInfo>>,
    /// A read-only pane shows the live transcript only: no header, no prompt box and no dialog.
    /// The delegate tab uses it.
    read_only: bool,
    /// The pane shows in a panel tab (a delegate or a side chat). It has no header and it has
    /// the bottom bar with "Open in main view". A side chat tab keeps its prompt box.
    in_panel: bool,
    /// The images of the prompt box and the large view (WI-062).
    attach: attachments::AttachUi,
    /// The find bar (WI-076).
    find: find::FindState,
    _subscriptions: Vec<Subscription>,
    /// Stops the live updates of the session when the last view of it goes away. It is the
    /// last field, so the store closes the session after the pane has dropped the rest.
    _hold: SessionHold,
}

impl SessionPane {
    pub fn new(
        key: SessionKey,
        model: Entity<StoreModel>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::with_mode(key, model, false, false, window, cx)
    }

    /// A pane for a side chat tab: no header, the prompt box and the bottom bar.
    pub fn new_side_chat(
        key: SessionKey,
        model: Entity<StoreModel>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::with_mode(key, model, false, true, window, cx)
    }

    /// A pane for the delegate tab: the live transcript, with no prompt box.
    pub fn new_read_only(
        key: SessionKey,
        model: Entity<StoreModel>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::with_mode(key, model, true, true, window, cx)
    }

    fn with_mode(
        key: SessionKey,
        model: Entity<StoreModel>,
        read_only: bool,
        in_panel: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let list_state = ListState::new(0, ListAlignment::Top, px(600.));
        list_state.set_follow_mode(FollowMode::Tail);
        // The user scrolls to the top: load the next older page of the history (WI-137).
        let weak = cx.weak_entity();
        list_state.set_scroll_handler(move |event, _, app| {
            if event.visible_range.start < history::TOP_ROWS {
                let _ = weak.update(app, |this, cx| this.load_older(cx));
            }
        });
        let input = cx.new(|cx| {
            TextInput::multiline(
                "Message the agent. Enter sends. Shift+Enter adds a line.",
                2,
                cx,
            )
            .with_growth(PROMPT_MAX_HEIGHT, true)
        });
        let selection = cx.new(|_| SelectionModel::default());
        let target = model
            .read(cx)
            .snapshot
            .any_session(key)
            .map(|s| (key.server, s.workspace_id));
        let store = model.read(cx).store.clone();
        let picker = cx.new(|cx| ModelPicker::new(store, target, false, cx));
        let mut subs = vec![
            cx.subscribe_in(
                &picker,
                window,
                |this, _, event: &ModelPickerEvent, window, cx| match event {
                    ModelPickerEvent::Changed => this.apply_model(cx),
                    ModelPickerEvent::Closed => {
                        this.close_prompt_popovers(true, window, cx);
                    }
                },
            ),
            cx.observe(&picker, |this, _, cx| {
                // The list of models can come now: an image may have to go as a file.
                if !this.read_only {
                    this.reclassify_images(cx);
                }
                cx.notify();
            }),
            cx.subscribe_in(&input, window, |this, _, event: &Submitted, window, cx| {
                this.send(event.0.clone(), window, cx);
            }),
            cx.subscribe(&input, |this, _, event: &Changed, cx| {
                this.on_input_changed(event, cx)
            }),
            cx.subscribe_in(&input, window, |this, _, event: &Nav, window, cx| {
                this.on_nav(event, window, cx)
            }),
            cx.subscribe(&input, |this, _, event: &PastedImages, cx| {
                if !this.read_only {
                    this.on_pasted_images(&event.0, cx);
                }
            }),
            cx.subscribe(&input, |this, _, event: &PastedFiles, cx| {
                if !this.read_only {
                    this.on_pasted_files(event.0.clone(), cx);
                }
            }),
            cx.subscribe_in(
                &model,
                window,
                move |this, _, event: &ModelEvent, window, cx| match event {
                    ModelEvent::Session(k) if *k == this.key => {
                        this.refresh(cx);
                        if !this.read_only {
                            this.reclassify_images(cx);
                        }
                        this.apply_editor_request(window, cx);
                    }
                    ModelEvent::UiRequests(k) if *k == this.key && !this.read_only => {
                        this.sync_dialog(window, cx)
                    }
                    ModelEvent::Lists => {
                        // The model of the session can have changed.
                        if !this.read_only {
                            this.reclassify_images(cx);
                        }
                        cx.notify()
                    }
                    _ => {}
                },
            ),
        ];
        subs.push(cx.observe(&selection, |_, _, cx| cx.notify()));
        let (popovers, popover_subs) = prompt_box::Popovers::new(&model, window, cx);
        subs.extend(popover_subs);
        let find = find::FindState::new(cx);
        subs.extend(find::subscribe(&find.input, window, cx));
        let mut pane = Self {
            key,
            model: model.clone(),
            transcript: Transcript::default(),
            md_cache: MarkdownCache::default(),
            list_state,
            selection,
            input,
            picker,
            model_panel: false,
            popovers,
            model_busy: false,
            model_again: false,
            focus: cx.focus_handle(),
            behavior: PromptBehavior::Prompt,
            sending: false,
            error: None,
            notice: None,
            expanded: HashSet::new(),
            runners_requested: false,
            copied: None,
            ticker: None,
            ui: None,
            parity: Default::default(),
            prompts: Vec::new(),
            prompts_asked_for: None,
            ids_asked_for: None,
            active_row: None,
            row_tapped: false,
            prompts_request: 0,
            prompts_inflight: None,
            row_senders: Default::default(),
            row_files: Default::default(),
            read_only,
            in_panel,
            attach: Default::default(),
            find,
            _subscriptions: subs,
            _hold: model.read(cx).hold_session(key),
        };
        // Open the session: the view shows the cached entries and the actor syncs it.
        let store = model.read(cx).store.clone();
        let model_for_task = model.clone();
        cx.spawn(async move |this, cx| {
            let result = store.open_session(key).await;
            // The pane can be gone before this task runs. Its hold has sent `Close` already, so
            // close the session again if no other view holds it.
            let held = model_for_task.read_with(cx, |m, _| m.is_held(key));
            if !held {
                store.close_session(key);
                return;
            }
            if let Err(e) = result {
                let _ = this.update(cx, |this, cx| {
                    this.error = Some(format!("Cannot open the session: {e}"));
                    cx.notify();
                });
                return;
            }
            // The stats of the last turn. They load after the view exists: the open call
            // replaces a view that the store does not know yet, and that would drop stats that
            // came earlier. A session with no live pi has none, and the strip keeps the totals
            // of the session list.
            if !read_only && let Err(e) = store.refresh_stats(key).await {
                tracing::debug!("cannot read the stats of the session: {e}");
            }
        })
        .detach();
        // Read the old notices before the first refresh, so they do not show again.
        pane.init_parity(cx);
        pane.refresh(cx);
        if !read_only {
            pane.load_block_images(cx);
            // The list of models tells if the model can see images (a note on the chips).
            pane.picker.update(cx, |p, cx| p.ensure_loaded(cx));
            pane.sync_dialog(window, cx);
            focus_input(&pane.input, window, cx);
        }
        pane
    }

    /// Put text back into the prompt box and show an error. The draft calls this when the
    /// session was made but the first prompt failed.
    pub fn restore_prompt(
        &mut self,
        text: &str,
        error: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.input.update(cx, |i, cx| i.set_text(text, window, cx));
        self.error = error.map(str::to_owned);
        focus_input(&self.input, window, cx);
        cx.notify();
    }

    /// The rows that the list shows now.
    pub fn transcript(&self) -> &Transcript {
        &self.transcript
    }

    /// The text in the prompt box.
    pub fn prompt_text(&self, cx: &App) -> String {
        self.input.read(cx).text().to_owned()
    }

    #[cfg(test)]
    pub(crate) fn test_set_text(
        &mut self,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.input.update(cx, |i, cx| i.set_text(text, window, cx));
    }

    #[cfg(test)]
    pub(crate) fn test_send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.prompt_text(cx);
        self.send(text, window, cx);
    }

    #[cfg(test)]
    pub(crate) fn test_popover_focus(&self, window: &Window, cx: &App) -> bool {
        self.popovers.focus.contains_focused(window, cx)
    }

    #[cfg(test)]
    pub(crate) fn test_link_picker(
        &self,
        cx: &App,
    ) -> Entity<crate::views::thread_picker::ThreadPicker> {
        let _ = cx;
        self.popovers.links.clone()
    }

    #[cfg(test)]
    pub(crate) fn test_link_chip_labels(&self, cx: &gpui::App) -> Vec<String> {
        self.link_chip_items(cx)
            .into_iter()
            .map(|c| c.label)
            .collect()
    }

    #[cfg(test)]
    pub(crate) fn test_key(&self) -> SessionKey {
        self.key
    }

    #[cfg(test)]
    pub(crate) fn test_prompt_text(&self, cx: &App) -> String {
        self.prompt_text(cx)
    }

    #[cfg(test)]
    pub(crate) fn test_error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    #[cfg(test)]
    pub(crate) fn test_notice(&self) -> Option<&str> {
        self.notice.as_deref()
    }

    #[cfg(test)]
    pub(crate) fn test_expanded(&self, id: &str) -> bool {
        self.expanded.contains(id)
    }

    #[cfg(test)]
    pub(crate) fn selection_model(&self) -> Entity<SelectionModel> {
        self.selection.clone()
    }

    #[cfg(test)]
    pub(crate) fn copy_for_test(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.copy_selection(&CopySelection, window, cx);
    }

    #[cfg(test)]
    /// The dialog that shows now: its title, and for an input the state of the input:
    /// `Some(masked)`.
    pub(crate) fn test_dialog(&self, cx: &App) -> Option<(String, Option<bool>)> {
        let a = self.ui.as_ref()?;
        let masked = a.input.as_ref().map(|i| i.read(cx).is_masked());
        Some((a.dialog.title.clone(), masked))
    }

    /// The text of the dialog input.
    #[cfg(test)]
    pub(crate) fn test_dialog_text(&self, cx: &App) -> Option<String> {
        let input = self.ui.as_ref()?.input.as_ref()?;
        Some(input.read(cx).text().to_owned())
    }

    #[cfg(test)]
    pub(crate) fn test_dialog_type(
        &mut self,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(input) = self.ui.as_ref().and_then(|a| a.input.clone()) {
            input.update(cx, |i, cx| i.set_text(text, window, cx));
        }
    }

    #[cfg(test)]
    pub(crate) fn test_running(&self, cx: &App) -> bool {
        self.running(cx)
    }

    #[cfg(test)]
    pub(crate) fn test_focus_input(&self, window: &mut Window, cx: &mut App) {
        focus_input(&self.input, window, cx);
    }

    #[cfg(test)]
    pub(crate) fn focus_for_test(&self, window: &Window, cx: &App) -> (bool, bool) {
        (
            self.focus.is_focused(window),
            self.input.read(cx).focus_handle.is_focused(window),
        )
    }

    pub fn key(&self) -> SessionKey {
        self.key
    }

    fn view(&self, cx: &App) -> Option<SessionView> {
        self.model.read(cx).store.session_view(self.key)
    }

    fn running(&self, cx: &App) -> bool {
        self.model
            .read(cx)
            .snapshot
            .any_session(self.key)
            .is_some_and(|s| matches!(s.status, SessionStatus::Running | SessionStatus::WaitingUi))
            || self.view(cx).is_some_and(|v| v.running)
    }

    /// Build the rows again and tell the list what changed.
    fn refresh(&mut self, cx: &mut Context<Self>) {
        let Some(view) = self.view(cx) else {
            return;
        };
        let new = Transcript::build_with(&view, &mut self.md_cache);
        let d = diff(&self.transcript.rows, &new.rows);
        if !d.is_empty() {
            // The index of a pinned row is wrong after rows before it change, or after rows
            // move it. A change of the row itself (a streamed reply) keeps the pin.
            let removed = d.removed;
            let inserted = d.inserted;
            if self
                .active_row
                .is_some_and(|ix| d.start < ix || (d.start == ix && removed != inserted))
            {
                self.active_row = None;
            }
            let top = self.list_state.logical_scroll_top();
            self.list_state
                .splice(d.start..d.start + d.removed, d.inserted);
            // Older rows came in before the rows that the user reads (WI-137). The list keeps
            // the position when the rows before it change. It cannot when the row at the top
            // is one of the replaced rows (a turn that the new page continues). Show the last
            // new row, where that content is now.
            if d.start == 0
                && d.inserted > d.removed
                && top.item_ix < d.removed
                && !self.list_state.is_following_tail()
            {
                self.list_state.scroll_to(gpui::ListOffset {
                    item_ix: d.inserted - 1,
                    offset_in_item: px(0.),
                });
            }
        }
        // Block numbers can move when the markdown of a streamed message changes. Keep the
        // selection only if the text under it is the same, or only grew at the end.
        let sel = self.selection.read(cx).selection;
        if let Some(sel) = sel
            && !selection_survives(&self.transcript.blocks, &new.blocks, &sel)
        {
            self.selection.update(cx, |m, _| {
                m.selection = None;
                m.dragging = false;
            });
        }
        self.transcript = new;
        self.refresh_find(false, cx);
        self.sync_senders(cx);
        self.sync_entry_ids(cx);
        self.sync_ticker(cx);
        self.sync_parity(cx);
        cx.notify();
    }

    /// Match the prompts to the user rows. Ask the server for the prompts again when the number
    /// of user messages changed (the first load, or a new prompt).
    fn sync_senders(&mut self, cx: &mut Context<Self>) {
        let users: Vec<usize> = self
            .transcript
            .rows
            .iter()
            .enumerate()
            .filter(|(_, r)| matches!(r, Row::User { .. }))
            .map(|(i, _)| i)
            .collect();
        let texts: Vec<&str> = users
            .iter()
            .filter_map(|i| match &self.transcript.rows[*i] {
                Row::User { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        let matched = crate::model::senders::match_senders(&texts, &self.prompts);
        self.row_senders = users
            .iter()
            .zip(matched)
            .filter_map(|(row, m)| {
                let name = self.prompts.get(m?)?.display_name.clone()?;
                Some((*row, name))
            })
            .collect();
        self.row_files = users
            .iter()
            .zip(crate::model::senders::match_senders(&texts, &self.prompts))
            .filter_map(|(row, m)| {
                let files = &self.prompts.get(m?)?.attachments;
                (!files.is_empty()).then(|| (*row, files.clone()))
            })
            .collect();
        self.refresh_find(false, cx);
        let count = users.len();
        if self.prompts_asked_for == Some(count)
            || self.prompts_inflight == Some(count)
            || count == 0
        {
            return;
        }
        self.prompts_inflight = Some(count);
        // One request at a time for one count. A new count starts a new request, and the older
        // answer is dropped when it comes late.
        self.prompts_request += 1;
        let request = self.prompts_request;
        let store = self.model.read(cx).store.clone();
        let key = self.key;
        cx.spawn(async move |this, cx| {
            match store.session_prompts(key.server, key.id).await {
                Ok(prompts) => {
                    let _ = this.update(cx, |this, cx| {
                        if this.prompts_request != request {
                            return;
                        }
                        this.prompts = prompts;
                        this.prompts_asked_for = Some(count);
                        this.prompts_inflight = None;
                        this.sync_senders(cx);
                        cx.notify();
                    });
                }
                Err(e) => {
                    tracing::debug!("cannot read the prompts of the session: {e}");
                    // The next refresh tries again.
                    let _ = this.update(cx, |this, _| {
                        if this.prompts_request == request {
                            this.prompts_inflight = None;
                        }
                    });
                }
            }
        })
        .detach();
    }

    #[cfg(test)]
    pub(crate) fn test_row_senders(&self) -> Vec<(usize, String)> {
        let mut v: Vec<_> = self.row_senders.clone().into_iter().collect();
        v.sort();
        v
    }

    /// Drop the text of the dialog input (a password must not stay when the dialog goes).
    fn wipe_dialog_input(&mut self, cx: &mut Context<Self>) {
        if let Some(input) = self.ui.as_ref().and_then(|a| a.input.as_ref()) {
            input.update(cx, |i, cx| i.wipe(cx));
        }
    }

    fn sync_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let requests = self.model.read(cx).store.ui_requests(self.key);
        let current = dialog::current(&requests);
        match (&self.ui, current) {
            (Some(a), Some(d)) if a.dialog.id == d.id => {}
            (_, Some(d)) => {
                self.wipe_dialog_input(cx);
                let input = match &d.kind {
                    DialogKind::Input {
                        placeholder,
                        password,
                        ..
                    } => {
                        let password = *password;
                        Some(cx.new(|cx| {
                            let mut input = TextInput::single_line(placeholder, cx);
                            if password {
                                input.set_masked(true, cx);
                            }
                            input
                        }))
                    }
                    DialogKind::Editor { prefill } => {
                        let input = cx.new(|cx| TextInput::multiline("", 8, cx));
                        let prefill = prefill.clone();
                        input.update(cx, |i, cx| i.set_text(&prefill, window, cx));
                        Some(input)
                    }
                    _ => None,
                };
                if let Some(i) = &input {
                    focus_input(i, window, cx);
                }
                self.ui = Some(ActiveDialog {
                    dialog: d,
                    input,
                    error: None,
                    answering: false,
                });
            }
            (_, None) => {
                self.wipe_dialog_input(cx);
                self.ui = None;
            }
        }
        cx.notify();
    }

    fn send(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        self.send_with(text, None, window, cx);
    }

    /// Send a prompt. `steer` is `Some` for Alt+Enter: while the agent runs, the prompt steers.
    fn send_prompt(
        &mut self,
        text: String,
        steer: Option<PromptBehavior>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let has_files = !self.attach.items.is_empty();
        // The model can change after the images were added: check it again at the send.
        if self.reclassify_images(cx) {
            if self.error.is_none() {
                self.error = Some(
                    "The model cannot see images. They go as files now. Send again when they \
                     are uploaded."
                        .to_owned(),
                );
            }
            cx.notify();
            return;
        }
        if self.attach.items.uploading() {
            self.error = Some("A file is still uploading. Send again when it is done.".to_owned());
            cx.notify();
            return;
        }
        if let Some(e) = self.attach.items.upload_error() {
            self.error = Some(format!("{e} Remove the file, or add it again."));
            cx.notify();
            return;
        }
        if self.sending || !(prompt::can_send(&text) || has_files) {
            return;
        }
        self.sending = true;
        self.error = None;
        let running = self.running(cx);
        let behavior = match steer {
            Some(b) if running => b,
            _ => prompt::normalize(self.behavior, running),
        };
        let store = self.model.read(cx).store.clone();
        let key = self.key;
        // The files that this send takes. A new file that the user adds during the request
        // stays for the next prompt.
        let sent_ids = self.attach.items.sendable_ids();
        let images = self.attach.items.to_inputs();
        let files = self.attach.items.file_ids();
        cx.spawn_in(window, async move |this, cx| {
            let result = store
                .send_prompt_with_pending_extras(key, &text, behavior, images, files)
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.sending = false;
                match result {
                    Ok(()) => {
                        this.attach.items.remove_all(&sent_ids);
                        this.attach.sync_previews();
                        let input = this.input.clone();
                        // Keep a new draft that the user typed while the request ran.
                        if input.read(cx).text() == text {
                            input.update(cx, |i, cx| i.set_text("", window, cx));
                        }
                        // Follow the new messages after the user sends.
                        this.list_state.set_follow_mode(FollowMode::Tail);
                    }
                    // Keep the text. The user decides about a second try.
                    Err(e) => this.error = Some(prompt::send_failure(&e)),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Send the choice of the picker to the server: the model call of the session.
    fn apply_model(&mut self, cx: &mut Context<Self>) {
        if self.model_busy {
            self.model_again = true;
            return;
        }
        let Some(choice) = self.picker.read(cx).choice() else {
            return;
        };
        self.model_busy = true;
        self.error = None;
        let store = self.model.read(cx).store.clone();
        let key = self.key;
        cx.spawn(async move |this, cx| {
            let result = store
                .set_model(key, &choice.provider, &choice.id, choice.thinking)
                .await;
            let _ = this.update(cx, |this, cx| {
                this.model_busy = false;
                if let Err(e) = result {
                    this.error = Some(format!("Cannot set the model: {e}"));
                    cx.notify();
                }
                // The user chose again while the call ran. Send the newest choice.
                if std::mem::take(&mut this.model_again) {
                    this.apply_model(cx);
                }
            });
        })
        .detach();
    }

    fn abort(&mut self, cx: &mut Context<Self>) {
        let store = self.model.read(cx).store.clone();
        let key = self.key;
        cx.spawn(async move |this, cx| {
            if let Err(e) = store.abort_session(key).await {
                let _ = this.update(cx, |this, cx| {
                    this.error = Some(format!("Abort failed: {e}"));
                    cx.notify();
                });
            }
        })
        .detach();
    }

    /// The "Continue" button: continue the turn that a restart stopped.
    pub(crate) fn continue_turn(&mut self, cx: &mut Context<Self>) {
        let store = self.model.read(cx).store.clone();
        let key = self.key;
        cx.spawn(async move |this, cx| {
            if let Err(e) = store.continue_session(key).await {
                let _ = this.update(cx, |this, cx| {
                    this.error = Some(format!("Cannot continue the session: {e}"));
                    cx.notify();
                });
            }
        })
        .detach();
    }

    /// The bar for a turn that a restart stopped. The text names the state. The button shows
    /// when the server does not continue the turn by itself (the setting is off, or the turn
    /// stopped again in the first 60 seconds).
    fn render_interruption(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let t = theme(cx).clone();
        let session = self
            .model
            .read(cx)
            .snapshot
            .any_session(self.key)
            .cloned()?;
        let interruption = session.interruption.as_ref()?;
        if session.status != SessionStatus::Stopped {
            return None;
        }
        let (title, detail) = interruption_text(interruption);
        let manual = interruption.continue_state != perry_protocol::ContinueState::Pending;
        Some(
            div()
                .debug_selector(|| "interruption-bar".to_owned())
                .flex_none()
                .w_full()
                .px_4()
                .py_1()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .text_size(px(12.))
                .text_color(t.warn)
                .child(title)
                .child(div().text_color(t.muted).child(detail))
                .when(manual && !self.read_only && !self.is_viewer(cx), |d| {
                    d.child(
                        div().ml_auto().child(
                            button("continue-turn", "Continue", Kind::Primary, cx)
                                .debug_selector(|| "continue-turn".to_owned())
                                .on_click(cx.listener(|this, _, _, cx| this.continue_turn(cx))),
                        ),
                    )
                })
                .into_any_element(),
        )
    }

    /// Archive the session. An archive is final (WI-071), so there is no restore.
    pub(crate) fn archive(&mut self, cx: &mut Context<Self>) {
        let store = self.model.read(cx).store.clone();
        let key = self.key;
        cx.spawn(async move |this, cx| {
            let result = store.archive_session(key, true).await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(_) => this.error = None,
                    Err(e) => this.error = Some(format!("Cannot archive the session: {e}")),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Cancel the request dialog of the agent (`Escape`). Returns `true` if one was open.
    pub(crate) fn dismiss_dialog(&mut self, cx: &mut Context<Self>) -> bool {
        if self.ui.is_none() {
            return self.close_popovers(cx);
        }
        self.answer(dialog::cancelled(), cx);
        true
    }

    fn answer(&mut self, response: perry_protocol::rest::UiResponse, cx: &mut Context<Self>) {
        let Some(active) = self.ui.as_mut() else {
            return;
        };
        if active.answering {
            return;
        }
        active.answering = true;
        active.error = None;
        // A password leaves the dialog now, for a value and for a cancel. The request is the
        // only place that holds it. After a failure the dialog gets a new empty input.
        let password = matches!(active.dialog.kind, DialogKind::Input { password: true, .. });
        if password && let Some(input) = active.input.take() {
            input.update(cx, |i, cx| i.wipe(cx));
        }
        let id = active.dialog.id.clone();
        let store = self.model.read(cx).store.clone();
        let key = self.key;
        cx.spawn(async move |this, cx| {
            let result = store.answer_ui_request(key, &id, response).await;
            let _ = this.update(cx, |this, cx| {
                if let Some(a) = this.ui.as_mut()
                    && a.dialog.id == id
                {
                    a.answering = false;
                    // On success the store removes the request. The event closes the dialog.
                    if let Err(e) = result {
                        if password {
                            // The text of the error can come from the server. A fixed text
                            // cannot show the password again.
                            a.error = Some(
                                "The answer was not sent. Enter the passphrase again.".to_owned(),
                            );
                            let placeholder = match &a.dialog.kind {
                                DialogKind::Input { placeholder, .. } => placeholder.clone(),
                                _ => String::new(),
                            };
                            a.input = Some(cx.new(|cx| {
                                let mut input = TextInput::single_line(&placeholder, cx);
                                input.set_masked(true, cx);
                                input
                            }));
                        } else {
                            a.error = Some(format!("The answer was not sent: {e}"));
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn copy_selection(&mut self, _: &CopySelection, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(sel) = self.selection.read(cx).selection
            && !sel.is_empty()
        {
            let text = copy_text(&sel, &self.transcript.blocks);
            if !text.is_empty() {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
            }
        }
    }

    // ---- rendering ----

    /// The bar under the transcript of a delegate or side chat tab: the model, the status and a button that
    /// opens the delegate in the main view.
    fn render_delegate_bar(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = theme(cx).clone();
        let key = self.key;
        let session = self.model.read(cx).snapshot.any_session(key).cloned();
        let model = self.model.read(cx).snapshot.model_label(key);
        let (dot, status) = match session.as_ref().map(|s| s.status) {
            Some(SessionStatus::Running | SessionStatus::WaitingUi) => (t.warn, "running"),
            Some(SessionStatus::Error) => (t.error, "error"),
            Some(SessionStatus::Idle) => (t.ok, "idle"),
            Some(SessionStatus::Stopped) => (t.muted, "stopped"),
            None => (t.muted, "unknown"),
        };
        let merge_button = self.render_merge_button(cx);
        let has_merge_button = merge_button.is_some();
        div()
            .debug_selector(|| "delegate-bar".to_owned())
            .flex_none()
            .h(px(36.))
            .px_3()
            .flex()
            .flex_row()
            .items_center()
            .gap_3()
            .border_t_1()
            .border_color(t.border)
            .text_size(px(12.))
            .text_color(t.muted)
            .child(
                div()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .child(model),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .child(div().size(px(8.)).rounded_full().bg(dot))
                    .child(status),
            )
            .children(merge_button.map(|b| div().ml_auto().child(b)))
            .child(
                div()
                    .debug_selector(|| "delegate-open-main".to_owned())
                    .id("delegate-open-main")
                    .when(!has_merge_button, |d| d.ml_auto())
                    .flex_none()
                    .px_2()
                    .h(px(24.))
                    .flex()
                    .items_center()
                    .rounded_md()
                    .cursor_pointer()
                    .text_color(t.secondary)
                    .hover(|d| d.bg(t.hover))
                    .child("Open in main view")
                    .on_click(cx.listener(move |_, _, _, cx| cx.emit(PaneEvent::OpenInMain(key)))),
            )
            .into_any_element()
    }

    /// "Working for 12s" at the end of the transcript while the agent runs.
    fn render_working(&self, cx: &App) -> Option<AnyElement> {
        if !self.transcript.running {
            return None;
        }
        let t = theme(cx);
        let text = match self.transcript.working_since {
            Some(since) => {
                let now = crate::host::now_ms(cx);
                format!("Working for {}", format_duration(now - since))
            }
            None => "Working".to_owned(),
        };
        Some(
            div()
                .flex_none()
                .w_full()
                .px_4()
                .child(
                    column()
                        .py_1()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .text_size(px(12.))
                        .text_color(t.muted)
                        .child(icon("clock", t.muted))
                        .child(text),
                )
                .into_any_element(),
        )
    }

    /// Keep one task that repaints every second while the agent runs.
    fn sync_ticker(&mut self, cx: &mut Context<Self>) {
        if !self.transcript.running {
            self.ticker = None;
            return;
        }
        if self.ticker.is_some() {
            return;
        }
        self.ticker = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_secs(1))
                    .await;
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
        }));
    }

    fn render_ui_dialog(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let active = self.ui.as_ref()?;
        let t = theme(cx).clone();
        let d = &active.dialog;
        let title = if d.title.is_empty() {
            "The agent asks".to_owned()
        } else {
            d.title.clone()
        };
        let mut body = div().flex().flex_col().gap_3();
        let mut actions = div().flex().flex_row().gap_2().justify_end();
        let busy = active.answering;
        match &d.kind {
            DialogKind::Confirm { message } => {
                body = body.child(div().child(message.clone()));
                actions = actions
                    .child(button("ui-no", "No", Kind::Plain, cx).on_click(
                        cx.listener(|this, _, _, cx| this.answer(dialog::confirmed(false), cx)),
                    ))
                    .child(button("ui-yes", "Yes", Kind::Primary, cx).on_click(
                        cx.listener(|this, _, _, cx| this.answer(dialog::confirmed(true), cx)),
                    ));
            }
            DialogKind::Select { options } => {
                for (i, option) in options.iter().enumerate() {
                    let value = option.clone();
                    body = body.child(
                        button(("ui-opt", i), option.clone(), Kind::Plain, cx).on_click(
                            cx.listener(move |this, _, _, cx| {
                                this.answer(dialog::value(value.clone()), cx)
                            }),
                        ),
                    );
                }
            }
            DialogKind::Input { .. } | DialogKind::Editor { .. } => {
                if let DialogKind::Input { message, .. } = &d.kind
                    && !message.is_empty()
                {
                    body = body.child(div().child(message.clone()));
                }
                if let Some(input) = &active.input {
                    body = body.child(input.clone());
                    let input = input.clone();
                    actions = actions.child(
                        button("ui-send", "Send", Kind::Primary, cx)
                            .debug_selector(|| "ui-send".to_owned())
                            .on_click(cx.listener(move |this, _, window, cx| {
                                let text = input.read(cx).text().to_owned();
                                // A password leaves the input before the request runs. The
                                // request is the only place that holds it.
                                if matches!(
                                    this.ui.as_ref().map(|a| &a.dialog.kind),
                                    Some(DialogKind::Input { password: true, .. })
                                ) {
                                    input.update(cx, |i, cx| i.set_text("", window, cx));
                                }
                                this.answer(dialog::value(text), cx)
                            })),
                    );
                }
            }
        }
        actions = actions.child(
            button("ui-cancel", "Cancel", Kind::Danger, cx)
                .debug_selector(|| "ui-cancel".to_owned())
                .on_click(cx.listener(|this, _, _, cx| this.answer(dialog::cancelled(), cx))),
        );
        if let Some(e) = &active.error {
            body = body.child(
                div()
                    .text_color(t.error)
                    .text_size(px(12.))
                    .child(e.clone()),
            );
        }
        if busy {
            body = body.child(
                div()
                    .text_color(t.muted)
                    .text_size(px(12.))
                    .child("Sending…"),
            );
        }
        Some(modal_with_footer(&title, body, actions, cx))
    }
}

/// The title and the note of the interruption bar.
pub(crate) fn interruption_text(
    interruption: &perry_protocol::SessionInterruption,
) -> (&'static str, &'static str) {
    use perry_protocol::{ContinueState, InterruptReason};
    let title = match interruption.reason {
        InterruptReason::ProcessExit => "Stopped: the agent process exited",
        InterruptReason::Restart | InterruptReason::UnknownSession => "Stopped by a restart",
    };
    let detail = match interruption.continue_state {
        ContinueState::Pending => "Perry continues the turn when the workspace container is ready.",
        ContinueState::Manual => "Perry did not continue the turn by itself.",
        ContinueState::Sent => "The continue did not reach the agent.",
    };
    (title, detail)
}

impl Render for SessionPane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx).clone();
        let running = self.running(cx);
        let root = div()
            .relative()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            // The find key works in the whole pane, also with the focus in the prompt box.
            .key_context("SessionRoot")
            .on_action(
                cx.listener(|this, _: &find::OpenFind, window, cx| this.open_find(window, cx)),
            );
        // A drop of files on the pane attaches images. The web has no paths: gpui_web gives a
        // drop as a paste instead.
        #[cfg(not(target_family = "wasm"))]
        let root = root.on_drop(cx.listener(|this, paths: &gpui::ExternalPaths, _, cx| {
            if !this.read_only && !this.is_viewer(cx) {
                this.add_paths(paths.paths().to_vec(), cx);
            }
        }));
        root.when_some(self.error.clone(), |d, e| {
            d.child(
                div()
                    .flex_none()
                    .px_4()
                    .py_1()
                    .bg(t.card)
                    .text_color(t.error)
                    .text_size(px(12.))
                    .child(e),
            )
        })
        .when_some(self.notice.clone(), |d, n| {
            d.child(
                div()
                    .flex_none()
                    .px_4()
                    .py_1()
                    .bg(t.card)
                    .text_color(t.muted)
                    .text_size(px(12.))
                    .child(n),
            )
        })
        .children(self.render_find_bar(cx))
        .children(self.render_older_bar(cx))
        .child(
            // The transcript takes the focus on a mouse down, so the copy key reaches
            // this action. The prompt input is outside this element and keeps its own
            // focus and its own copy binding.
            div()
                .key_context("SessionPane")
                .track_focus(&self.focus)
                .on_action(cx.listener(Self::copy_selection))
                .flex_1()
                .w_full()
                .min_h_0()
                .id("transcript-area")
                // A press in the transcript gives the pane the focus (also on text and rows),
                // so the find key and the copy key work after a click.
                .capture_any_mouse_down(cx.listener(|this, _, window, cx| {
                    window.focus(&this.focus, cx);
                }))
                .debug_selector(|| "transcript-area".to_owned())
                // A tap outside the rows unpins the action row.
                .on_click(cx.listener(|this, _, _, cx| this.tap_empty_area(cx)))
                .child(
                    list(
                        self.list_state.clone(),
                        cx.processor(|this: &mut Self, ix, _window, cx| this.render_row(ix, cx)),
                    )
                    .size_full(),
                ),
        )
        .children(self.render_working(cx))
        .children(self.render_interruption(cx))
        .when(!self.read_only, |d| {
            d.child(self.render_prompt_box(running, window, cx))
        })
        .when(self.in_panel, |d| d.child(self.render_delegate_bar(cx)))
        .children(self.render_popover_backdrop(cx))
        .children(self.render_stats_popover(cx))
        .children(self.render_toasts(cx))
        .children(self.render_ui_dialog(cx))
        .children(self.render_zoom(cx))
    }
}

#[cfg(test)]
mod usage_tests {
    use super::usage_label;

    #[test]
    fn the_usage_text_has_cost_and_tokens() {
        assert_eq!(
            usage_label(1841, 550, 0.0123),
            "$0.0123 · 1.8k in · 550 out"
        );
        assert_eq!(usage_label(0, 0, 0.0), "$0.0000 · 0 in · 0 out");
    }
}
