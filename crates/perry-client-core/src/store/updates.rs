//! The self-update calls of the store (design-v8 section 7, WI-114). The updates are not
//! cached: the Settings page asks for the list when it opens and while an update runs.

use perry_protocol::rest::{StartUpdateRequest, UpdateInfo};

use super::ClientStore;
use crate::error::Result;
use crate::ids::ServerId;

impl ClientStore {
    /// The newest updates first (instance admins).
    pub async fn load_updates(&self, server: ServerId) -> Result<Vec<UpdateInfo>> {
        self.inner.require_api(server)?.updates().await
    }

    /// Update the Perry stack to the images with this tag (instance admins). The answer is
    /// the new update, in the state `pulling`.
    pub async fn start_update(&self, server: ServerId, tag: &str) -> Result<UpdateInfo> {
        let request = StartUpdateRequest {
            tag: Some(tag.trim().to_owned()),
            ..Default::default()
        };
        self.inner.require_api(server)?.start_update(&request).await
    }
}
