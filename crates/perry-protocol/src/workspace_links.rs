//! Workspace links (`docs/design-v9.md`, sections 3 and 5).
//!
//! A link joins two workspaces. Sessions in each workspace can then send messages to sessions
//! in the other workspace. This module holds all REST types of the link routes and the shape of
//! the message label, so that the server and the clients share one place.
//!
//! - `GET /workspaces/{ws}/links` answers [`List<WorkspaceLink>`](crate::rest::List).
//! - `POST /workspaces/{ws}/links` takes [`CreateWorkspaceLinkRequest`] and answers 201 with a
//!   [`WorkspaceLink`].
//! - `DELETE /workspaces/{ws}/links/{id}` answers 204.

use crate::Timestamp;
use crate::ids::{SessionId, UserId, WorkspaceId};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// `ApiError.code` of `POST /workspaces/{ws}/links`: the two workspaces are the same (HTTP 400).
pub const LINK_ERROR_SELF_LINK: &str = "self_link";

/// `ApiError.code` of `POST /workspaces/{ws}/links`: a link joins the two workspaces already
/// (HTTP 409).
pub const LINK_ERROR_ALREADY_LINKED: &str = "already_linked";

/// The custom type of the `custom_message` that a message from a linked workspace uses.
pub const WORKSPACE_MESSAGE_CUSTOM_TYPE: &str = "perry-workspace-message";

/// The other workspace of a link, as the caller sees it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkedWorkspace {
    pub id: WorkspaceId,
    pub name: String,
    pub slug: String,
}

/// One link, seen from the workspace in the path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceLink {
    /// The ID of the link. Use it in `DELETE /workspaces/{ws}/links/{id}`.
    pub id: String,
    /// The workspace on the other side of the link.
    pub workspace: LinkedWorkspace,
    pub created_by: UserId,
    pub created_at: Timestamp,
}

/// Body of `POST /workspaces/{ws}/links`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateWorkspaceLinkRequest {
    pub workspace_id: WorkspaceId,
}

/// The `details` of a `custom_message` with the type [`WORKSPACE_MESSAGE_CUSTOM_TYPE`]. Clients
/// use it for the label "From <workspace> / <session title>".
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkspaceMessageDetails {
    pub from_workspace_id: WorkspaceId,
    pub from_workspace_name: String,
    pub from_session_id: SessionId,
    pub from_title: String,
    /// The user for whom the message was sent. The server decides the exact form.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sent_by: Option<Value>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn id(n: u64) -> String {
        format!("018f6b2e-7c3a-7b1e-8a4d-{n:012x}")
    }

    #[test]
    fn a_link_has_the_shape_of_the_design() {
        let value = json!({
            "id": "link-1",
            "workspace": {"id": id(2), "name": "Fabrum", "slug": "fabrum"},
            "created_by": id(9),
            "created_at": "2026-12-04T10:00:00Z",
        });
        let link: WorkspaceLink = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(link.workspace.slug, "fabrum");
        assert_eq!(serde_json::to_value(&link).unwrap(), value);
    }

    #[test]
    fn the_create_request_has_one_field() {
        let request = CreateWorkspaceLinkRequest {
            workspace_id: id(2).parse().unwrap(),
        };
        assert_eq!(
            serde_json::to_value(&request).unwrap(),
            json!({"workspace_id": id(2)})
        );
    }

    #[test]
    fn the_details_of_a_message_decode_with_and_without_sent_by() {
        let mut value = json!({
            "from_workspace_id": id(2),
            "from_workspace_name": "Fabrum",
            "from_session_id": id(5),
            "from_title": "Fix the button",
        });
        let details: WorkspaceMessageDetails = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(details.sent_by, None);
        value["sent_by"] = json!(id(9));
        let details: WorkspaceMessageDetails = serde_json::from_value(value).unwrap();
        assert_eq!(details.sent_by, Some(json!(id(9))));
    }
}
