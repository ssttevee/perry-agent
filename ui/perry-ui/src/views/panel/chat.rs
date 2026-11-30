//! A side chat tab (design-v3 section 5): the live transcript of a side chat, a prompt box and
//! a bar with "Open in main view". It reuses the session pane in its panel mode.
//!
//! `PerryApp` keeps one pane for each open `chat:` tab (`PanelUi::chats`). A closed tab drops
//! its pane. "Open in main view" moves the chat: the tab closes and the unsent prompt text goes
//! with it.

use crate::model::panel::PanelTab;
use crate::theme::theme;
use crate::views::session::{PaneEvent, SessionPane};
use crate::views::shell::PerryApp;
use gpui::{AnyElement, App, AppContext as _, Context, IntoElement, Window, div, prelude::*, px};
use perry_client_core::SessionKey;
use perry_protocol::rest::CreateSideChatRequest;

impl PerryApp {
    /// Show a side chat in a tab of the right panel, and open the panel.
    pub(crate) fn open_chat_tab(&mut self, chat: SessionKey, cx: &mut Context<Self>) {
        if !self.panel().is_open() {
            self.set_panel_open(true, cx);
        }
        self.open_panel_tab(PanelTab::Chat(chat), cx);
    }

    /// Open a linked thread (a chip of a `perry-thread-links` row). A thread with no parent
    /// opens in the main view. A side chat opens in a chat tab and a delegate in a delegate tab.
    /// The kind of the link decides when the client has not loaded the thread.
    pub(crate) fn open_thread(
        &mut self,
        key: SessionKey,
        kind: perry_protocol::SessionTrigger,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use perry_protocol::SessionTrigger::*;
        let known = self.model.read(cx).snapshot.any_session(key).cloned();
        let child = known
            .as_ref()
            .map_or(matches!(kind, SideChat | Delegate), |s| {
                s.parent_session_id.is_some()
            });
        let kind = known.map_or(kind, |s| s.trigger);
        match (child, kind) {
            (false, _) => self.open_session(key, window, cx),
            (true, SideChat) => self.open_chat_tab(key, cx),
            (true, _) => self.open_delegate_tab(key, cx),
        }
    }

    /// Make a side chat of a session (the "Side chat" button) and show it in a tab. One call
    /// runs at a time. The tab goes to the tab list of the parent, also when the user opened
    /// another session meanwhile.
    pub(crate) fn start_side_chat(&mut self, parent: SessionKey, cx: &mut Context<Self>) {
        if self.panel_ui.side_chat_pending {
            return;
        }
        self.panel_ui.side_chat_pending = true;
        let store = self.store(cx);
        let request = CreateSideChatRequest {
            prompt: None,
            client_request_id: Some(crate::host::new_request_id(cx)),
        };
        cx.spawn(async move |this, cx| {
            let result = store.create_side_chat(parent, request).await;
            let _ = this.update(cx, |this, cx| {
                this.panel_ui.side_chat_pending = false;
                match result {
                    Ok(response) => {
                        let chat = SessionKey::new(parent.server, response.session.id);
                        this.panel_mut().open_tab(parent, PanelTab::Chat(chat));
                        if this.panel_session(cx) == Some(parent) {
                            this.set_panel_open(true, cx);
                        }
                    }
                    Err(e) => this.show_error(format!("Cannot start a side chat: {e}"), cx),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// The `/side` action of the prompt box. It does the same as the button, and tells the user
    /// when a side chat is not possible here (a side chat or a delegate has no side chat).
    pub(crate) fn start_side_chat_action(&mut self, parent: SessionKey, cx: &mut Context<Self>) {
        if self.can_start_side_chat(parent, cx) {
            self.start_side_chat(parent, cx);
        } else {
            self.show_error(
                "A side chat is not possible for this session.".to_owned(),
                cx,
            );
        }
    }

    /// The "Side chat" button is allowed: the session is a top-level session that is not
    /// archived, and the user can edit.
    pub(crate) fn can_start_side_chat(&self, key: SessionKey, cx: &App) -> bool {
        self.model
            .read(cx)
            .snapshot
            .session(key)
            .is_some_and(|s| s.archived_at.is_none() && s.parent_session_id.is_none())
            && self.can_edit_terminal(key, cx)
    }

    /// Make the pane of a chat tab if it is not there. Call it before `render`.
    pub(super) fn ensure_chat_pane(
        &mut self,
        chat: SessionKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.panel_ui.chats.get(chat).is_some() {
            return;
        }
        let model = self.model.clone();
        let pane = cx.new(|cx| SessionPane::new_side_chat(chat, model, window, cx));
        let sub =
            cx.subscribe_in(
                &pane,
                window,
                |this, _, event: &PaneEvent, window, cx| match event {
                    PaneEvent::OpenInMain(key) => this.move_chat_to_main(*key, window, cx),
                    PaneEvent::OpenThread(key, kind) => this.open_thread(*key, *kind, window, cx),
                    _ => {}
                },
            );
        self.panel_ui.chats.insert(chat, pane, sub);
    }

    /// Show the side chat in the main view. When the view changes, the tab closes and the text
    /// of its prompt box moves to the main prompt box.
    fn move_chat_to_main(&mut self, chat: SessionKey, window: &mut Window, cx: &mut Context<Self>) {
        let Some(parent) = self.panel_session(cx) else {
            return;
        };
        let text = self
            .panel_ui
            .chats
            .get(chat)
            .map(|p| p.read(cx).prompt_text(cx))
            .unwrap_or_default();
        self.open_session(chat, window, cx);
        // The unsaved-text guard of the settings can stop the move. The tab stays then.
        let moved = self.pane().is_some_and(|p| p.read(cx).key() == chat);
        if !moved {
            return;
        }
        self.panel_mut().close_tab(parent, &PanelTab::Chat(chat));
        self.panel_ui.chats.forget(chat);
        if !text.is_empty()
            && let Some(pane) = self.pane().cloned()
        {
            pane.update(cx, |p, cx| p.restore_prompt(&text, None, window, cx));
        }
        cx.notify();
    }
}

pub(super) fn render(chat: SessionKey, app: &PerryApp, cx: &App) -> AnyElement {
    let known = app.model.read(cx).snapshot.any_session(chat).is_some();
    match (app.panel_ui.chats.get(chat), known) {
        (Some(pane), true) => div()
            .debug_selector(|| "chat-pane".to_owned())
            .size_full()
            .flex()
            .child(pane.clone())
            .into_any_element(),
        _ => div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .p_4()
            .text_center()
            .text_size(px(12.))
            .text_color(theme(cx).muted)
            .child("This side chat is not available.")
            .into_any_element(),
    }
}
