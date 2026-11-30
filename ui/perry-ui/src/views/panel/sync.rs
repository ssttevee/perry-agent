//! The shared tab list of the right panel (WI-097). The tab model is in `model::panel`. This
//! file moves lists between the model and the client store:
//!
//! - A list of the server (the answer of a load, a write, or a `panel_tabs` event) goes into
//!   the model with `PanelModel::apply_remote`.
//! - A local change (open, close) waits in the queue of the model. The model tells this app
//!   through a channel, and `flush_panel_tabs` sends one write for each session at a time.
//!   A conflict gives the stored list, and the model plays the changes on it again.
//! - A terminal tab that came from the server gets its terminal view here (`refresh_terminals`).

use super::super::shell::PerryApp;
use gpui::Context;
use perry_client_core::{PanelTabsPut, SessionKey};
use perry_protocol::PanelTabs;

impl super::PanelUi {
    /// A terminal tab of the session has no terminal view yet.
    fn has_terminal_tab_without_view(
        &self,
        panel: &crate::model::panel::PanelModel,
        key: SessionKey,
    ) -> bool {
        panel
            .terminal_tabs(key)
            .iter()
            .any(|id| self.terminals.find(id).is_none())
    }
}

impl PerryApp {
    /// Ask the server for the tab list of a session. The model shows the answer.
    pub(crate) fn load_panel_tabs(&mut self, key: SessionKey, cx: &mut Context<Self>) {
        let store = self.store(cx);
        cx.spawn(async move |this, cx| {
            let Ok(list) = store.load_panel_tabs(key).await else {
                return;
            };
            let _ = this.update(cx, |this, cx| this.apply_panel_tabs(key, &list, cx));
        })
        .detach();
    }

    /// The store has a new list for a session (`ModelEvent::PanelTabs`).
    pub(crate) fn on_panel_tabs_event(&mut self, key: SessionKey, cx: &mut Context<Self>) {
        if let Some(list) = self.store(cx).panel_tabs(key) {
            self.apply_panel_tabs(key, &list, cx);
        }
    }

    fn apply_panel_tabs(&mut self, key: SessionKey, list: &PanelTabs, cx: &mut Context<Self>) {
        if self.panel_mut().apply_remote(key, list) {
            self.after_panel_tabs_change(key, cx);
        }
    }

    /// The shown list changed because of a list of the server.
    fn after_panel_tabs_change(&mut self, key: SessionKey, cx: &mut Context<Self>) {
        // The server removed the tab of a terminal (it exited, or a user closed it). The view
        // and the watch go with it.
        let open = self.panel().terminal_tabs(key);
        let orphans: Vec<_> = self
            .panel_ui
            .terminals
            .of_session(key)
            .into_iter()
            .filter(|k| !open.contains(&k.id.to_string()))
            .collect();
        for terminal in orphans {
            self.drop_terminal_tab(terminal, cx);
        }
        // A terminal tab that another client opened has no view here yet. The terminal list
        // gives the view, or shows that the terminal ended.
        if self
            .panel_ui
            .has_terminal_tab_without_view(self.panel(), key)
        {
            self.refresh_terminals(key, cx);
        }
        self.prune_dead_panel_tabs(cx);
        self.flush_panel_tabs(key, cx);
        cx.notify();
    }

    /// Send the local changes of a session, if no write is in flight.
    pub(crate) fn flush_panel_tabs(&mut self, key: SessionKey, cx: &mut Context<Self>) {
        let Some(plan) = self.panel_mut().next_put(key) else {
            return;
        };
        let store = self.store(cx);
        cx.spawn(async move |this, cx| {
            let result = store.put_panel_tabs(key, plan.tabs, plan.rev).await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(PanelTabsPut::Saved(list)) => {
                        this.panel_mut().put_done(key, plan.ops, true, &list)
                    }
                    Ok(PanelTabsPut::Conflict(list)) => {
                        this.panel_mut().put_done(key, plan.ops, false, &list)
                    }
                    Err(e) => {
                        tracing::warn!("cannot write the panel tabs: {e}");
                        this.panel_mut().put_failed(key);
                        return;
                    }
                }
                this.after_panel_tabs_change(key, cx);
            });
        })
        .detach();
    }

    /// Remove the tabs of the open session that point to an archived side chat or delegate.
    /// The removal is a normal change, so it goes to all users. A session that the lists do
    /// not have (yet) keeps its tab: the lists of side chats load later than the tabs.
    pub(crate) fn prune_dead_panel_tabs(&mut self, cx: &mut Context<Self>) {
        let Some(key) = self.panel_session(cx) else {
            return;
        };
        if !self.panel().is_synced(key) {
            return;
        }
        let dead: Vec<crate::model::panel::PanelTab> = {
            let snap = &self.model.read(cx).snapshot;
            let archived = |k: SessionKey| {
                snap.child(k)
                    .or_else(|| snap.session(k))
                    .is_some_and(|s| s.archived_at.is_some())
            };
            self.panel()
                .session(key)
                .map(|s| {
                    s.tabs
                        .iter()
                        .filter(|t| match t {
                            crate::model::panel::PanelTab::Chat(k)
                            | crate::model::panel::PanelTab::Delegate(k) => archived(*k),
                            _ => false,
                        })
                        .cloned()
                        .collect()
                })
                .unwrap_or_default()
        };
        for tab in dead {
            self.panel_mut().close_tab(key, &tab);
        }
    }

    /// Send the local changes of all sessions again (a write failed before).
    pub(crate) fn flush_all_panel_tabs(&mut self, cx: &mut Context<Self>) {
        for key in self.panel().sessions_with_changes() {
            self.flush_panel_tabs(key, cx);
        }
    }
}
