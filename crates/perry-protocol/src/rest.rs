//! REST request and response bodies (design section 14).
//!
//! All paths start with `/api/v1`. IDs in the path are not repeated in the body.
//! Query types are for the query string. Optional fields can be missing.
//! Empty success bodies use [`Empty`] (`{}`).

use crate::ids::*;
use crate::model::*;
use crate::{PROTOCOL_VERSION, Timestamp};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Empty JSON object `{}`. Used as the body of `POST` and `DELETE` that return nothing.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Empty {}

/// Body of every error response (HTTP status 4xx or 5xx).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiError {
    /// Stable machine code, for example `not_found`, `forbidden` or `invalid_request`.
    pub code: String,
    pub message: String,
}

/// Response of a list endpoint.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct List<T> {
    pub items: Vec<T>,
}

/// Response of `GET /workspaces/{ws}/sessions`. The form is the one of [`List`] with one more
/// field (design v10 section 2.2).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionList {
    pub items: Vec<crate::Session>,
    /// Only for an instance admin: the number of private sessions of other users that match the
    /// query and are not in `items`. 0 for all other users.
    #[serde(default, skip_serializing_if = "is_zero_count")]
    pub hidden_private: u64,
}

fn is_zero_count(n: &u64) -> bool {
    *n == 0
}

// ---- self-update (WI-114) ----

/// One update of the Perry stack (design v8 section 7). `state` is `pulling`, `started`, `done`,
/// `rolled_back` or `failed`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateInfo {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tag: Option<String>,
    pub state: String,
    /// Why the update was rolled back or failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    pub from_server_image: String,
    pub to_server_image: String,
    pub from_workspace_image: String,
    pub to_workspace_image: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    pub created_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<String>,
    /// The path of the updater log on the host of the stack.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub log_path: Option<String>,
}

/// Body of `POST /admin/update`. Give a `tag`, or the three images. An image that is not given
/// comes from the tag.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StartUpdateRequest {
    /// A tag, or a full server image name (a value with `/` or `:`). A tag pulls the images. A
    /// server image name uses the local image and pulls only when it is missing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tag: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_image: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_image: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub executor_image: Option<String>,
    /// The session that gets the result prompt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
}

/// Body of `POST /admin/images/load` (WI-172): copy images from the Docker of a workspace into
/// the Docker of the host.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoadImagesRequest {
    /// The id of the workspace whose container has the images.
    pub workspace: String,
    /// The image names in the Docker of the workspace, for example `perry-server:dev-1a2b3c4`.
    pub images: Vec<String>,
}

/// One image that `POST /admin/images/load` copied.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoadedImageInfo {
    pub name: String,
    /// The image ID in the Docker of the host.
    pub id: String,
}

/// Response of `POST /admin/images/load`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoadImagesResponse {
    pub images: Vec<LoadedImageInfo>,
}

/// Response of `GET /admin/updates`: the newest update first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateList {
    pub items: Vec<UpdateInfo>,
}

// ---- auth and meta ----

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClientKind {
    Web,
    Desktop,
    /// A web client on another origin (the hosted client). It needs PKCE.
    Hosted,
}

/// Query of `GET /auth/login`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoginQuery {
    pub client: ClientKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub redirect: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
    /// The PKCE challenge (S256). Required for `client=hosted`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code_challenge: Option<String>,
}

/// Query of `GET /auth/callback`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallbackQuery {
    pub code: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
}

/// Body of `POST /auth/token`. The desktop client sends the one-time code.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenRequest {
    pub code: String,
    /// A name for the token, for example the host name of the desktop.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The PKCE verifier. Required for a code from `client=hosted`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code_verifier: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenResponse {
    /// Use as `Authorization: Bearer <token>`.
    pub token: String,
    pub expires_at: Option<Timestamp>,
    pub user: User,
}

/// Response of `GET /me`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MeResponse {
    pub user: User,
}

