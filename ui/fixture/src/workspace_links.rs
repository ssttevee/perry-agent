//! Workspace links in the fixture (design-v9 section 3, WI-144).
//!
//! The links belong to the fixture workspace (number 1). The rules follow the design: an owner
//! of both workspaces or an admin links (400 `self_link`, 404 for an unknown workspace, 409
//! `already_linked`). An owner of the fixture workspace or an admin removes a link. A change
//! sends `workspace_links_changed`. A test can make the routes answer 404, like an older server.

use super::{FixtureServer, Shared, St, authorized, id};
use axum::Router;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get};
use perry_protocol::client_ws::ServerMsg;
use serde_json::{Value, json};
use std::sync::Arc;

pub(crate) struct Links {
    /// The links of the fixture workspace: `(link id, number of the other workspace)`.
    pub(crate) items: Vec<(String, u64)>,
    made: u64,
    /// `false`: the routes answer 404, like a server before design v9.
    pub(crate) supported: bool,
    /// The `details` of the message that a prompt with "workspace message" makes. `None`: the
    /// details of a valid message from session 12.
    message_details: Option<Value>,
    /// Workspaces (numbers) whose session list answers 403: the user cannot view them.
    pub(crate) forbidden: Vec<u64>,
}

impl Default for Links {
    fn default() -> Self {
        Self {
            items: Vec::new(),
            made: 0,
            supported: true,
            message_details: None,
            forbidden: Vec::new(),
        }
    }
}

pub(crate) fn routes() -> Router<Arc<Shared>> {
    Router::new()
        .route("/api/v1/workspaces/{ws}/links", get(list).post(create))
        .route("/api/v1/workspaces/{ws}/links/{link}", delete(remove))
}

fn error(status: StatusCode, code: &str, message: &str) -> Response {
    (
        status,
        axum::Json(json!({"code": code, "message": message})),
    )
        .into_response()
}

fn unauthorized() -> Response {
    error(StatusCode::UNAUTHORIZED, "unauthorized", "sign in first")
}

fn not_found() -> Response {
    error(StatusCode::NOT_FOUND, "not_found", "no such route")
}

fn forbidden(message: &str) -> Response {
    error(StatusCode::FORBIDDEN, "forbidden", message)
}

/// The workspace with this number in the state: `(name, slug, my_role)`.
fn workspace(st: &super::State_, n: u64) -> Option<(String, String, Option<String>)> {
    st.workspaces
        .iter()
        .find(|w| w["id"] == id(n).as_str())
        .map(|w| {
            (
                w["name"].as_str().unwrap_or_default().to_owned(),
                w["slug"].as_str().unwrap_or_default().to_owned(),
                w["my_role"].as_str().map(str::to_owned),
            )
        })
}

fn link_json(st: &super::State_, link: &str, other: u64) -> Value {
    let (name, slug, _) = workspace(st, other).unwrap_or_default();
    json!({"id": link,
           "workspace": {"id": id(other), "name": name, "slug": slug},
           "created_by": id(super::settings::ME),
           "created_at": "2026-12-04T10:00:00Z"})
}

fn changed(sh: &Shared) {
    let _ = sh.tx.send(ServerMsg::WorkspaceLinksChanged {
        workspace_id: id(1).parse().unwrap(),
    });
}

async fn list(State(sh): St, h: HeaderMap, Path(ws): Path<String>) -> Response {
    if !authorized(&h) {
        return unauthorized();
    }
    let st = sh.state.lock().unwrap();
    if !st.links.supported {
        return not_found();
    }
    let items: Vec<Value> = if ws == id(1) {
        st.links
            .items
            .iter()
            .map(|(link, other)| link_json(&st, link, *other))
            .collect()
    } else {
        Vec::new()
    };
    axum::Json(json!({ "items": items })).into_response()
}

async fn create(
    State(sh): St,
    h: HeaderMap,
    Path(ws): Path<String>,
    axum::Json(req): axum::Json<Value>,
) -> Response {
    if !authorized(&h) {
        return unauthorized();
    }
    let mut st = sh.state.lock().unwrap();
    if !st.links.supported {
        return not_found();
    }
    if req["workspace_id"] == ws.as_str() {
        return error(
            StatusCode::BAD_REQUEST,
            "self_link",
            "a workspace cannot link to itself",
        );
    }
    let Some(other) = (2..=20).find(|n| req["workspace_id"] == id(*n).as_str()) else {
        return error(StatusCode::NOT_FOUND, "not_found", "workspace not found");
    };
    let Some((_, _, other_role)) = workspace(&st, other) else {
        return error(StatusCode::NOT_FOUND, "not_found", "workspace not found");
    };
    let admin = st.settings.is_admin;
    let owner_here = st.settings.role.as_deref() == Some("owner");
    if !admin && !(owner_here && other_role.as_deref() == Some("owner")) {
        return forbidden("you must be an owner of both workspaces");
    }
    if st.links.items.iter().any(|(_, o)| *o == other) {
        return error(
            StatusCode::CONFLICT,
            "already_linked",
            "the workspaces are linked already",
        );
    }
    st.links.made += 1;
    let link = format!("link-{}", st.links.made);
    st.links.items.push((link.clone(), other));
    let body = link_json(&st, &link, other);
    drop(st);
    changed(&sh);
    (StatusCode::CREATED, axum::Json(body)).into_response()
}

