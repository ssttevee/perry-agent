//! The extension discovery calls of the store (design-v4 section 6, WI-059).
//!
//! The calls have no cache in the store: the runner caches the answer for 60 s and drops it at
//! each layer write. The values (`packages`, `perryExtensionFlags`, the settings key of an
//! extension) are in the layer `settings.json`. Read and write them with the config file calls
//! ([`ClientStore::put_config_file`]).

use perry_protocol::{ExtensionsInfo, ProjectId, WorkspaceId};

use super::ClientStore;
use crate::error::Result;
use crate::ids::ServerId;

impl ClientStore {
    /// The extensions and packages of a workspace, or of a project of it.
    pub async fn extensions(
        &self,
        server: ServerId,
        workspace: WorkspaceId,
        project: Option<ProjectId>,
    ) -> Result<ExtensionsInfo> {
        let api = self.inner.require_api(server)?;
        api.extensions(workspace, project).await
    }

    /// The extensions that load in a workspace, for the Instance page (instance admins).
    pub async fn global_extensions(
        &self,
        server: ServerId,
        workspace: WorkspaceId,
    ) -> Result<ExtensionsInfo> {
        let api = self.inner.require_api(server)?;
        api.global_extensions(workspace).await
    }
}
