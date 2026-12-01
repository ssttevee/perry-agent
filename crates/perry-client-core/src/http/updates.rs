//! The self-update calls of the REST client (design-v8 section 7, WI-114).

use perry_protocol::rest::{StartUpdateRequest, UpdateInfo, UpdateList};

use super::Api;
use crate::error::Result;

impl Api {
    /// The newest updates first (instance admins).
    pub async fn updates(&self) -> Result<Vec<UpdateInfo>> {
        Ok(self.get::<UpdateList>("/admin/updates").await?.items)
    }

    /// Start an update (instance admins). The answer is the new row. The server answers `409`
    /// when another update runs.
    pub async fn start_update(&self, request: &StartUpdateRequest) -> Result<UpdateInfo> {
        self.post("/admin/update", request).await
    }
}