/// Response of `GET /version`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VersionResponse {
    /// Always `perry`.
    pub service: String,
    /// The server crate version.
    pub version: String,
    /// The value of [`PROTOCOL_VERSION`].
    pub protocol: u32,
    /// True when this server serves a web client at its own origin.
    #[serde(default)]
    pub web_client: bool,
    /// The build id: `<version>+<git sha>`, with `.dirty` for a checkout with changes. An old
    /// server does not send it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build: Option<String>,
    /// True when the server has private sessions (design v10). An old server does not send it.
    /// A client shows the "Private" switch only when it is true, because an old server would
    /// ignore `private` on create and make a shared session.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub private_sessions: bool,
}

impl VersionResponse {
    pub fn new(version: impl Into<String>) -> Self {
        Self {
            service: "perry".to_owned(),
            version: version.into(),
            protocol: PROTOCOL_VERSION,
            web_client: false,
            build: None,
            private_sessions: false,
        }
    }
}

// ---- workspaces, members, projects ----

/// Body of `POST /workspaces`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateWorkspaceRequest {
    pub slug: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runner_image: Option<String>,
    /// Only an instance admin can set another owner.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_id: Option<UserId>,
}

/// Body of `PATCH /workspaces/{ws}`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateWorkspaceRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runner_image: Option<String>,
    /// The image of the workspace. Only an instance admin can set it. An empty string clears
    /// it, so that the workspace uses `[docker] workspace_image` again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_override: Option<String>,
    /// The CPU limit, for example `"3.5"`. Only an instance admin can set it. An empty string
    /// clears it. A change takes effect when the workspace container is created again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpus_override: Option<String>,
    /// The memory limit, for example `"12g"`. Only an instance admin can set it. An empty string
    /// clears it. A change takes effect when the workspace container is created again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_override: Option<String>,
    /// `true` archives the workspace. `false` restores it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived: Option<bool>,
    /// Continue the turns that a restart stopped (design v8 section 4).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_continue: Option<bool>,
}

/// Body of `POST /workspaces/{ws}/members`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AddMemberRequest {
    pub user_id: UserId,
    pub role: Role,
}

/// Body of `PATCH /workspaces/{ws}/members/{user}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateMemberRequest {
    pub role: Role,
}

/// Body of `POST /workspaces/{ws}/projects`.
///
/// With `git_url` the runner clones the repository. Without it, the runner runs `git init`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateProjectRequest {
    pub slug: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_branch: Option<String>,
}

/// Body of `PATCH /projects/{p}`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateProjectRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived: Option<bool>,
}

/// Answer of `POST /projects/{p}/initial-commit`.
///
/// `created` is `false` if the project already had a commit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct InitialCommitResponse {
    pub created: bool,
}

/// A branch of a project repository (`GET /projects/{p}/branches`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BranchItem {
    /// The short name. A remote-tracking branch has its remote in the name (`origin/main`).
    pub name: String,
    pub remote: bool,
}

/// Query of `GET /projects/{p}/branches`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BranchesQuery {
    /// Keep the branches whose name contains this text (not case sensitive).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub q: Option<String>,
    /// The most branches in the answer. The default and the maximum are 50.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

// ---- sessions ----

/// One prompt of a session with its sender (`GET /sessions/{s}/prompts`), oldest first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionPromptItem {
    pub user_id: UserId,
    /// The display name of the sender. The email if the user has no name. `None` if neither
    /// is known.
    pub display_name: Option<String>,
    pub kind: PromptBehavior,
    pub sent_at: Timestamp,
    /// The text that pi got. When the prompt has files, it ends with the block
    /// [`ATTACHED_FILES_HEADING`] (the UI matches this text to the user message of the
    /// transcript, so it is the same text).
    pub text: String,
    /// The files of the prompt, in order (WI-071). The UI shows them as file chips.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<AttachmentInfo>,
}

