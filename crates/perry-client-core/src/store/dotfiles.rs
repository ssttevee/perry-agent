//! The dotfile calls of the store (design-v11 section 4, WI-167). The store keeps no file list.
//! The caller owns the answer.

use perry_protocol::WorkspaceId;
use perry_protocol::dotfiles::{Dotfile, WorkspaceDotfiles};

use super::ClientStore;
use crate::error::Result;
use crate::http::DotfileLevel;
use crate::ids::ServerId;
use crate::settings::{ConfigWrite, SyncState, Synced};

impl ClientStore {
    pub async fn global_dotfiles(&self, server: ServerId) -> Result<Vec<Dotfile>> {
        self.inner.require_api(server)?.global_dotfiles().await
    }

    pub async fn workspace_dotfiles(
        &self,
        server: ServerId,
        workspace: WorkspaceId,
    ) -> Result<WorkspaceDotfiles> {
        self.inner
            .require_api(server)?
            .workspace_dotfiles(workspace)
            .await
    }

    pub async fn put_dotfile(
        &self,
        server: ServerId,
        level: DotfileLevel,
        path: &str,
        content: &str,
        when: ConfigWrite,
    ) -> Result<Synced<Dotfile>> {
        let api = self.inner.require_api(server)?;
        api.put_dotfile(level, path, content, when).await
    }

    pub async fn unset_dotfile(
        &self,
        server: ServerId,
        workspace: WorkspaceId,
        path: &str,
        when: ConfigWrite,
    ) -> Result<Synced<Dotfile>> {
        let api = self.inner.require_api(server)?;
        api.unset_dotfile(workspace, path, when).await
    }

    pub async fn delete_dotfile(
        &self,
        server: ServerId,
        level: DotfileLevel,
        path: &str,
    ) -> Result<SyncState> {
        let api = self.inner.require_api(server)?;
        api.delete_dotfile(level, path).await
    }
}
