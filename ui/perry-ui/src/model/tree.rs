//! The sidebar tree: Server → Workspace → Project → Session.

use super::snapshot::{Snapshot, session_title};
use perry_client_core::{ServerId, SessionKey};
use perry_protocol::{ProjectId, SessionStatus, WorkspaceId};
use std::collections::HashSet;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NodeId {
    Server(ServerId),
    Workspace(ServerId, WorkspaceId),
    Project(ServerId, ProjectId),
    Session(SessionKey),
}

#[derive(Debug, Clone, PartialEq)]
pub struct TreeRow {
    pub depth: usize,
    pub node: NodeId,
    pub label: String,
    /// Set for session rows.
    pub status: Option<SessionStatus>,
    pub expandable: bool,
    pub expanded: bool,
}

/// Build the visible rows. A node in `collapsed` hides its children.
pub fn build_tree(
    snap: &Snapshot,
    collapsed: &HashSet<NodeId>,
    show_archived: bool,
) -> Vec<TreeRow> {
    let mut rows = Vec::new();
    for server in &snap.servers {
        let node = NodeId::Server(server.id);
        let expanded = !collapsed.contains(&node);
        rows.push(TreeRow {
            depth: 0,
            node,
            label: server.name.clone(),
            status: None,
            expandable: true,
            expanded,
        });
        if !expanded {
            continue;
        }
        for ws in server.workspaces.iter().filter(|w| w.archived_at.is_none()) {
            let node = NodeId::Workspace(server.id, ws.id);
            let expanded = !collapsed.contains(&node);
            rows.push(TreeRow {
                depth: 1,
                node,
                label: ws.name.clone(),
                status: None,
                expandable: true,
                expanded,
            });
            if !expanded {
                continue;
            }
            for project in server
                .projects
                .iter()
                .filter(|p| p.workspace_id == ws.id && p.archived_at.is_none())
            {
                let node = NodeId::Project(server.id, project.id);
                let expanded = !collapsed.contains(&node);
                rows.push(TreeRow {
                    depth: 2,
                    node,
                    label: project.name.clone(),
                    status: None,
                    expandable: true,
                    expanded,
                });
                if !expanded {
                    continue;
                }
                let mut sessions: Vec<_> = server
                    .sessions
                    .iter()
                    .filter(|s| s.project_id == project.id)
                    .filter(|s| show_archived || s.archived_at.is_none())
                    .collect();
                // Times are UTC RFC 3339 text, so text order is time order.
                sessions.sort_by(|a, b| {
                    let act = |s: &perry_protocol::Session| {
                        s.last_activity_at
                            .clone()
                            .unwrap_or_else(|| s.created_at.clone())
                    };
                    act(b).cmp(&act(a)).then(a.id.cmp(&b.id))
                });
                for s in sessions {
                    rows.push(TreeRow {
                        depth: 3,
                        node: NodeId::Session(SessionKey::new(server.id, s.id)),
                        label: session_title(s),
                        status: Some(s.status),
                        expandable: false,
                        expanded: false,
                    });
                }
            }
        }
    }
    rows
}

/// Flip a node between collapsed and expanded.
pub fn toggle(collapsed: &mut HashSet<NodeId>, node: NodeId) {
    if !collapsed.remove(&node) {
        collapsed.insert(node);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::testutil::*;

    #[test]
    fn builds_four_levels_with_servers_kept_apart() {
        let snap = two_servers();
        let rows = build_tree(&snap, &HashSet::new(), false);
        let depth_labels: Vec<_> = rows.iter().map(|r| (r.depth, r.label.as_str())).collect();
        assert_eq!(depth_labels[0], (0, "alpha"));
        assert_eq!(depth_labels[1], (1, "team"));
        assert_eq!(depth_labels[2], (2, "api"));
        // Newest activity first inside a project.
        assert_eq!(
            rows[3].node,
            NodeId::Session(SessionKey::new(ServerId(1), id(11).parse().unwrap()))
        );
        // The same protocol ID on the second server is a different node.
        let same: Vec<_> = rows
            .iter()
            .filter(|r| matches!(r.node, NodeId::Session(k) if k.id == id(10).parse().unwrap()))
            .map(|r| r.node)
            .collect();
        assert_eq!(same.len(), 2);
        assert_ne!(same[0], same[1]);
    }

    #[test]
    fn collapsing_hides_children() {
        let snap = two_servers();
        let mut collapsed = HashSet::new();
        toggle(&mut collapsed, NodeId::Server(ServerId(1)));
        let rows = build_tree(&snap, &collapsed, false);
        assert_eq!(rows[0].label, "alpha");
        assert!(!rows[0].expanded);
        assert_eq!(rows[1].label, "beta");
        toggle(&mut collapsed, NodeId::Server(ServerId(1)));
        assert!(collapsed.is_empty());
    }

    #[test]
    fn archived_sessions_are_hidden_unless_asked() {
        let mut snap = two_servers();
        snap.servers[0].sessions[0].archived_at = Some("2026-04-01T00:00:00Z".into());
        let count = |show| {
            build_tree(&snap, &HashSet::new(), show)
                .iter()
                .filter(|r| r.status.is_some())
                .count()
        };
        assert_eq!(count(false), 3);
        assert_eq!(count(true), 4);
    }
}