/// The heading of the block that the server adds to a prompt with files: the text, then an
/// empty line, then this heading and one line for each file:
/// `- <path> (name: <name>, <size> bytes, <mime>)`. A prompt with no text has the block only.
pub const ATTACHED_FILES_HEADING: &str = "Attached files:";

/// An uploaded file (`POST /workspaces/{ws}/attachments`, and the files of a prompt).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttachmentInfo {
    pub id: String,
    pub name: String,
    pub size: u64,
    pub mime: String,
    /// The absolute path of the file in the runner. Pi can read it.
    pub path: String,
}

/// Query of `POST /workspaces/{ws}/attachments`. The body is the raw bytes of the file.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UploadAttachmentQuery {
    /// The file name (at most 200 bytes, no control characters). A path is cut to its last
    /// part.
    pub name: String,
    /// The media type, for example `text/plain`. The default is `application/octet-stream`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mime: Option<String>,
}

/// Query of `GET /users`: a part of a name or an email.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchUsersQuery {
    #[serde(default)]
    pub query: String,
}

/// Query of `GET /workspaces/{ws}/sessions`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListSessionsQuery {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<ProjectId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<SessionStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trigger: Option<SessionTrigger>,
    /// `true` shows archived sessions only. Missing or `false` shows active sessions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived: Option<bool>,
    /// Only the children (delegates and side chats) of this session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<SessionId>,
    /// `true` also lists delegate sessions. Without it (and without `parent`) they are left out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub include_delegates: Option<bool>,
}

/// Body of `PUT /sessions/{s}/marks`. A missing field keeps its value.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PutSessionMarks {
    /// `true` settles the session. `false` unsettles it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settled: Option<bool>,
    /// `true` marks the session as seen. `false` clears the seen state.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seen: Option<bool>,
}

/// Body of `PUT /sessions/{s}/panel-tabs`. The server stores `tabs` when `rev` is the current
/// revision. Otherwise it answers 409 with the current [`PanelTabs`] as the body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PutPanelTabs {
    pub tabs: Vec<PanelTab>,
    /// The revision that the client knows. 0 for a session with no stored list.
    pub rev: u64,
}

/// Body of `POST /projects/{p}/sessions`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateSessionRequest {
    pub mode: SessionMode,
    /// Base branch for a worktree. The default is the project default branch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Model ID. The default is the pi default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// First prompt. The server sends it when the session starts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    /// Threads that the first prompt links (WI-072).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<SessionId>,
    /// Thinking level for the session. The server sets it before it sends the first prompt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<String>,
    /// A UUID that makes the call idempotent (unique for each user). A second call with the
    /// same value returns the same session and does not send the prompt again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_request_id: Option<String>,
    /// The ids of uploaded files for the first prompt (at most 10, from the same workspace).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<String>,
    /// Make a private session (design v10 section 2.2). The default is shared.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub private: bool,
}

/// Body of `POST /workspaces/{ws}/sessions`: a chat (a session without a project).
///
/// The fields have the rules of [`CreateSessionRequest`]. A chat has no mode and no base branch:
/// the runner makes an empty directory `/ws/chats/<slug>/` and pi runs there.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateChatRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    /// Threads that the first prompt links (WI-072).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<SessionId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_request_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<String>,
    /// Make a private session (design v10 section 2.2). The default is shared.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub private: bool,
}

/// Body of `POST /sessions/{s}/side-chats`: a side chat of a session (design-v3 section 5).
///
/// The new session has the project, the `cwd` and the model of its parent. The response is a
/// [`CreateSessionResponse`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateSideChatRequest {
    /// First prompt. The server sends it when the side chat starts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    /// A UUID that makes the call idempotent (unique for each user).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_request_id: Option<String>,
}

/// Query of `GET /sessions/{s}/children`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListChildrenQuery {
    /// `true` shows archived children only. Missing or `false` shows active children.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived: Option<bool>,
}

