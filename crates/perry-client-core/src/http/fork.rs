//! The fork call of the REST client (design-v4 section 7.4).

use perry_protocol::{ForkSessionRequest, ForkSessionResponse, SessionId};

use super::Api;
use crate::error::Result;

impl Api {
    /// Make a new top-level session from a user message (`POST /sessions/{s}/fork`). The
    /// answer has the new session and the text of the message.
    pub async fn fork_session(
        &self,
        session: SessionId,
        entry_id: &str,
    ) -> Result<ForkSessionResponse> {
        let request = ForkSessionRequest {
            entry_id: entry_id.to_owned(),
        };
        self.post(&format!("/sessions/{session}/fork"), &request)
            .await
    }
}
