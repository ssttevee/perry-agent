//! Input checks and request building for the dialogs.

use super::snapshot::Snapshot;
use perry_client_core::ServerId;
use perry_protocol::rest::{CreateChatRequest, CreateSessionRequest};
use perry_protocol::{Project, SessionMode, WorkspaceId};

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
    pub workspace: WorkspaceId,
    /// The project name. The list shows one workspace, so no server or workspace name is added.
    pub label: String,
    pub project: Project,
}

/// The projects of one workspace. Archived workspaces and projects are left out.
pub fn workspace_project_choices(
    snap: &Snapshot,
    server: ServerId,
    workspace: WorkspaceId,
) -> Vec<ProjectChoice> {
    project_choices(snap)
        .into_iter()
        .filter(|c| c.server == server && c.workspace == workspace)
        .collect()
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
                    workspace: ws.id,
                    label: p.name.clone(),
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

/// The fields of the draft session that go into the create request.
pub struct DraftFields<'a> {
    pub mode: SessionMode,
    pub base_branch: &'a str,
    pub model: &'a str,
    pub thinking: Option<&'a str>,
    pub prompt: &'a str,
    /// The idempotency key of the draft. The draft makes it once and reuses it for each retry.
    pub client_request_id: &'a str,
    /// The threads that the first prompt links (WI-072).
    pub links: &'a [perry_protocol::SessionId],
    /// The ids of the uploaded files of the first prompt (WI-071).
    pub attachments: &'a [String],
    /// Make a private session (design v10 section 2). The caller sets it only when the
    /// server has private sessions.
    pub private: bool,
}

/// Build the request. A base branch only applies to a worktree.
pub fn build_session_request(fields: &DraftFields) -> CreateSessionRequest {
    CreateSessionRequest {
        mode: fields.mode,
        base_branch: if fields.mode == SessionMode::Worktree {
            some(fields.base_branch)
        } else {
            None
        },
        title: None,
        model: some(fields.model),
        prompt: some(fields.prompt),
        links: fields.links.to_vec(),
        thinking: fields.thinking.map(str::to_owned),
        client_request_id: Some(fields.client_request_id.to_owned()),
        attachments: fields.attachments.to_vec(),
        private: fields.private,
    }
}

/// Build the request of a chat. A chat has no mode and no base branch.
pub fn build_chat_request(fields: &DraftFields) -> CreateChatRequest {
    CreateChatRequest {
        title: None,
        model: some(fields.model),
        prompt: some(fields.prompt),
        links: fields.links.to_vec(),
        thinking: fields.thinking.map(str::to_owned),
        client_request_id: Some(fields.client_request_id.to_owned()),
        attachments: fields.attachments.to_vec(),
        private: fields.private,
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
        assert_eq!(c[0].label, "api");
        assert_eq!(c[3].server, ServerId(2));
    }

    #[test]
    fn a_workspace_list_has_only_its_projects_by_name() {
        let snap = two_servers();
        let all = project_choices(&snap);
        let one = workspace_project_choices(&snap, all[0].server, all[0].workspace);
        assert!(!one.is_empty() && one.len() < all.len());
        assert!(
            one.iter()
                .all(|c| c.server == all[0].server && c.workspace == all[0].workspace)
        );
        assert!(one.iter().all(|c| !c.label.contains(" / ")));
    }

    #[test]
    fn request_drops_empty_fields_and_the_base_of_a_checkout() {
        let mut f = DraftFields {
            mode: SessionMode::Worktree,
            base_branch: " dev ",
            model: " ",
            thinking: Some("high"),
            prompt: "do it\n",
            client_request_id: "r1",
            links: &[],
            attachments: &[],
            private: false,
        };
        let r = build_session_request(&f);
        assert_eq!(r.base_branch.as_deref(), Some("dev"));
        assert!(r.model.is_none());
        assert_eq!(r.prompt.as_deref(), Some("do it"));
        assert_eq!(r.thinking.as_deref(), Some("high"));
        assert_eq!(r.client_request_id.as_deref(), Some("r1"));
        f.mode = SessionMode::Checkout;
        f.model = "m";
        f.thinking = None;
        let r = build_session_request(&f);
        assert!(r.base_branch.is_none());
        assert_eq!(r.model.as_deref(), Some("m"));
        assert!(r.thinking.is_none());
    }

    #[test]
    fn links_and_files_go_into_both_requests() {
        let link: perry_protocol::SessionId = id(5).parse().unwrap();
        let files = vec!["att-1".to_owned()];
        let f = DraftFields {
            mode: SessionMode::Checkout,
            base_branch: "",
            model: "",
            thinking: None,
            prompt: "go",
            client_request_id: "r1",
            links: &[link],
            attachments: &files,
            private: false,
        };
        let r = build_session_request(&f);
        assert_eq!(
            (r.links.clone(), r.attachments.clone()),
            (vec![link], files.clone())
        );
        let c = build_chat_request(&f);
        assert_eq!((c.links, c.attachments), (vec![link], files));
    }

    #[test]
    fn the_private_choice_goes_into_both_requests() {
        let mut f = DraftFields {
            mode: SessionMode::Checkout,
            base_branch: "",
            model: "",
            thinking: None,
            prompt: "go",
            client_request_id: "r1",
            links: &[],
            attachments: &[],
            private: true,
        };
        assert!(build_session_request(&f).private);
        assert!(build_chat_request(&f).private);
        f.private = false;
        assert!(!build_session_request(&f).private);
        assert!(!build_chat_request(&f).private);
    }
}