/// Response of `POST /projects/{p}/sessions` and `POST /workspaces/{ws}/sessions`: the session and the error of the first step.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CreateSessionResponse {
    #[serde(flatten)]
    pub session: crate::Session,
    /// The session exists, but the start, the thinking level or the first prompt failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_error: Option<String>,
}

/// Response of `PATCH /sessions/{s}`: the session, and where a restored worktree came from.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UpdateSessionResponse {
    #[serde(flatten)]
    pub session: crate::Session,
    /// Set when this call made the worktree of an archived session again (`archived: false`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restored_from: Option<RestoredFrom>,
}

/// Response of `GET /sessions/{s}/worktree-status`.
///
/// `status` is `null` when the session has no worktree, or its worktree was removed (an
/// archived session).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeStatusResponse {
    pub status: Option<crate::runner::WorktreeStatus>,
}

/// Body of `PATCH /sessions/{s}`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateSessionRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// `true` archives the session. `false` restores it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived: Option<bool>,
    /// `false` makes a private session shared (design v10 section 2.2). Only the owner can do
    /// it. `true` is not possible.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub private: Option<bool>,
}

/// Query of `GET /sessions/{s}/entries`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntriesQuery {
    /// The `cursor` of an earlier response. Missing means from the start.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since: Option<String>,
    /// Ask for one page of the newest entries before this entry id (WI-136). The page ends
    /// just before the entry `before` and holds the entries of about 4 MiB at most. Missing
    /// means the newest page. The `next_before` of a response is the value for the next older
    /// page. `since` and `before` do not work together.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<String>,
    /// Ask for a page. A request without `since`, `before` and `paged` gets all entries in one
    /// answer, like before WI-136, so that an older client sees the whole history.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub paged: bool,
}

/// Response of `GET /sessions/{s}/entries`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntriesResponse {
    /// Raw pi session entries. The server does not parse them.
    pub entries: Vec<Value>,
    /// Pass this as `since` to get later entries.
    pub cursor: Option<String>,
    /// Pass this as `before` to get the next older page. `None` with `paged` set means that
    /// this page starts at the first entry of the history.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_before: Option<String>,
    /// `true` when the answer is one page of the history (WI-136). Missing or `false`: the
    /// answer has all entries (an older server or runner, or a request with `since`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub paged: bool,
    /// The epoch of the session event stream when the server read the entries.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub epoch: Option<String>,
    /// The newest event `seq` (in `epoch`) before the server read the entries. Live events
    /// continue after it. The entries can already include some later events, so a client must
    /// apply those events with care (by message identity).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_seq: Option<u64>,
    /// The prompts in the queue of pi at `last_seq`. Events after `last_seq` replace it.
    /// Missing means "unknown" (an older server or runner), not "empty".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queue: Option<QueuedPrompts>,
}

/// An image in a prompt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImageInput {
    /// For example `image/png`.
    pub mime_type: String,
    /// Base64 data. No `data:` prefix.
    pub data: String,
}

/// Body of `POST /sessions/{s}/prompt`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PromptRequest {
    pub text: String,
    pub behavior: PromptBehavior,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<ImageInput>,
    /// The ids of uploaded files (at most 10, from the same workspace as the session). The
    /// server adds a block that lists them to the text that pi gets.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<String>,
    /// Threads of the same workspace that this prompt links (WI-072). Only for a normal
    /// prompt (`behavior: prompt`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<SessionId>,
}

/// Body of `POST /sessions/{s}/model`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetModelRequest {
    pub provider: String,
    pub model_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<String>,
}

/// An answer to an extension UI request (design section 9.4).
///
/// Set one of `value` (select, input, editor), `confirmed` (confirm) or `cancelled`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiResponse {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirmed: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cancelled: Option<bool>,
}

/// Body of `POST /sessions/{s}/ui-response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiResponseRequest {
    /// The `id` of the pi `extension_ui_request`.
    pub request_id: String,
    #[serde(flatten)]
    pub response: UiResponse,
}

// ---- schedules ----

fn default_true() -> bool {
    true
}

