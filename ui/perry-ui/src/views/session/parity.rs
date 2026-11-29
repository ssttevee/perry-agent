//! The pi parity actions of the session pane (design-v4 section 7.2): the command menu, user
//! bash, steer and queue clear, compaction, export, reload, the stats and the extension UI.
//! The drawing code is in `parity_view.rs`.

use super::SessionPane;
use crate::host::host;
use crate::model::command_menu::{CommandMenu, MenuItem, PerryAction, Pick};
use crate::model::prompt::{self, Input};
use crate::widgets::input::focus_input;
use crate::widgets::{Changed, Nav, NavKey};
use gpui::{Context, FollowMode, Window};
use perry_client_core::pi_parity::NoticeLevel;
use perry_protocol::PromptBehavior;
use std::time::Duration;

/// A toast shows this long.
const TOAST_FOR: Duration = Duration::from_secs(8);

/// A message of an extension (`notify`) that shows for a while.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Toast {
    /// The event number of the notice. It identifies the toast.
    pub seq: u64,
    pub message: String,
    pub level: NoticeLevel,
}

/// The state of the parity features of one pane.
#[derive(Default)]
pub struct ParityUi {
    pub menu: CommandMenu,
    pub toasts: Vec<Toast>,
    /// The notices and editor requests up to this event number were handled already. A cached
    /// view or a replay brings old ones again, and they must not show a second time.
    pub seen_notice: u64,
    pub seen_editor: u64,
    /// A text for the prompt box that came from an extension (`set_editor_text`). The pane
    /// applies it when it has a window.
    pub pending_editor: Option<String>,
    pub stats_open: bool,
    pub session_menu: bool,
    /// A user shell command is on its way to the server.
    pub bash_busy: bool,
    /// A compaction request is on its way to the server.
    pub compact_busy: bool,
    pub queue_busy: bool,
}

impl SessionPane {
    /// Start with the notices that the view has now, so they do not show as toasts.
    pub(super) fn init_parity(&mut self, cx: &mut Context<Self>) {
        if let Some(view) = self.view(cx) {
            self.parity.seen_notice = view.parity.notices.iter().map(|n| n.seq).max().unwrap_or(0);
            self.parity.seen_editor = view.parity.editor_request.as_ref().map_or(0, |e| e.seq);
        }
        if self.read_only {
            return;
        }
        // The stats of the last turn (after a restart of the app the view has none).
        let store = self.model.read(cx).store.clone();
        let key = self.key;
        cx.spawn(async move |_, _| {
            if let Err(e) = store.refresh_stats(key).await {
                tracing::debug!("cannot read the stats of the session: {e}");
            }
        })
        .detach();
    }

