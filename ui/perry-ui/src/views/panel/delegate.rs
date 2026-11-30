//! A delegate tab: the live transcript of a delegate session (design-v2 section 7.4).
//!
//! The tab reuses the session pane in its read-only mode: no header, no prompt box, and a bar
//! at the bottom with the model, the status and "Open in main view". `PerryApp` keeps one pane
//! for each open delegate tab (`PanelUi::delegates`). It makes the pane when the tab shows.

use crate::theme::theme;
use crate::views::session::{PaneEvent, SessionPane};
use crate::views::shell::PerryApp;
use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, IntoElement, Subscription, Window, div,
    prelude::*, px,
};
use perry_client_core::SessionKey;
use std::collections::HashMap;

/// The panes of the open delegate tabs (and of the side chat tabs, see `chat.rs`).
#[derive(Default)]
pub(crate) struct DelegatePanes {
    panes: HashMap<SessionKey, (Entity<SessionPane>, Subscription)>,
}

impl std::fmt::Debug for DelegatePanes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_set().entries(self.panes.keys()).finish()
    }
}

impl DelegatePanes {
    pub(crate) fn get(&self, key: SessionKey) -> Option<&Entity<SessionPane>> {
        self.panes.get(&key).map(|(pane, _)| pane)
    }

    pub(super) fn insert(&mut self, key: SessionKey, pane: Entity<SessionPane>, sub: Subscription) {
        self.panes.insert(key, (pane, sub));
    }

    /// Drop the pane of a tab that the user closed. The pane closes its session when no other
    /// view shows it.
    pub(crate) fn forget(&mut self, key: SessionKey) {
        self.panes.remove(&key);
    }
}

impl PerryApp {
    /// Show a delegate in a tab of the right panel, and open the panel.
    pub(crate) fn open_delegate_tab(&mut self, delegate: SessionKey, cx: &mut Context<Self>) {
        if !self.panel().is_open() {
            self.set_panel_open(true, cx);
        }
        self.open_panel_tab(crate::model::panel::PanelTab::Delegate(delegate), cx);
    }

    /// Make the pane of a delegate tab if it is not there. Call it before `render`.
    pub(super) fn ensure_delegate_pane(
        &mut self,
        delegate: SessionKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.panel_ui.delegates.get(delegate).is_some() {
            return;
        }
        let model = self.model.clone();
        let pane = cx.new(|cx| SessionPane::new_read_only(delegate, model, window, cx));
        let sub =
            cx.subscribe_in(
                &pane,
                window,
                |this, _, event: &PaneEvent, window, cx| match event {
                    PaneEvent::OpenInMain(key) => this.open_session(*key, window, cx),
                    PaneEvent::OpenThread(key, kind) => this.open_thread(*key, *kind, window, cx),
                    _ => {}
                },
            );
        self.panel_ui.delegates.insert(delegate, pane, sub);
    }
}

pub(super) fn render(delegate: SessionKey, app: &PerryApp, cx: &App) -> AnyElement {
    let known = app.model.read(cx).snapshot.any_session(delegate).is_some();
    match (app.panel_ui.delegates.get(delegate), known) {
        (Some(pane), true) => div()
            .debug_selector(|| "delegate-pane".to_owned())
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
            .child("This delegate is not available.")
            .into_any_element(),
    }
}
