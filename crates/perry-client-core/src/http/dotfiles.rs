//! The dotfile calls of the REST client (design-v11 section 4.1, WI-167).
//!
//! The instance level and the workspace level have the same file routes. The path of a file is
//! the path under `$HOME`, and it can have `/`. A dotfile can hold a token, so these calls do not
//! log a body.

use perry_protocol::WorkspaceId;
use perry_protocol::dotfiles::{Dotfile, PutDotfileRequest, WorkspaceDotfiles};
use reqwest::Method;

use super::{Api, List};
use crate::error::Result;
use crate::settings::{ConfigWrite, SyncState, Synced, encode_path};

/// The level of a dotfile list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DotfileLevel {
    /// The files of the instance (instance admins read and write).
    Global,
    /// The files of one workspace (owners and admins read and write).
    Workspace(WorkspaceId),
}

impl DotfileLevel {
    /// The base path, below `/api/v1`.
    pub fn base(self) -> String {
        match self {
            Self::Global => "/config/global/dotfiles".to_owned(),
            Self::Workspace(ws) => format!("/workspaces/{ws}/dotfiles"),
        }
    }
}

impl Api {
    /// The files of the instance level, ordered by path.
    pub async fn global_dotfiles(&self) -> Result<Vec<Dotfile>> {
        Ok(self
            .get::<List<Dotfile>>(&DotfileLevel::Global.base())
            .await?
            .items)
    }

    /// The entries of a workspace, the inherited files and the effective set.
    pub async fn workspace_dotfiles(&self, workspace: WorkspaceId) -> Result<WorkspaceDotfiles> {
        self.get(&DotfileLevel::Workspace(workspace).base()).await
    }

    pub async fn dotfile(&self, level: DotfileLevel, path: &str) -> Result<Dotfile> {
        self.get(&format!("{}/{}", level.base(), encode_path(path)))
            .await
    }

    fn put_dotfile_request(
        &self,
        level: DotfileLevel,
        path: &str,
        body: &PutDotfileRequest,
        when: ConfigWrite,
    ) -> reqwest::RequestBuilder {
        let rb = self
            .request(
                Method::PUT,
                &format!("{}/{}", level.base(), encode_path(path)),
            )
            .json(body);
        match when {
            ConfigWrite::Any => rb,
            ConfigWrite::Create => rb.header(reqwest::header::IF_NONE_MATCH, "*"),
            ConfigWrite::Replace(revision) => {
                rb.header(reqwest::header::IF_MATCH, revision.to_string())
            }
        }
    }

    /// Write the content of a file. A 412 means that the condition failed.
    pub async fn put_dotfile(
        &self,
        level: DotfileLevel,
        path: &str,
        content: &str,
        when: ConfigWrite,
    ) -> Result<Synced<Dotfile>> {
        let body = PutDotfileRequest {
            content: Some(content.to_owned()),
            unset: false,
        };
        self.send_synced(self.put_dotfile_request(level, path, &body, when))
            .await
    }

    /// Hide the instance file of this path in one workspace (workspace level only).
    pub async fn unset_dotfile(
        &self,
        workspace: WorkspaceId,
        path: &str,
        when: ConfigWrite,
    ) -> Result<Synced<Dotfile>> {
        let body = PutDotfileRequest {
            content: None,
            unset: true,
        };
        self.send_synced(self.put_dotfile_request(
            DotfileLevel::Workspace(workspace),
            path,
            &body,
            when,
        ))
        .await
    }

    pub async fn delete_dotfile(&self, level: DotfileLevel, path: &str) -> Result<SyncState> {
        let rb = self.request(
            Method::DELETE,
            &format!("{}/{}", level.base(), encode_path(path)),
        );
        Ok(self.send_raw(rb).await?.0)
    }
}