    /// Read the new notices and editor requests of the view. Called after each change.
    pub(super) fn sync_parity(&mut self, cx: &mut Context<Self>) {
        if self.read_only {
            return;
        }
        let Some(view) = self.view(cx) else {
            return;
        };
        let new: Vec<Toast> = view
            .parity
            .notices
            .iter()
            .filter(|n| n.seq > self.parity.seen_notice)
            .map(|n| Toast {
                seq: n.seq,
                message: n.message.clone(),
                level: n.level,
            })
            .collect();
        for toast in new {
            self.parity.seen_notice = self.parity.seen_notice.max(toast.seq);
            let seq = toast.seq;
            self.parity.toasts.push(toast);
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(TOAST_FOR).await;
                let _ = this.update(cx, |this, cx| {
                    this.parity.toasts.retain(|t| t.seq != seq);
                    cx.notify();
                });
            })
            .detach();
        }
        if let Some(request) = &view.parity.editor_request
            && request.seq > self.parity.seen_editor
        {
            self.parity.seen_editor = request.seq;
            self.parity.pending_editor = Some(request.text.clone());
        }
    }

    /// Put the text of an extension request into the prompt box (`set_editor_text`).
    pub(super) fn apply_editor_request(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = self.parity.pending_editor.take() {
            self.input.update(cx, |i, cx| i.set_text(&text, window, cx));
            focus_input(&self.input, window, cx);
        }
    }

    pub(super) fn dismiss_toast(&mut self, seq: u64, cx: &mut Context<Self>) {
        self.parity.toasts.retain(|t| t.seq != seq);
        cx.notify();
    }

    /// The text of the prompt box changed: follow it with the command menu.
    pub(super) fn on_input_changed(&mut self, _: &Changed, cx: &mut Context<Self>) {
        let text = self.input.read(cx).text().to_owned();
        if self.parity.menu.sync(&text) {
            self.load_commands(cx);
        }
        self.sync_capture(cx);
        cx.notify();
    }

    /// The input takes the arrow keys, Tab, Escape and Enter for the menu while the menu has
    /// items. Without items, Enter sends the text (pi can know the command).
    fn sync_capture(&mut self, cx: &mut Context<Self>) {
        let menu = &self.parity.menu;
        let capture = menu.open && !menu.items().is_empty();
        self.input.update(cx, |i, cx| i.set_capture(capture, cx));
    }

    fn load_commands(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.model.read(cx).snapshot.any_session(self.key).cloned() else {
            self.parity.menu.loaded(Ok(Vec::new()));
            return;
        };
        let store = self.model.read(cx).store.clone();
        let server = self.key.server;
        cx.spawn(async move |this, cx| {
            let result = store
                .commands(server, session.workspace_id, session.project_id)
                .await
                .map(|r| r.items)
                .map_err(|e| e.to_string());
            let _ = this.update(cx, |this, cx| {
                this.parity.menu.loaded(result);
                this.sync_capture(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// A key that the input gave to the menu, or Alt+Enter.
    pub(super) fn on_nav(&mut self, event: &Nav, window: &mut Window, cx: &mut Context<Self>) {
        match event.0 {
            NavKey::Up => self.parity.menu.move_selection(-1),
            NavKey::Down => self.parity.menu.move_selection(1),
            NavKey::Escape => {
                self.parity.menu.dismiss();
                self.sync_capture(cx);
            }
            NavKey::Enter | NavKey::Tab => {
                if let Some(item) = self.parity.menu.current() {
                    self.pick(&item, window, cx);
                }
            }
            NavKey::AltEnter => {
                let text = self.input.read(cx).text().to_owned();
                self.send_with(text, Some(PromptBehavior::Steer), window, cx);
            }
        }
        cx.notify();
    }

    /// The user picked an item of the menu (Enter, Tab or a click).
    pub(super) fn pick(&mut self, item: &MenuItem, window: &mut Window, cx: &mut Context<Self>) {
        match &item.pick {
            Pick::Fill(text) => {
                self.input.update(cx, |i, cx| i.set_text(text, window, cx));
                focus_input(&self.input, window, cx);
            }
            Pick::Action(action) => {
                self.input.update(cx, |i, cx| i.set_text("", window, cx));
                self.run_action(*action, "", window, cx);
            }
        }
    }

    pub(super) fn run_action(
        &mut self,
        action: PerryAction,
        args: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.error = None;
        match action {
            PerryAction::Compact => {
                let instructions = (!args.is_empty()).then(|| args.to_owned());
                self.compact(instructions, cx);
            }
            PerryAction::Export => self.export_html(cx),
            PerryAction::Reload => self.reload(cx),
            PerryAction::Side => cx.emit(super::PaneEvent::StartSideChat(self.key)),
            PerryAction::Stats => self.show_stats(cx),
        }
        let _ = window;
    }

    /// The Enter key and the send button. The text can be a prompt, an action or a shell
    /// command.
    pub(super) fn send_with(
        &mut self,
        text: String,
        behavior: Option<PromptBehavior>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let has_images = !self.attach.items.is_empty();
        if !(prompt::can_send(&text) || has_images) {
            return;
        }
        // A prompt with images is always a prompt for the agent: `!cmd` and `/action` have no
        // images.
        if has_images {
            self.send_prompt(text, behavior, window, cx);
            return;
        }
        match prompt::parse_input(&text) {
            Input::Action { action, args } => {
                self.input.update(cx, |i, cx| i.set_text("", window, cx));
                let args = args.to_owned();
                self.run_action(action, &args, window, cx);
            }
            Input::Bash {
                command,
                exclude_from_context,
            } => {
                let command = command.to_owned();
                self.run_bash(text, command, exclude_from_context, window, cx);
            }
            Input::Prompt(_) => self.send_prompt(text, behavior, window, cx),
        }
    }

    fn run_bash(
        &mut self,
        text: String,
        command: String,
        exclude: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.parity.bash_busy {
            self.error = Some("A shell command runs now. Wait for it or stop it.".to_owned());
            cx.notify();
            return;
        }
        self.parity.bash_busy = true;
        self.error = None;
        let store = self.model.read(cx).store.clone();
        let key = self.key;
        cx.spawn_in(window, async move |this, cx| {
            let result = store.run_bash(key, &command, exclude).await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.parity.bash_busy = false;
                match result {
                    Ok(_) => {
                        // The output is a message of the transcript now.
                        if this.input.read(cx).text() == text {
                            this.input.update(cx, |i, cx| i.set_text("", window, cx));
                        }
                        this.list_state.set_follow_mode(FollowMode::Tail);
                    }
                    Err(e) => this.error = Some(format!("The shell command failed: {e}")),
                }
                cx.notify();
            });
        })
        .detach();
        // The input keeps the text while the command runs, so a failed call loses nothing.
        cx.notify();
    }

    pub(super) fn abort_bash(&mut self, cx: &mut Context<Self>) {
        let store = self.model.read(cx).store.clone();
        let key = self.key;
        cx.spawn(async move |this, cx| {
            if let Err(e) = store.abort_bash(key).await {
                let _ = this.update(cx, |this, cx| {
                    this.error = Some(format!("Cannot stop the command: {e}"));
                    cx.notify();
                });
            }
        })
        .detach();
    }

    pub(super) fn abort_retry(&mut self, cx: &mut Context<Self>) {
        let store = self.model.read(cx).store.clone();
        let key = self.key;
        cx.spawn(async move |this, cx| {
            if let Err(e) = store.abort_retry(key).await {
                let _ = this.update(cx, |this, cx| {
                    this.error = Some(format!("Cannot stop the retry: {e}"));
                    cx.notify();
                });
            }
        })
        .detach();
    }

    /// "Clear" of the queue row: the texts go back to the prompt box, before the draft.
    pub(super) fn clear_queue(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.parity.queue_busy {
            return;
        }
        self.parity.queue_busy = true;
        let store = self.model.read(cx).store.clone();
        let key = self.key;
        cx.spawn_in(window, async move |this, cx| {
            let result = store.clear_queue(key).await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.parity.queue_busy = false;
                match result {
                    Ok(cleared) => {
                        let draft = this.input.read(cx).text().to_owned();
                        let text =
                            prompt::restore_queue(&draft, &cleared.steering, &cleared.follow_up);
                        this.input.update(cx, |i, cx| i.set_text(&text, window, cx));
                        focus_input(&this.input, window, cx);
                    }
                    Err(e) => this.error = Some(format!("Cannot clear the queue: {e}")),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn compact(&mut self, instructions: Option<String>, cx: &mut Context<Self>) {
        if self.parity.compact_busy {
            return;
        }
        self.parity.compact_busy = true;
        let store = self.model.read(cx).store.clone();
        let key = self.key;
        cx.spawn(async move |this, cx| {
            // The call ends when the compaction ends. The events draw the rows.
            let result = store.compact(key, instructions).await;
            let _ = this.update(cx, |this, cx| {
                this.parity.compact_busy = false;
                if let Err(e) = result {
                    this.error = Some(format!("Compaction failed: {e}"));
                }
                cx.notify();
            });
            // The stats change after a compaction.
            let _ = store.refresh_stats(key).await;
        })
        .detach();
        cx.notify();
    }

    /// Export the session as an HTML file and give it to the user.
    pub(super) fn export_html(&mut self, cx: &mut Context<Self>) {
        let store = self.model.read(cx).store.clone();
        let host = host(cx);
        let key = self.key;
        self.notice = Some("Exporting the session…".to_owned());
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = async {
                store.export_session(key).await.map_err(|e| e.to_string())?;
                let bytes = store
                    .download_export(key)
                    .await
                    .map_err(|e| e.to_string())?;
                host.save_file(
                    &format!("perry-session-{}.html", key.id),
                    "text/html",
                    bytes,
                )
            }
            .await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(done) => {
                        this.error = None;
                        this.notice = Some(done);
                    }
                    Err(e) => {
                        this.notice = None;
                        this.error = Some(format!("Cannot export the session: {e}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn reload(&mut self, cx: &mut Context<Self>) {
        let store = self.model.read(cx).store.clone();
        let key = self.key;
        cx.spawn(async move |this, cx| {
            let result = store.reload_session(key).await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(()) => {
                        // The commands can be different after a reload.
                        this.parity.menu.forget();
                        this.error = None;
                        this.notice =
                            Some("pi restarted. It reads the new settings and extensions.".into());
                    }
                    Err(perry_client_core::Error::Api { status: 409, .. }) => {
                        this.error =
                            Some("The agent runs now. Reload when the agent is idle.".to_owned());
                    }
                    Err(e) => this.error = Some(format!("Cannot reload pi: {e}")),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Open the popover with the stats. It asks the server for the newest numbers.
    fn show_stats(&mut self, cx: &mut Context<Self>) {
        self.parity.stats_open = true;
        self.parity.session_menu = false;
        let store = self.model.read(cx).store.clone();
        let key = self.key;
        cx.spawn(async move |_, _| {
            let _ = store.refresh_stats(key).await;
        })
        .detach();
        cx.notify();
    }

    pub(super) fn toggle_stats(&mut self, cx: &mut Context<Self>) {
        if self.parity.stats_open {
            self.parity.stats_open = false;
            cx.notify();
        } else {
            self.show_stats(cx);
        }
    }

    pub(super) fn toggle_session_menu(&mut self, cx: &mut Context<Self>) {
        self.parity.session_menu = !self.parity.session_menu;
        self.parity.stats_open = false;
        cx.notify();
    }

    /// Close the popovers of the strip (`Escape`). Returns `true` if one was open.
    pub(super) fn close_popovers(&mut self, cx: &mut Context<Self>) -> bool {
        let open = self.parity.stats_open || self.parity.session_menu;
        if open {
            self.parity.stats_open = false;
            self.parity.session_menu = false;
            cx.notify();
        }
        open
    }

    /// The text of the last reply of the agent: all text blocks of the last assistant message
    /// that has text.
    pub(super) fn last_answer(&self) -> Option<String> {
        self.transcript.rows.iter().rev().find_map(|r| match r {
            crate::model::transcript::Row::Assistant {
                blocks,
                live: false,
                ..
            } => Some(
                blocks
                    .iter()
                    .map(|b| b.plain())
                    .collect::<Vec<_>>()
                    .join("\n\n"),
            ),
            _ => None,
        })
    }

    pub(super) fn copy_last_answer(&mut self, cx: &mut Context<Self>) {
        self.parity.session_menu = false;
        match self.last_answer() {
            Some(text) => {
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
                self.notice = Some("The last answer is in the clipboard.".to_owned());
            }
            None => self.notice = Some("The session has no answer to copy.".to_owned()),
        }
        cx.notify();
    }

    #[cfg(test)]
    pub(crate) fn test_menu(&self) -> &CommandMenu {
        &self.parity.menu
    }

    #[cfg(test)]
    pub(crate) fn test_toasts(&self) -> &[Toast] {
        &self.parity.toasts
    }

    #[cfg(test)]
    pub(crate) fn test_menu_loaded(&self) -> bool {
        self.parity.menu.load == crate::model::command_menu::Load::Loaded
    }

    #[cfg(test)]
    pub(crate) fn test_stats_open(&self) -> bool {
        self.parity.stats_open
    }
}
