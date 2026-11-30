//! The shared panel tabs of the sessions (WI-097). The server stores one list for each session
//! and sends the event `panel_tabs` at each change. The store keeps the newest list that it
//! saw. The UI turns its own changes into a `PUT` (see `ui/perry-ui/src/model/panel_sync.rs`).

use perry_protocol::rest::PutPanelTabs;
use perry_protocol::{PanelTab, PanelTabs, SessionId};

use super::{Change, ClientStore, Inner};
use crate::error::Result;
use crate::ids::{ServerId, SessionKey};

/// The answer of a write of the list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PanelTabsPut {
    /// The server stored the list. This is the stored list with its new revision.
    Saved(PanelTabs),
    /// Another revision was stored. This is the stored list.
    Conflict(PanelTabs),
}

impl Inner {
    /// Apply a list from an answer or an event. A list that is not newer than the stored list
    /// is dropped. It returns `true` when the store took the list.
    pub fn upsert_panel_tabs(&self, server: ServerId, session: SessionId, list: PanelTabs) -> bool {
        let accepted = self
            .with(server, |s| {
                if s.panel_tabs
                    .get(&session)
                    .is_some_and(|old| old.rev >= list.rev)
                {
                    return false;
                }
                s.panel_tabs.insert(session, list);
                true
            })
            .unwrap_or(false);
        if accepted {
            self.notify(Change::PanelTabs(SessionKey::new(server, session)));
        }
        accepted
    }

    /// The sessions of a server whose list the store keeps.
    pub fn panel_tab_sessions(&self, server: ServerId) -> Vec<SessionId> {
        self.with(server, |s| s.panel_tabs.keys().copied().collect())
            .unwrap_or_default()
    }

    /// Ask the server for the list of a session and apply it. Returns the newest list.
    pub async fn load_panel_tabs(&self, key: SessionKey) -> Result<PanelTabs> {
        let api = self.require_api(key.server)?;
        let list = api.panel_tabs(key.id).await?;
        self.upsert_panel_tabs(key.server, key.id, list.clone());
        Ok(self
            .with(key.server, |s| s.panel_tabs.get(&key.id).cloned())
            .flatten()
            .unwrap_or(list))
    }
}

impl ClientStore {
    /// The shared tab list of a session, as far as the store knows it. `None` before the first
    /// answer or event.
    pub fn panel_tabs(&self, key: SessionKey) -> Option<PanelTabs> {
        self.inner
            .with(key.server, |s| s.panel_tabs.get(&key.id).cloned())
            .flatten()
    }

    /// Ask the server for the list of a session. The store keeps the answer and sends
    /// `Change::PanelTabs`.
    pub async fn load_panel_tabs(&self, key: SessionKey) -> Result<PanelTabs> {
        self.inner.load_panel_tabs(key).await
    }

    /// Write the list of a session. `rev` is the revision that the caller knows. On a conflict
    /// the store loads the stored list, and the caller applies its change to that list again.
    pub async fn put_panel_tabs(
        &self,
        key: SessionKey,
        tabs: Vec<PanelTab>,
        rev: u64,
    ) -> Result<PanelTabsPut> {
        let api = self.inner.require_api(key.server)?;
        match api
            .put_panel_tabs(key.id, &PutPanelTabs { tabs, rev })
            .await
        {
            Ok(list) => {
                self.inner
                    .upsert_panel_tabs(key.server, key.id, list.clone());
                Ok(PanelTabsPut::Saved(list))
            }
            Err(crate::Error::Api { status: 409, .. }) => Ok(PanelTabsPut::Conflict(
                self.inner.load_panel_tabs(key).await?,
            )),
            Err(err) => Err(err),
        }
    }
}