/// Body of `POST /workspaces/{ws}/schedules`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateScheduleRequest {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<ProjectId>,
    pub cron: String,
    pub timezone: String,
    pub prompt: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    pub worktree_mode: WorktreeMode,
    /// Branch for `fixed_branch`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    pub overlap: OverlapPolicy,
    pub catch_up: CatchUpPolicy,
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Make a private schedule (design v10 section 2.2). Its runs are private sessions of the
    /// owner.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub private: bool,
}

/// Body of `PATCH /schedules/{id}`.
///
/// `project_id`, `model` and `branch` accept `null` to clear the value.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateScheduleRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "crate::patch"
    )]
    pub project_id: Option<Option<ProjectId>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cron: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timezone: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "crate::patch"
    )]
    pub model: Option<Option<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_mode: Option<WorktreeMode>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "crate::patch"
    )]
    pub branch: Option<Option<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overlap: Option<OverlapPolicy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub catch_up: Option<CatchUpPolicy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
}

/// Response of `POST /schedules/{id}/run`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunScheduleResponse {
    pub run: ScheduleRun,
}

// ---- config and secrets ----

/// Body of `PUT .../config/files/{path}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PutConfigFileRequest {
    pub content: String,
}

/// Body of `PUT .../secrets/{name}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PutSecretRequest {
    pub value: String,
}

/// Body of `POST .../ssh-keys/generate` (WI-164). The server makes an `ed25519` key. With a
/// `passphrase` the stored private key is encrypted, and the passphrase is not stored.
/// `Debug` does not show the passphrase.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GenerateSshKeyRequest {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub passphrase: Option<String>,
}

impl std::fmt::Debug for GenerateSshKeyRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GenerateSshKeyRequest")
            .field("name", &self.name)
            .field("has_passphrase", &self.passphrase.is_some())
            .finish()
    }
}

/// Body of `POST .../ssh-keys/import` (WI-164). `private_key` is a key in OpenSSH format
/// (`-----BEGIN OPENSSH PRIVATE KEY-----`), with or without a passphrase. `Debug` does not show
/// the key.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportSshKeyRequest {
    pub name: String,
    pub private_key: String,
}

impl std::fmt::Debug for ImportSshKeyRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ImportSshKeyRequest")
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

// ---- files (design-v2 section 8.2) ----

/// Kind of a directory entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileKind {
    File,
    Dir,
    Symlink,
}

/// One entry of a directory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileEntry {
    pub name: String,
    pub kind: FileKind,
    /// Size in bytes. For a directory it is the size that the file system reports.
    pub size: u64,
}

/// Query of `GET /sessions/{s}/files`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FilesQuery {
    /// Directory relative to the session `cwd`. Missing or empty means the `cwd`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

/// Query of `GET /sessions/{s}/files/content` and `GET /sessions/{s}/changes/diff`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FilePathQuery {
    /// File relative to the session `cwd`.
    pub path: String,
}

/// Response of `GET /sessions/{s}/files`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FilesResponse {
    pub items: Vec<FileEntry>,
    /// `true` when the directory has more entries than the limit (5000).
    #[serde(default)]
    pub truncated: bool,
}

/// Response of `GET /sessions/{s}/files/content`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileContent {
    pub path: String,
    pub size: u64,
    /// `true` when the file is not valid UTF-8 text. `text` is then missing.
    pub binary: bool,
    /// `true` when the file is larger than 1 MiB. `text` is then missing.
    pub too_large: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

/// Kind of change of a file against `HEAD`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeStatus {
    Added,
    Modified,
    Deleted,
    Renamed,
    Untracked,
}

/// One changed file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileChange {
    pub path: String,
    pub status: ChangeStatus,
    /// The old path of a renamed file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_path: Option<String>,
    /// Lines added. Missing for a binary file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub additions: Option<u32>,
    /// Lines removed. Missing for a binary file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deletions: Option<u32>,
    #[serde(default)]
    pub binary: bool,
}

