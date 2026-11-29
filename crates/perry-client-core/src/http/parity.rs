//! The pi parity calls of the REST client (design-v4 section 7.1).

use perry_protocol::rest::Empty;
use perry_protocol::{
    BashRequest, BashResponse, ClearQueueResponse, CommandsResponse, CompactRequest,
    CompactResponse, ExportResponse, ProjectId, SessionId, StatsResponse, WorkspaceId,
};
use reqwest::Method;

use super::Api;
use crate::error::Result;

impl Api {
    /// The slash commands of pi. With a project, pi reads the files of the project too.
    pub async fn commands(
        &self,
        workspace: WorkspaceId,
        project: Option<ProjectId>,
    ) -> Result<CommandsResponse> {
        let mut path = format!("/workspaces/{workspace}/commands");
        if let Some(project) = project {
            path.push_str(&format!("?project={project}"));
        }
        self.get(&path).await
    }

    /// Compact the context of a session.
    pub async fn compact(
        &self,
        session: SessionId,
        request: &CompactRequest,
    ) -> Result<CompactResponse> {
        self.post(&format!("/sessions/{session}/compact"), request)
            .await
    }

    /// The last stats of a session. `stats` is `None` until the first turn ended.
    pub async fn stats(&self, session: SessionId) -> Result<StatsResponse> {
        self.get(&format!("/sessions/{session}/stats")).await
    }

    /// Run a shell command of the user. The answer comes when the command ends.
    pub async fn bash(&self, session: SessionId, request: &BashRequest) -> Result<BashResponse> {
        self.post(&format!("/sessions/{session}/bash"), request)
            .await
    }

    /// Stop the shell command of the user.
    pub async fn abort_bash(&self, session: SessionId) -> Result<()> {
        let _: Empty = self
            .post(&format!("/sessions/{session}/bash/abort"), &Empty {})
            .await?;
        Ok(())
    }

    /// Remove the queued prompts. The answer has their texts.
    pub async fn clear_queue(&self, session: SessionId) -> Result<ClearQueueResponse> {
        self.post(&format!("/sessions/{session}/queue/clear"), &Empty {})
            .await
    }

    /// Stop the automatic retry.
    pub async fn abort_retry(&self, session: SessionId) -> Result<()> {
        let _: Empty = self
            .post(&format!("/sessions/{session}/retry/abort"), &Empty {})
            .await?;
        Ok(())
    }

    /// Export the session to an HTML file in the workspace.
    pub async fn export(&self, session: SessionId) -> Result<ExportResponse> {
        self.post(&format!("/sessions/{session}/export"), &Empty {})
            .await
    }

    /// Download the HTML export of a session.
    pub async fn export_html(&self, session: SessionId) -> Result<Vec<u8>> {
        let rb = self.request(Method::GET, &format!("/sessions/{session}/export.html"));
        Ok(self.send_raw(rb).await?.1)
    }

    /// Restart the idle pi process of a session. The answer is 409 while the agent runs.
    pub async fn reload(&self, session: SessionId) -> Result<()> {
        let _: Empty = self
            .post(&format!("/sessions/{session}/reload"), &Empty {})
            .await?;
        Ok(())
    }
}
