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
    /// The delegate sessions that the client knows (any parent). They are not in `sessions`.
    pub delegates: Vec<Session>,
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
                    delegates: store.server_delegates(id),
                    marks: store.session_marks(id),
                }
            })
            .collect();
        Self { servers }
    }

    pub fn server(&self, id: ServerId) -> Option<&ServerSnapshot> {
        self.servers.iter().find(|s| s.id == id)
    }

    /// A top-level session. A delegate is not here: see [`Snapshot::delegate`].
    pub fn session(&self, key: SessionKey) -> Option<&Session> {
        self.server(key.server)?
            .sessions
            .iter()
            .find(|s| s.id == key.id)
    }

    /// A delegate session.
    pub fn delegate(&self, key: SessionKey) -> Option<&Session> {
        self.server(key.server)?
            .delegates
            .iter()
            .find(|s| s.id == key.id)
    }

    /// A top-level session or a delegate session.
    pub fn any_session(&self, key: SessionKey) -> Option<&Session> {
        self.session(key).or_else(|| self.delegate(key))
    }

    /// The model of a session for display. A session with no model of its own (it uses the
    /// default model) shows the model of its parent, if the parent has one. Else the text is
    /// "default model". The stored value does not change.
    pub fn model_label(&self, key: SessionKey) -> String {
        let mut current = self.any_session(key);
        // A delegate has a top-level parent. The limit guards against a bad loop.
        for _ in 0..4 {
            let Some(session) = current else { break };
            if let Some(model) = session.model.as_deref().filter(|m| !m.is_empty()) {
                return model.to_owned();
            }
            current = session
                .parent_session_id
                .and_then(|p| self.any_session(SessionKey::new(key.server, p)));
        }
        "default model".to_owned()
    }

    /// The delegates of a session, oldest first.
    pub fn delegates_of(&self, parent: SessionKey) -> Vec<&Session> {
        let Some(server) = self.server(parent.server) else {
            return Vec::new();
        };
        let mut out: Vec<&Session> = server
            .delegates
            .iter()
            .filter(|s| s.parent_session_id == Some(parent.id))
            .collect();
        out.sort_by(|a, b| a.created_at.cmp(&b.created_at).then(a.id.cmp(&b.id)));
        out
    }

    /// The workspace and the project of a session, if known. A chat has no project.
    pub fn locate(&self, key: SessionKey) -> Option<(&Workspace, Option<&Project>)> {
        let server = self.server(key.server)?;
        let session = self.any_session(key)?;
        let ws = server
            .workspaces
            .iter()
            .find(|w| w.id == session.workspace_id)?;
        let project = match session.project_id {
            Some(id) => Some(server.projects.iter().find(|p| p.id == id)?),
            None => None,
        };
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::testutil::*;

    fn snap(parent_model: Option<&str>, own_model: Option<&str>, with_parent: bool) -> Snapshot {
        let mut srv = server(1, "a");
        let mut parent = session(10, 1, 1, "idle", "2026-01-01T00:00:00Z");
        parent.model = parent_model.map(str::to_owned);
        let mut child = session(20, 1, 1, "idle", "2026-01-01T00:00:00Z");
        child.model = own_model.map(str::to_owned);
        child.parent_session_id = Some(parent.id);
        if with_parent {
            srv.sessions = vec![parent];
        }
        srv.delegates = vec![child];
        Snapshot { servers: vec![srv] }
    }

    fn key(n: u64) -> SessionKey {
        SessionKey::new(ServerId(1), id(n).parse().unwrap())
    }

    #[test]
    fn a_delegate_shows_its_model_then_the_model_of_its_parent() {
        assert_eq!(
            snap(Some("p-model"), Some("own"), true).model_label(key(20)),
            "own"
        );
        assert_eq!(
            snap(Some("p-model"), None, true).model_label(key(20)),
            "p-model"
        );
        assert_eq!(snap(None, None, true).model_label(key(20)), "default model");
        // The parent is not known: no panic.
        assert_eq!(
            snap(Some("p-model"), None, false).model_label(key(20)),
            "default model"
        );
    }
}