/// Response of `GET /sessions/{s}/changes`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangesResponse {
    pub items: Vec<FileChange>,
}

/// Response of `GET /sessions/{s}/changes/diff`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileDiff {
    pub path: String,
    /// Unified diff against `HEAD`. Empty when the file has no change.
    pub diff: String,
    /// `true` when the diff is larger than 1 MiB and the server cut it.
    #[serde(default)]
    pub truncated: bool,
}

// ---- terminals ----

/// Body of `POST /sessions/{s}/terminals`. The limits are 2 to 500 columns and 1 to 200 rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateTerminalRequest {
    pub cols: u16,
    pub rows: u16,
    /// Open the terminal on this executor (design-v6 section 6.3). The server first asks the
    /// home runner to sync a snapshot to the executor (`executor_sync`, without forced
    /// files). It answers 404 `not_found` for an unknown executor, 403 `forbidden` when the
    /// workspace cannot use it, and 409 `executor_offline` when it is offline. A missing value
    /// opens the terminal on the home runner. The `Terminal` in the response has
    /// `executor_id` and `executor_name`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub executor: Option<ExecutorId>,
}

// ---- executors (design-v6 section 6.3) ----

/// Response of `GET /executors` (instance admins) and `GET /workspaces/{ws}/executors`
/// (workspace members). The type is [`List`]. A member gets the executors that the workspace
/// can use, without `last_address`, `user_labels`, `workspaces` and `revoked_at`.
pub type ExecutorList = List<crate::executor::ExecutorInfo>;

/// Body of `POST /executors/enrollments` (instance admins).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateEnrollmentRequest {
    /// The planned name of the executor. It must be unique.
    pub name: String,
}

/// The commands that enroll an executor, one for each OS. They hold the token.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnrollmentCommands {
    pub macos: String,
    pub linux: String,
    pub windows: String,
    /// A `docker run` command. An older server does not send it.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub docker: String,
}

/// Response of `POST /executors/enrollments`. The token is valid for one hour and for one use.
/// The server shows it once.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Enrollment {
    pub token: String,
    pub expires_at: Timestamp,
    pub commands: EnrollmentCommands,
    /// A step that the administrator must do by hand before the commands work, for example
    /// to copy the CA file of the server to the machine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// Body of `POST /executors/enroll`. It needs no session: the token is the credential.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnrollExecutorRequest {
    pub token: String,
    /// The ed25519 public key (32 bytes) in base64.
    pub public_key: String,
    /// Replaces the name of the enrollment when it is set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub capabilities: crate::executor::ExecutorCapabilities,
}

/// Response of `POST /executors/enroll`. The executor stores both values in its config.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnrollExecutorResponse {
    pub executor_id: ExecutorId,
    pub name: String,
}

/// Body of `PATCH /executors/{id}` (instance admins). A missing field means no change.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct UpdateExecutorRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Replaces all user labels. The server answers 400 for a reported key (`os`, `arch`,
    /// `docker`, `hostname`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub labels: Option<crate::executor::ExecutorLabels>,
    /// A missing field: no change. `null`: all workspaces. A list: only these workspaces.
    #[serde(
        default,
        with = "crate::patch",
        skip_serializing_if = "Option::is_none"
    )]
    pub workspaces: Option<Option<Vec<WorkspaceId>>>,
}

// ---- models ----

/// The default model from the generated pi settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DefaultModel {
    pub provider: String,
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<String>,
}

/// Response of `GET /workspaces/{ws}/models`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelsResponse {
    pub items: Vec<crate::model::ModelInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<DefaultModel>,
}

// ---- pi settings (WI-057) ----

