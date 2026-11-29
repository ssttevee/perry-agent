//! Builders for test data.

use super::snapshot::{ServerSnapshot, Snapshot};
use perry_client_core::{ConnectionStatus, ServerId};
use perry_protocol::{Project, Session, Workspace};
use serde_json::{Value, json};

pub fn id(n: u64) -> String {
    format!("0190a000-0000-7000-8000-{n:012}")
}

pub fn workspace(n: u64, name: &str) -> Workspace {
    serde_json::from_value(json!({
        "id": id(n), "slug": name, "name": name, "owner_id": id(900),
        "runner_state": "running", "created_at": "2026-01-01T00:00:00Z"
    }))
    .unwrap()
}

pub fn project(n: u64, ws: u64, name: &str) -> Project {
    serde_json::from_value(json!({
        "id": id(n), "workspace_id": id(ws), "slug": name, "name": name,
        "default_branch": "main", "path": "/ws/p", "created_at": "2026-01-01T00:00:00Z"
    }))
    .unwrap()
}

pub fn session_value(n: u64, ws: u64, p: u64, status: &str, activity: &str) -> Value {
    json!({
        "id": id(n), "workspace_id": id(ws), "project_id": id(p), "cwd": "/ws/p",
        "status": status, "trigger": "manual", "created_at": "2026-01-01T00:00:00Z",
        "last_activity_at": activity, "cost_usd": 0.0, "tokens_in": 0, "tokens_out": 0
    })
}

pub fn session(n: u64, ws: u64, p: u64, status: &str, activity: &str) -> Session {
    serde_json::from_value(session_value(n, ws, p, status, activity)).unwrap()
}

pub fn server(sid: u64, name: &str) -> ServerSnapshot {
    ServerSnapshot {
        id: ServerId(sid),
        name: name.to_owned(),
        base_url: format!("http://{name}.test"),
        status: ConnectionStatus::Connected,
        connections: 1,
        workspaces: vec![],
        projects: vec![],
        sessions: vec![],
        delegates: vec![],
        marks: Default::default(),
    }
}

/// Two servers. Both have a session with the same protocol ID (`10`).
pub fn two_servers() -> Snapshot {
    let mut a = server(1, "alpha");
    a.workspaces = vec![workspace(1, "team"), workspace(2, "solo")];
    a.projects = vec![
        project(1, 1, "api"),
        project(2, 1, "web"),
        project(3, 2, "tools"),
    ];
    a.sessions = vec![
        session(10, 1, 1, "idle", "2026-03-01T00:00:00Z"),
        session(11, 1, 1, "running", "2026-03-03T00:00:00Z"),
        session(12, 1, 2, "waiting_ui", "2026-03-02T00:00:00Z"),
    ];
    let mut b = server(2, "beta");
    b.workspaces = vec![workspace(1, "ops")];
    b.projects = vec![project(1, 1, "infra")];
    b.sessions = vec![session(10, 1, 1, "idle", "2026-03-04T00:00:00Z")];
    Snapshot {
        servers: vec![a, b],
    }
}
