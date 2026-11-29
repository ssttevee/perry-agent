//! Fork from a message in the store (design-v4 section 7.4).

use perry_protocol::ForkSessionResponse;

use super::ClientStore;
use crate::error::Result;
use crate::ids::SessionKey;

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
