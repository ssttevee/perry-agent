//! The extension discovery calls of the REST client (design-v4 section 6, WI-059).

use perry_protocol::{ExtensionsInfo, ProjectId, WorkspaceId};

use super::Api;
use crate::error::Result;

impl Api {
    /// The extensions and packages that a pi session of the workspace (or of a project) loads.
    /// An old runner gives HTTP 501.
    pub async fn extensions(
        &self,
        workspace: WorkspaceId,
        project: Option<ProjectId>,
    ) -> Result<ExtensionsInfo> {
        let mut path = format!("/workspaces/{workspace}/extensions");
        if let Some(project) = project {
            path.push_str(&format!("?project={project}"));
        }
        self.get(&path).await
    }

    /// The same for the Instance page (instance admins). Discovery runs in the runner of
    /// `workspace`.
    pub async fn global_extensions(&self, workspace: WorkspaceId) -> Result<ExtensionsInfo> {
        self.get(&format!("/extensions?workspace={workspace}"))
            .await
    }
}
