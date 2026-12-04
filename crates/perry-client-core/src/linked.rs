//! The sessions of the linked workspaces (WI-148, design v9 section 10.4).
//!
//! The link picker of the prompt box lists the threads of the own workspace and of each
//! workspace that a link joins to it. This part loads the links of a workspace
//! (`GET /workspaces/{ws}/links`) and the session list of each linked workspace. The lists stay
//! apart from the session lists of the store, so the sidebar does not change.
//!
//! - A server that has no links route (404) gives no groups.
//! - A linked workspace that the user cannot view (403 or 404), or whose list fails, gives no
//!   group. The other groups stay.
//! - A new load replaces the groups of the workspace. A slow old answer does not replace the
//!   answer of a newer load.
//! - [`ClientStore::refresh_linked_workspaces`] loads the groups. After the first load, a
//!   `workspace_links_changed` event or a local change of the links loads them again.

use std::sync::Arc;

use perry_protocol::workspace_links::LinkedWorkspace;
use perry_protocol::{Project, Session, WorkspaceId};

use crate::ids::ServerId;
use crate::store::{Change, ClientStore, Inner};
use crate::{Error, Result};

/// A linked workspace and its sessions.
#[derive(Debug, Clone, PartialEq)]
pub struct LinkedGroup {
    pub workspace: LinkedWorkspace,
    pub sessions: Vec<Session>,
    /// The projects of the workspace, for the project names of the sessions. Empty when the
    /// user cannot list them.
    pub projects: Vec<Project>,
}

/// The groups of one workspace and the number of the newest load.
#[derive(Debug, Default)]
pub(crate) struct LinkedState {
    ticket: u64,
    groups: Vec<LinkedGroup>,
}

impl Inner {
    /// Load the groups of `workspace`. Returns an error only when the links request fails for
    /// a reason other than 404. The old groups stay in that case.
    pub(crate) async fn refresh_linked(
        &self,
        server: ServerId,
        workspace: WorkspaceId,
    ) -> Result<()> {
        let api = self.require_api(server)?;
        let ticket = {
            let mut all = self.linked.lock().unwrap();
            let state = all.entry((server, workspace)).or_default();
            state.ticket += 1;
            state.ticket
        };
        let links = match api.workspace_links(workspace).await {
            Ok(links) => links,
            // An old server has no links route.
            Err(Error::Api { status: 404, .. }) => Vec::new(),
            Err(e) => return Err(e),
        };
        let mut groups = Vec::new();
        for link in links {
            match api.sessions(link.workspace.id).await {
                Ok(sessions) => {
                    // The names are a help only: a failure gives no names.
                    let projects = api.projects(link.workspace.id).await.unwrap_or_default();
                    groups.push(LinkedGroup {
                        workspace: link.workspace,
                        sessions,
                        projects,
                    });
                }
                Err(Error::Api {
                    status: 403 | 404, ..
                }) => {}
                Err(e) => tracing::warn!("linked workspace sessions failed: {e}"),
            }
        }
        groups.sort_by_key(|g| g.workspace.name.to_lowercase());
        let applied = {
            let mut all = self.linked.lock().unwrap();
            match all.get_mut(&(server, workspace)) {
                Some(state) if state.ticket == ticket => {
                    let changed = state.groups != groups;
                    state.groups = groups;
                    changed
                }
                _ => false,
            }
        };
        if applied {
            self.notify(Change::WorkspaceLinks(server, workspace));
        }
        Ok(())
    }

    /// Load the groups again when the client loaded them before. Else do nothing.
    pub(crate) fn spawn_refresh_linked(self: &Arc<Self>, server: ServerId, workspace: WorkspaceId) {
        if !self
            .linked
            .lock()
            .unwrap()
            .contains_key(&(server, workspace))
        {
            return;
        }
        let inner = self.clone();
        crate::rt::spawn(async move {
            if let Err(e) = inner.refresh_linked(server, workspace).await {
                tracing::warn!("linked workspaces reload failed: {e}");
            }
        });
    }
}

impl ClientStore {
    /// Load the links of `workspace` and the sessions of the linked workspaces. The picker
    /// calls it when it opens. Later changes of the links load the groups again.
    pub async fn refresh_linked_workspaces(
        &self,
        server: ServerId,
        workspace: WorkspaceId,
    ) -> Result<()> {
        self.inner.refresh_linked(server, workspace).await
    }

    /// The groups that the last load found, sorted by workspace name. Empty before the first
    /// load.
    pub fn linked_groups(&self, server: ServerId, workspace: WorkspaceId) -> Vec<LinkedGroup> {
        self.inner
            .linked
            .lock()
            .unwrap()
            .get(&(server, workspace))
            .map(|s| s.groups.clone())
            .unwrap_or_default()
    }
}