async fn remove(
    State(sh): St,
    h: HeaderMap,
    Path((_ws, link)): Path<(String, String)>,
) -> Response {
    if !authorized(&h) {
        return unauthorized();
    }
    let mut st = sh.state.lock().unwrap();
    if !st.links.supported {
        return not_found();
    }
    // An owner of either workspace removes a link.
    let owns_other = st
        .links
        .items
        .iter()
        .find(|(l, _)| *l == link)
        .and_then(|(_, n)| workspace(&st, *n))
        .is_some_and(|(_, _, role)| role.as_deref() == Some("owner"));
    if !st.settings.is_admin && st.settings.role.as_deref() != Some("owner") && !owns_other {
        return forbidden("you must be an owner of one of the workspaces");
    }
    let before = st.links.items.len();
    st.links.items.retain(|(l, _)| *l != link);
    if st.links.items.len() == before {
        return error(StatusCode::NOT_FOUND, "not_found", "link not found");
    }
    drop(st);
    changed(&sh);
    StatusCode::NO_CONTENT.into_response()
}

impl FixtureServer {
    /// Add a workspace (number 2 to 20) that the user can see, with the role of the user in it
    /// (`None` for an admin who is not a member). The server sends `workspace_updated`.
    pub fn add_other_workspace(&self, n: u64, name: &str, role: Option<&str>) {
        let workspace = json!({"id": id(n), "slug": name.to_lowercase(), "name": name,
            "owner_id": id(900), "runner_state": "stopped", "runner_image": null,
            "created_at": "2026-01-01T00:00:00Z", "archived_at": null, "my_role": role});
        self.shared
            .state
            .lock()
            .unwrap()
            .workspaces
            .push(workspace.clone());
        let _ = self.shared.tx.send(ServerMsg::WorkspaceUpdated {
            workspace: serde_json::from_value(workspace).unwrap(),
        });
    }

    /// Link the fixture workspace to workspace `n` (made with `add_other_workspace`), as
    /// another user did. The server sends `workspace_links_changed`.
    pub fn add_link(&self, n: u64) {
        {
            let mut st = self.shared.state.lock().unwrap();
            st.links.made += 1;
            let link = format!("link-{}", st.links.made);
            st.links.items.push((link, n));
        }
        changed(&self.shared);
    }

    /// Remove all links, as another user did. The server sends `workspace_links_changed`.
    pub fn clear_links(&self) {
        self.shared.state.lock().unwrap().links.items.clear();
        changed(&self.shared);
    }

    /// Make the link routes answer 404 (`false`), like a server before design v9.
    pub fn set_links_supported(&self, supported: bool) {
        self.shared.state.lock().unwrap().links.supported = supported;
    }

    /// Set the `details` of the message that a prompt with "workspace message" makes.
    pub fn set_workspace_message_details(&self, details: Value) {
        self.shared.state.lock().unwrap().links.message_details = Some(details);
    }

    /// Add a session to workspace `ws` (1 for the fixture workspace, 2 to 20 for a workspace of
    /// `add_other_workspace`). It has no project. Add the session before the workspace if the
    /// client must get it with the first list.
    pub fn add_session_in(&self, n: u64, ws: u64, title: &str, activity: &str) {
        let mut session = super::session_json(n, 1, title, "idle", activity);
        session["workspace_id"] = json!(id(ws));
        session["project_id"] = Value::Null;
        self.shared
            .state
            .lock()
            .unwrap()
            .sessions
            .push(session.clone());
        super::publish_session(&self.shared, &session);
    }

    /// Make the session list of workspace `ws` answer 403 (`true`), or answer again.
    pub fn set_workspace_forbidden(&self, ws: u64, forbidden: bool) {
        let mut st = self.shared.state.lock().unwrap();
        st.links.forbidden.retain(|n| *n != ws);
        if forbidden {
            st.links.forbidden.push(ws);
        }
    }

    /// The numbers of the workspaces that the fixture workspace links to, in order.
    pub fn linked_workspaces(&self) -> Vec<u64> {
        self.shared
            .state
            .lock()
            .unwrap()
            .links
            .items
            .iter()
            .map(|(_, n)| *n)
            .collect()
    }
}

/// Called by the scripted run. A prompt with "workspace message" gets a `custom_message` of the
/// type `perry-workspace-message` (design v9 section 5), as if a linked workspace sent it.
pub(crate) fn emit_message(sh: &Shared, sid: &str, text: &str) {
    if !text.contains("workspace message") {
        return;
    }
    let details = sh
        .state
        .lock()
        .unwrap()
        .links
        .message_details
        .clone()
        .unwrap_or_else(|| {
            json!({"from_workspace_id": id(2), "from_workspace_name": "Fabrum",
                   "from_session_id": id(12), "from_title": "Old title",
                   "sent_by": id(super::settings::ME)})
        });
    super::emit(
        sh,
        sid,
        json!({"type": "message_end", "message": {"role": "custom",
            "customType": "perry-workspace-message",
            "content": "Message from session \"Old title\" in workspace \"Fabrum\".\n\nPlease update the **button**.",
            "display": true, "details": details, "timestamp": super::clock()}}),
    );
}
