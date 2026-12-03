//! Fork from a message in the store (design-v4 section 7.4).

use perry_protocol::ForkSessionResponse;

use super::{Change, ClientStore};
use crate::error::Result;
use crate::ids::SessionKey;
use crate::session::SessionView;

impl ClientStore {
    /// Make a new top-level session from the user message with the pi entry id `entry_id`. The
    /// new session is in the store when this returns. The response has the text of the message:
    /// "Edit and resend" puts it in the prompt box of the new session.
    pub async fn fork_session(
        &self,
        key: SessionKey,
        entry_id: &str,
    ) -> Result<ForkSessionResponse> {
        let api = self.inner.require_api(key.server)?;
        let response = api.fork_session(key.id, entry_id).await?;
        self.inner
            .upsert_session(key.server, response.session.clone());
        Ok(response)
    }
}

impl ClientStore {
    /// Read the entries of a session and give the user messages that came from live events
    /// their pi entry ids. A message without an id cannot be forked. Call it after a turn.
    pub async fn refresh_entry_ids(&self, key: SessionKey) -> Result<()> {
        let api = self.inner.require_api(key.server)?;
        // The newest page is enough: the new user messages are at the end.
        let response = api.entries_page(key.id, None, None).await?;
        let fresh = SessionView::from_entries(&response.entries);
        let changed = self
            .inner
            .with(key.server, |s| {
                s.views
                    .get_mut(&key.id)
                    .is_some_and(|v| v.adopt_entry_ids(&fresh))
            })
            .unwrap_or(false);
        if changed {
            self.inner.notify(Change::SessionView(key));
            self.inner.save_view(key);
        }
        Ok(())
    }
}
