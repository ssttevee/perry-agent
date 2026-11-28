//! Input checks and request building for the dialogs.

use super::snapshot::Snapshot;
use perry_client_core::ServerId;
use perry_protocol::rest::CreateSessionRequest;
use perry_protocol::{Project, SessionMode};

/// Clean a server URL: trim it, require `http://` or `https://`, and drop trailing slashes.
pub fn normalize_server_url(input: &str) -> Result<String, &'static str> {
    let url = input.trim().trim_end_matches('/');
    let Some(rest) = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
    else {
        return Err("The URL must start with http:// or https://");
    };
    if rest.is_empty() || rest.contains(char::is_whitespace) {
        return Err("The URL is not valid");
    }
    Ok(url.to_owned())
}

/// A name for a server when the user gives none: the host of the URL.
pub fn default_server_name(url: &str) -> String {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .unwrap_or(url);
    rest.split('/').next().unwrap_or(rest).to_owned()
}

/// A project where a new session can start.
#[derive(Debug, Clone, PartialEq)]
pub struct ProjectChoice {
    pub server: ServerId,
    pub label: String,
    pub project: Project,
}

/// All projects of all servers. Archived workspaces and projects are left out.
pub fn project_choices(snap: &Snapshot) -> Vec<ProjectChoice> {
    let mut out = Vec::new();
    for server in &snap.servers {
        for ws in server.workspaces.iter().filter(|w| w.archived_at.is_none()) {
            for p in server
                .projects
                .iter()
                .filter(|p| p.workspace_id == ws.id && p.archived_at.is_none())
            {
                out.push(ProjectChoice {
                    server: server.id,
                    label: format!("{} / {} / {}", server.name, ws.name, p.name),
                    project: p.clone(),
                });
            }
        }
    }
    out
}

fn some(text: &str) -> Option<String> {
    let t = text.trim();
    (!t.is_empty()).then(|| t.to_owned())
}

/// Build the request. A base branch only applies to a worktree.
pub fn build_session_request(
    mode: SessionMode,
    base_branch: &str,
    title: &str,
    model: &str,
    prompt: &str,
) -> CreateSessionRequest {
    CreateSessionRequest {
        mode,
        base_branch: if mode == SessionMode::Worktree {
            some(base_branch)
        } else {
            None
        },
        title: some(title),
        model: some(model),
        prompt: some(prompt),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::testutil::*;

    #[test]
    fn urls() {
        assert_eq!(
            normalize_server_url(" https://a.test/ ").unwrap(),
            "https://a.test"
        );
        assert_eq!(
            normalize_server_url("http://127.0.0.1:8080//").unwrap(),
            "http://127.0.0.1:8080"
        );
        assert!(normalize_server_url("a.test").is_err());
        assert!(normalize_server_url("https://").is_err());
        assert!(normalize_server_url("https://a b").is_err());
        assert_eq!(
            default_server_name("https://perry.a.test/x"),
            "perry.a.test"
        );
    }

    #[test]
    fn choices_cover_all_servers() {
        let c = project_choices(&two_servers());
        assert_eq!(c.len(), 4);
        assert_eq!(c[0].label, "alpha / team / api");
        assert_eq!(c[3].server, ServerId(2));
    }

    #[test]
    fn request_drops_empty_fields_and_the_base_of_a_checkout() {
        let r = build_session_request(SessionMode::Worktree, " dev ", " ", "m", "do it\n");
        assert_eq!(r.base_branch.as_deref(), Some("dev"));
        assert!(r.title.is_none());
        assert_eq!(r.prompt.as_deref(), Some("do it"));
        let r = build_session_request(SessionMode::Checkout, "dev", "t", "", "");
        assert!(r.base_branch.is_none());
        assert_eq!(r.title.as_deref(), Some("t"));
        assert!(r.model.is_none() && r.prompt.is_none());
    }
}
