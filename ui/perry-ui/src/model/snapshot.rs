//! A plain copy of the store state for the views. The views read a snapshot, not the store.

use perry_client_core::{ClientStore, ConnectionStatus, ServerId, SessionKey};
use perry_protocol::{Project, Session, SessionId, SessionMarks, Workspace};
use std::collections::HashMap;

#[derive(Debug, Clone, PartialEq)]
pub struct ServerSnapshot {
    pub id: ServerId,
    pub name: String,
    pub base_url: String,
    pub status: ConnectionStatus,
    /// See `ServerInfo::connections`.
    pub connections: u64,
    pub workspaces: Vec<Workspace>,
    pub projects: Vec<Project>,
    pub sessions: Vec<Session>,
    /// The marks (settle and seen) of the signed-in user. A session with no entry has none.
    pub marks: HashMap<SessionId, SessionMarks>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Snapshot {
    pub servers: Vec<ServerSnapshot>,
}

impl Snapshot {
    /// Copy the state of all servers out of the store.
    pub fn read(store: &ClientStore) -> Self {
        let servers = store
            .servers()
            .into_iter()
            .map(|info| {
                let id = info.config.id;
                ServerSnapshot {
                    id,
                    name: info.config.name,
                    base_url: info.config.base_url,
                    status: info.status,
                    connections: info.connections,
                    workspaces: store.workspaces(id),
                    projects: store.projects(id),
                    sessions: store.server_sessions(id),
                    marks: store.session_marks(id),
                }
            })
            .collect();
        Self { servers }
    }

    pub fn server(&self, id: ServerId) -> Option<&ServerSnapshot> {
        self.servers.iter().find(|s| s.id == id)
    }

    pub fn session(&self, key: SessionKey) -> Option<&Session> {
        self.server(key.server)?
            .sessions
            .iter()
            .find(|s| s.id == key.id)
    }

    /// The names of the workspace and project of a session, if known.
    pub fn locate(&self, key: SessionKey) -> Option<(&Workspace, &Project)> {
        let server = self.server(key.server)?;
        let session = self.session(key)?;
        let ws = server
            .workspaces
            .iter()
            .find(|w| w.id == session.workspace_id)?;
        let project = server
            .projects
            .iter()
            .find(|p| p.id == session.project_id)?;
        Some((ws, project))
    }
}

/// The title to show for a session.
pub fn session_title(session: &Session) -> String {
    match session.title.as_deref().map(str::trim) {
        Some(t) if !t.is_empty() => t.to_owned(),
        _ => {
            let id = session.id.to_string();
            format!("Session {}", &id[id.len().saturating_sub(6)..])
        }
    }
}

/// A short text for a connection status.
pub fn status_label(status: &ConnectionStatus) -> String {
    match status {
        ConnectionStatus::Connecting => "Connecting".to_owned(),
        ConnectionStatus::Connected => "Connected".to_owned(),
        ConnectionStatus::Disconnected { attempt, error } => {
            format!("Offline (try {}): {error}", attempt + 1)
        }
        ConnectionStatus::AuthRequired => "Sign-in needed".to_owned(),
    }
}
