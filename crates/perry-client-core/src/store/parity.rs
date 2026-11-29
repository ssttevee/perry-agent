//! The pi parity commands of the store (design-v4 section 7.1).
//!
//! The commands that change nothing in the view (compact, bash, export) only call the server:
//! the result arrives as events. [`ClientStore::refresh_stats`] and
//! [`ClientStore::clear_queue`] also update the view.

use perry_protocol::{
    BashRequest, BashResponse, ClearQueueResponse, CommandsResponse, CompactRequest,
    CompactResponse, ExportResponse, ProjectId, SessionStats, WorkspaceId,
};

use super::{ClientStore, Inner};
use crate::error::Result;
use crate::ids::{ServerId, SessionKey};

impl Inner {
    /// Keep the stats of a session in its view. A stats event wins over this value only when
    /// it is newer, but both are "the last stats", so the later write wins.
    fn set_stats(&self, key: SessionKey, stats: Option<SessionStats>) {
        self.update_view(key, |v| v.parity.stats = stats);
    }
}

impl ClientStore {
    /// The slash commands of pi in a workspace, or in a project of it.
    pub async fn commands(
        &self,
        server: ServerId,
        workspace: WorkspaceId,
        project: Option<ProjectId>,
    ) -> Result<CommandsResponse> {
        let api = self.inner.require_api(server)?;
        api.commands(workspace, project).await
    }

    /// Compact the context of a session. `instructions` tell pi what to keep.
    pub async fn compact(
        &self,
        key: SessionKey,
        instructions: Option<String>,
    ) -> Result<CompactResponse> {
        let api = self.inner.require_api(key.server)?;
        api.compact(key.id, &CompactRequest { instructions }).await
    }

    /// Ask the server for the last stats of a session and keep them in the view. A session
    /// without stats keeps the stats that the view has.
    pub async fn refresh_stats(&self, key: SessionKey) -> Result<Option<SessionStats>> {
        let api = self.inner.require_api(key.server)?;
        let stats = api.stats(key.id).await?.stats;
        if stats.is_some() {
            self.inner.set_stats(key, stats.clone());
        }
        Ok(stats)
    }

    /// Run a shell command of the user. `exclude_from_context` is `true` for `!!cmd`. The
    /// answer comes when the command ends. The live output is in `view.parity.bash`. When the
    /// answer comes, the live output ends and the view has the finished message.
    pub async fn run_bash(
        &self,
        key: SessionKey,
        command: &str,
        exclude_from_context: bool,
    ) -> Result<BashResponse> {
        let api = self.inner.require_api(key.server)?;
        let events_before = self.inner.update_view(key, |v| v.begin_bash()).unwrap_or(0);
        let response = api
            .bash(
                key.id,
                &BashRequest {
                    command: command.to_owned(),
                    exclude_from_context,
                },
            )
            .await;
        let response = match response {
            Ok(response) => response,
            Err(e) => {
                // The request failed. Do not leave a live row that nothing will end.
                self.inner.update_view(key, |v| v.parity.end_bash());
                return Err(e);
            }
        };
        // The answer ends the command. Do not wait for an event that can be missing.
        let (output, exit_code) = (response.output.clone(), response.exit_code.map(i64::from));
        self.inner.update_view(key, |v| {
            v.finish_bash(events_before, command, &output, exit_code);
        });
        Ok(response)
    }

    /// Stop the shell command of the user.
    pub async fn abort_bash(&self, key: SessionKey) -> Result<()> {
        self.inner.require_api(key.server)?.abort_bash(key.id).await
    }

    /// Remove the queued prompts of a session. The answer has the texts, so the UI can put them
    /// back into the prompt box. The queue of the view is empty after the call.
    pub async fn clear_queue(&self, key: SessionKey) -> Result<ClearQueueResponse> {
        let api = self.inner.require_api(key.server)?;
        let cleared = api.clear_queue(key.id).await?;
        self.inner
            .update_view(key, |v| v.queue = Default::default());
        Ok(cleared)
    }

    /// Stop the automatic retry of a session.
    pub async fn abort_retry(&self, key: SessionKey) -> Result<()> {
        self.inner
            .require_api(key.server)?
            .abort_retry(key.id)
            .await
    }

    /// Export a session to an HTML file in the workspace.
    pub async fn export_session(&self, key: SessionKey) -> Result<ExportResponse> {
        self.inner.require_api(key.server)?.export(key.id).await
    }

    /// Download the HTML export of a session (the bytes of the file).
    pub async fn download_export(&self, key: SessionKey) -> Result<Vec<u8>> {
        self.inner
            .require_api(key.server)?
            .export_html(key.id)
            .await
    }

    /// Restart the idle pi process of a session, so that pi reads the new layers, packages and
    /// extensions. The call fails with a 409 error (code `busy`) while the agent runs.
    pub async fn reload_session(&self, key: SessionKey) -> Result<()> {
        self.inner.require_api(key.server)?.reload(key.id).await
    }
}