/// Perry notes for one top-level key of the pi settings schema.
///
/// The server keeps one table of these notes (`crates/perry-server/src/api/pi_settings.rs`).
/// A key that the table does not list gets `group: "Other"` and no other note.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PiKeyAnnotation {
    /// The key has no effect in RPC mode, or Perry owns it. A form must not show it.
    #[serde(default)]
    pub hidden: bool,
    /// Perry sets this value. A form shows it as read-only. For example `defaultProjectTrust`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forced: Option<serde_json::Value>,
    /// The section of the form.
    pub group: String,
    /// A short text to show next to the key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
}

/// Body of `POST /workspaces/{ws}/pi/provider-models` (WI-139).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderModelsRequest {
    /// The base URL of the endpoint, as in `models.json`. The runner asks `<base_url>/models`.
    pub base_url: String,
    /// A key that the user typed for this request. The runner sends it as a bearer token to
    /// `base_url`. It is never a stored key. `None` sends no key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
}

// The key must not show in logs.
impl std::fmt::Debug for ProviderModelsRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProviderModelsRequest")
            .field("base_url", &self.base_url)
            .field("api_key", &self.api_key.as_ref().map(|_| "<redacted>"))
            .finish()
    }
}

/// Response of `POST /workspaces/{ws}/pi/provider-models`: the model ids of the endpoint.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderModelsResponse {
    pub model_ids: Vec<String>,
}

/// Response of `GET /workspaces/{ws}/pi/settings-schema`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PiSettingsSchemaResponse {
    /// The version of the pi package in the runner image (`unknown` if it has no version).
    pub pi_version: String,
    /// `schemas/settings.schema.json` of pi 1.7.0 or later, without change.
    pub schema: serde_json::Value,
    /// The Perry notes for each top-level key of the schema.
    pub perry: std::collections::BTreeMap<String, PiKeyAnnotation>,
}

/// The values of one settings key in the layers.
///
/// A field that is not set is absent. A JSON `null` that a layer holds is kept as `null`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PiSettingValue {
    /// The value in the global layer (only for keys that the pi schema knows).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub global: Option<serde_json::Value>,
    /// The value in the workspace layer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<serde_json::Value>,
    /// The value in the generated `settings.json` that pi reads.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub merged: Option<serde_json::Value>,
}

/// Response of `GET /workspaces/{ws}/pi/settings`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PiSettingsResponse {
    /// For each top-level key that a layer or the merge has.
    pub values: std::collections::BTreeMap<String, PiSettingValue>,
}

/// Response of `GET /pi/settings` (instance admins): the global `settings.json` as an object.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PiGlobalSettingsResponse {
    pub settings: serde_json::Map<String, serde_json::Value>,
}

/// One thread that `POST /workspaces/{ws}/imports` made into a session (WI-129).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportedSession {
    /// The key of the thread in the bundle.
    pub key: String,
    pub session_id: crate::SessionId,
}

/// What the manifest says about the writer of the bundle. Perry shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportSource {
    pub app: String,
    pub version: String,
    pub exported_at: String,
}

/// Response of `POST /workspaces/{ws}/imports`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportResponse {
    /// The sessions that the route made, in the order of the manifest.
    pub sessions: Vec<ImportedSession>,
    /// The warnings of the writer, of the validator and of the route (for example a thread
    /// that the route skipped).
    pub warnings: Vec<String>,
    pub source: ImportSource,
    /// Only with `replace=unchanged` (WI-153): the threads whose session got the new file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replaced: Option<Vec<ImportedSession>>,
    /// Only with `replace=unchanged` (WI-153): the threads that the route did not replace.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skipped: Option<Vec<SkippedImport>>,
}

/// Why a thread of a replace request is not replaced (WI-153).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkipReason {
    /// The session file has an entry that the new file does not have.
    ChangedSinceImport,
    /// The session has a live pi process, or a prompt is in flight.
    SessionActive,
    /// The session has another kind than the thread.
    KindChanged,
    /// The session has another parent session than the thread.
    ParentChanged,
}

/// One thread that a replace request skipped (WI-153).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkippedImport {
    pub key: String,
    pub session_id: crate::SessionId,
    pub reason: SkipReason,
}
