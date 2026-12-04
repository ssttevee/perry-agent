//! REST client for one server. It uses `reqwest`. On wasm, `reqwest` uses browser `fetch`.

use crate::error::{Error, Result};
use crate::settings::{ConfigTarget, ConfigWrite, SyncState, Synced, encode_path};
use perry_protocol::env_settings::{GlobalEnv, PutGlobalEnv, PutWorkspaceEnv, WorkspaceEnv};
use perry_protocol::rest::{
    AddMemberRequest, ApiError, BranchesQuery, ChangesResponse, CreateChatRequest,
    CreateProjectRequest, CreateScheduleRequest, CreateSessionRequest, CreateSessionResponse,
    CreateSideChatRequest, CreateTerminalRequest, CreateWorkspaceRequest, Empty, EntriesQuery,
    EntriesResponse, FileContent, FileDiff, FilePathQuery, FilesQuery, FilesResponse,
    InitialCommitResponse, List, ListChildrenQuery, MeResponse, ModelsResponse,
    PiGlobalSettingsResponse, PiSettingsResponse, PiSettingsSchemaResponse, PromptRequest,
    PutConfigFileRequest, PutSecretRequest, PutSessionMarks, RunScheduleResponse,
    SessionPromptItem, SetModelRequest, UiResponseRequest, UpdateMemberRequest,
    UpdateProjectRequest, UpdateScheduleRequest, UpdateSessionRequest, UpdateWorkspaceRequest,
    VersionResponse,
};
use perry_protocol::workspace_links::{CreateWorkspaceLinkRequest, WorkspaceLink};
use perry_protocol::{
    ConfigFile, Member, Project, ProjectId, Schedule, ScheduleId, ScheduleRun, SecretInfo, Session,
    SessionId, SessionMarks, Terminal, TerminalId, User, UserId, Workspace, WorkspaceId,
};
use reqwest::{Method, RequestBuilder, StatusCode};
use serde::Serialize;
use serde::de::DeserializeOwned;

mod dotfiles;
pub use dotfiles::DotfileLevel;
mod executors;
mod extensions;
mod fork;
mod parity;
mod ssh_keys;
pub use ssh_keys::SshKeyLevel;
mod updates;

/// The response header that tells if the runner has a config change (design section 10).
const SYNC_HEADER: &str = "x-perry-sync";

/// REST client for one server. It is cheap to clone.
#[derive(Debug, Clone)]
pub struct Api {
    http: reqwest::Client,
    base_url: String,
    token: Option<String>,
}

impl Api {
    pub fn new(http: reqwest::Client, base_url: &str, token: Option<String>) -> Self {
        Self {
            http,
            base_url: base_url.trim_end_matches('/').to_owned(),
            token,
        }
    }

    pub fn token(&self) -> Option<&str> {
        self.token.as_deref()
    }

    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    /// The URL of the client WebSocket.
    pub fn ws_url(&self) -> String {
        let base = if let Some(rest) = self.base_url.strip_prefix("https://") {
            format!("wss://{rest}")
        } else if let Some(rest) = self.base_url.strip_prefix("http://") {
            format!("ws://{rest}")
        } else {
            self.base_url.clone()
        };
        format!("{base}/api/v1/ws")
    }

    fn request(&self, method: Method, path: &str) -> RequestBuilder {
        let mut rb = self
            .http
            .request(method, format!("{}/api/v1{}", self.base_url, path));
        if let Some(token) = &self.token {
            rb = rb.bearer_auth(token);
        }
        #[cfg(target_arch = "wasm32")]
        {
            // The cookie goes only to the own origin. A server on another origin uses a bearer token,
            // and its CORS answer does not allow credentials.
            rb = rb.fetch_credentials_same_origin();
        }
        rb
    }

    /// Send a request. Return the status, the sync state and the body of a success.
    async fn send_raw(&self, rb: RequestBuilder) -> Result<(SyncState, Vec<u8>)> {
        let response = rb.send().await.map_err(|e| Error::Network(e.to_string()))?;
        let status = response.status();
        let sync = SyncState::from_header(
            response
                .headers()
                .get(SYNC_HEADER)
                .and_then(|v| v.to_str().ok()),
        );
        let body = response
            .bytes()
            .await
            .map_err(|e| Error::Network(e.to_string()))?;
        if status == StatusCode::UNAUTHORIZED {
            return Err(Error::Unauthorized);
        }
        if !status.is_success() {
            return Err(match serde_json::from_slice::<ApiError>(&body) {
                Ok(e) => Error::Api {
                    status: status.as_u16(),
                    code: e.code,
                    message: e.message,
                },
                Err(_) => Error::Api {
                    status: status.as_u16(),
                    code: "unknown".to_owned(),
                    message: String::from_utf8_lossy(&body).chars().take(200).collect(),
                },
            });
        }
        Ok((sync, body.to_vec()))
    }

    async fn send<T: DeserializeOwned>(&self, rb: RequestBuilder) -> Result<T> {
        let (_, body) = self.send_raw(rb).await?;
        serde_json::from_slice(&body).map_err(|e| Error::Decode(e.to_string()))
    }

    /// Like `send`, but keep the sync state of the response.
    async fn send_synced<T: DeserializeOwned>(&self, rb: RequestBuilder) -> Result<Synced<T>> {
        let (sync, body) = self.send_raw(rb).await?;
        let value = serde_json::from_slice(&body).map_err(|e| Error::Decode(e.to_string()))?;
        Ok(Synced { value, sync })
    }

    async fn get<T: DeserializeOwned>(&self, path: &str) -> Result<T> {
        self.send(self.request(Method::GET, path)).await
    }

    async fn post<B: Serialize, T: DeserializeOwned>(&self, path: &str, body: &B) -> Result<T> {
        self.send(self.request(Method::POST, path).json(body)).await
    }

    pub async fn version(&self) -> Result<VersionResponse> {
        self.get("/version").await
    }

    pub async fn workspaces(&self) -> Result<Vec<Workspace>> {
        Ok(self.get::<List<Workspace>>("/workspaces").await?.items)
    }

    /// `POST /workspaces/{ws}/recreate`: replace the runner container (instance admins).
    pub async fn recreate_workspace(&self, workspace: WorkspaceId) -> Result<Workspace> {
        self.post(
            &format!("/workspaces/{workspace}/recreate"),
            &serde_json::json!({}),
        )
        .await
    }

    /// `POST /workspaces`: make a workspace. The user becomes the owner.
    pub async fn create_workspace(&self, request: &CreateWorkspaceRequest) -> Result<Workspace> {
        self.post("/workspaces", request).await
    }

    /// `PATCH /workspaces/{ws}`: rename, set the runner image, archive or restore.
    pub async fn update_workspace(
        &self,
        workspace: WorkspaceId,
        request: &UpdateWorkspaceRequest,
    ) -> Result<Workspace> {
        let rb = self
            .request(Method::PATCH, &format!("/workspaces/{workspace}"))
            .json(request);
        self.send(rb).await
    }

    /// `DELETE /workspaces/{ws}`: remove the workspace and all its data.
    pub async fn delete_workspace(&self, workspace: WorkspaceId) -> Result<()> {
        let rb = self.request(Method::DELETE, &format!("/workspaces/{workspace}"));
        let _: Empty = self.send(rb).await?;
        Ok(())
    }

    pub async fn projects(&self, workspace: WorkspaceId) -> Result<Vec<Project>> {
        let path = format!("/workspaces/{workspace}/projects");
        Ok(self.get::<List<Project>>(&path).await?.items)
    }

    pub async fn sessions(&self, workspace: WorkspaceId) -> Result<Vec<Session>> {
        let path = format!("/workspaces/{workspace}/sessions");
        Ok(self.get::<List<Session>>(&path).await?.items)
    }

    /// The models that pi offers in a workspace, with the default model.
    pub async fn models(&self, workspace: WorkspaceId) -> Result<ModelsResponse> {
        self.get(&format!("/workspaces/{workspace}/models")).await
    }

    /// The pi settings schema with the Perry notes (WI-057).
    pub async fn pi_settings_schema(
        &self,
        workspace: WorkspaceId,
    ) -> Result<PiSettingsSchemaResponse> {
        self.get(&format!("/workspaces/{workspace}/pi/settings-schema"))
            .await
    }

    /// The global, workspace and merged pi settings values. Needs the right to edit the
    /// workspace config files.
    pub async fn pi_settings(&self, workspace: WorkspaceId) -> Result<PiSettingsResponse> {
        self.get(&format!("/workspaces/{workspace}/pi/settings"))
            .await
    }

    /// Ask a model endpoint for its model ids through the runner of a workspace (WI-139).
    /// `api_key` is a key that the user typed for this call. It is never a stored key.
    pub async fn provider_models(
        &self,
        workspace: WorkspaceId,
        base_url: &str,
        api_key: Option<&str>,
    ) -> Result<Vec<String>> {
        let body = perry_protocol::rest::ProviderModelsRequest {
            base_url: base_url.to_owned(),
            api_key: api_key.map(str::to_owned),
        };
        let response: perry_protocol::rest::ProviderModelsResponse = self
            .post(
                &format!("/workspaces/{workspace}/pi/provider-models"),
                &body,
            )
            .await?;
        Ok(response.model_ids)
    }

    /// The global pi settings layer (instance admins).
    pub async fn global_pi_settings(&self) -> Result<PiGlobalSettingsResponse> {
        self.get("/pi/settings").await
    }

    /// The session marks of the caller in a workspace.
    pub async fn session_marks(&self, workspace: WorkspaceId) -> Result<Vec<SessionMarks>> {
        let path = format!("/workspaces/{workspace}/session-marks");
        Ok(self.get::<List<SessionMarks>>(&path).await?.items)
    }

    pub async fn put_session_marks(
        &self,
        session: SessionId,
        request: &PutSessionMarks,
    ) -> Result<SessionMarks> {
        self.send(
            self.request(Method::PUT, &format!("/sessions/{session}/marks"))
                .json(request),
        )
        .await
    }

    /// The shared panel tabs of a session.
    pub async fn panel_tabs(&self, session: SessionId) -> Result<perry_protocol::PanelTabs> {
        self.get(&format!("/sessions/{session}/panel-tabs")).await
    }

    /// Write the shared panel tabs. A changed revision gives `Error::Api` with status 409.
    pub async fn put_panel_tabs(
        &self,
        session: SessionId,
        request: &perry_protocol::rest::PutPanelTabs,
    ) -> Result<perry_protocol::PanelTabs> {
        self.send(
            self.request(Method::PUT, &format!("/sessions/{session}/panel-tabs"))
                .json(request),
        )
        .await
    }

    /// The delegate sessions of a session (`GET /sessions/{s}/delegates`), oldest first.
    pub async fn delegates(&self, session: SessionId) -> Result<Vec<Session>> {
        let path = format!("/sessions/{session}/delegates");
        Ok(self.get::<List<Session>>(&path).await?.items)
    }

    /// The children (delegates and side chats) of a session, newest first
    /// (`GET /sessions/{s}/children`). `archived: true` lists the archived children.
    pub async fn children(
        &self,
        session: SessionId,
        archived: Option<bool>,
    ) -> Result<Vec<Session>> {
        let rb = self
            .request(Method::GET, &format!("/sessions/{session}/children"))
            .query(&ListChildrenQuery { archived });
        Ok(self.send::<List<Session>>(rb).await?.items)
    }

    /// Make a side chat of a session (`POST /sessions/{s}/side-chats`).
    pub async fn create_side_chat(
        &self,
        session: SessionId,
        request: &CreateSideChatRequest,
    ) -> Result<CreateSessionResponse> {
        self.post(&format!("/sessions/{session}/side-chats"), request)
            .await
    }

    /// The prompts of a session with the name of each sender (`GET /sessions/{s}/prompts`),
    /// oldest first.
    pub async fn session_prompts(&self, session: SessionId) -> Result<Vec<SessionPromptItem>> {
        let path = format!("/sessions/{session}/prompts");
        Ok(self.get::<List<SessionPromptItem>>(&path).await?.items)
    }

    pub async fn create_session(
        &self,
        project: ProjectId,
        request: &CreateSessionRequest,
    ) -> Result<CreateSessionResponse> {
        self.post(&format!("/projects/{project}/sessions"), request)
            .await
    }

    /// Make a chat: a session without a project (`POST /workspaces/{ws}/sessions`).
    pub async fn create_chat(
        &self,
        workspace: WorkspaceId,
        request: &CreateChatRequest,
    ) -> Result<CreateSessionResponse> {
        self.post(&format!("/workspaces/{workspace}/sessions"), request)
            .await
    }

    /// Make the empty first commit of a project that has no commit.
    pub async fn initial_commit(&self, project: ProjectId) -> Result<InitialCommitResponse> {
        self.post(&format!("/projects/{project}/initial-commit"), &Empty {})
            .await
    }

    /// `GET /projects/{p}/branches`: the local and remote-tracking branches, filtered by `q`.
    pub async fn branches(
        &self,
        project: ProjectId,
        q: &str,
        limit: Option<u32>,
    ) -> Result<List<perry_protocol::rest::BranchItem>> {
        let rb = self
            .request(Method::GET, &format!("/projects/{project}/branches"))
            .query(&BranchesQuery {
                q: (!q.is_empty()).then(|| q.to_owned()),
                limit,
            });
        self.send(rb).await
    }

    /// One request of `GET /sessions/{s}/entries`. With `since` the answer has the entries after
    /// that cursor. Without it the answer is one page of the history (the newest page, or the
    /// page before `before`), if the server pages (see `EntriesResponse::paged`).
    ///
    /// There is no call that joins all pages (WI-137): a session with a large history must show
    /// its newest page at once. The actor loads the newest page, and the store loads an older
    /// page when the user scrolls up.
    pub async fn entries_page(
        &self,
        session: SessionId,
        since: Option<String>,
        before: Option<String>,
    ) -> Result<EntriesResponse> {
        let rb = self
            .request(Method::GET, &format!("/sessions/{session}/entries"))
            .query(&EntriesQuery {
                paged: since.is_none(),
                since,
                before,
            });
        self.send(rb).await
    }

    /// List a directory of the session `cwd`. `None` or an empty path is the `cwd`.
    pub async fn files(&self, session: SessionId, path: Option<String>) -> Result<FilesResponse> {
        let rb = self
            .request(Method::GET, &format!("/sessions/{session}/files"))
            .query(&FilesQuery { path });
        self.send(rb).await
    }

    /// Read a file of the session `cwd` (at most 1 MiB).
    pub async fn file_content(&self, session: SessionId, path: &str) -> Result<FileContent> {
        let rb = self
            .request(Method::GET, &format!("/sessions/{session}/files/content"))
            .query(&FilePathQuery {
                path: path.to_owned(),
            });
        self.send(rb).await
    }

    /// The changed files of the session `cwd` against `HEAD`.
    pub async fn worktree_status(
        &self,
        session: SessionId,
    ) -> Result<perry_protocol::rest::WorktreeStatusResponse> {
        self.get(&format!("/sessions/{session}/worktree-status"))
            .await
    }

    pub async fn changes(&self, session: SessionId) -> Result<ChangesResponse> {
        self.get(&format!("/sessions/{session}/changes")).await
    }

    /// The unified diff of one file against `HEAD`.
    pub async fn file_diff(&self, session: SessionId, path: &str) -> Result<FileDiff> {
        let rb = self
            .request(Method::GET, &format!("/sessions/{session}/changes/diff"))
            .query(&FilePathQuery {
                path: path.to_owned(),
            });
        self.send(rb).await
    }

    /// `POST /workspaces/{ws}/attachments`: upload a file. The answer has the id for the
    /// `attachments` of a prompt or a create request.
    pub async fn upload_attachment(
        &self,
        workspace: WorkspaceId,
        name: &str,
        mime: &str,
        bytes: Vec<u8>,
    ) -> Result<perry_protocol::rest::AttachmentInfo> {
        let rb = self
            .request(
                Method::POST,
                &format!("/workspaces/{workspace}/attachments"),
            )
            .query(&perry_protocol::rest::UploadAttachmentQuery {
                name: name.to_owned(),
                mime: (!mime.is_empty()).then(|| mime.to_owned()),
            })
            .header("content-type", "application/octet-stream")
            .body(bytes);
        self.send(rb).await
    }

    pub async fn prompt(&self, session: SessionId, request: &PromptRequest) -> Result<()> {
        let _: Empty = self
            .post(&format!("/sessions/{session}/prompt"), request)
            .await?;
        Ok(())
    }

    pub async fn create_terminal(
        &self,
        session: SessionId,
        request: &CreateTerminalRequest,
    ) -> Result<Terminal> {
        self.post(&format!("/sessions/{session}/terminals"), request)
            .await
    }

    pub async fn terminals(&self, session: SessionId) -> Result<Vec<Terminal>> {
        let list: List<Terminal> = self.get(&format!("/sessions/{session}/terminals")).await?;
        Ok(list.items)
    }

    pub async fn close_terminal(&self, terminal: TerminalId) -> Result<Terminal> {
        self.send(self.request(Method::DELETE, &format!("/terminals/{terminal}")))
            .await
    }

    pub async fn abort(&self, session: SessionId) -> Result<()> {
        let _: Empty = self
            .post(&format!("/sessions/{session}/abort"), &Empty {})
            .await?;
        Ok(())
    }

    /// Continue the turn that a restart stopped (`POST /sessions/{s}/continue`).
    pub async fn continue_turn(&self, session: SessionId) -> Result<()> {
        let _: Empty = self
            .post(&format!("/sessions/{session}/continue"), &Empty {})
            .await?;
        Ok(())
    }

    pub async fn set_model(
        &self,
        session: SessionId,
        request: &SetModelRequest,
    ) -> Result<Session> {
        self.post(&format!("/sessions/{session}/model"), request)
            .await
    }

    pub async fn update_session(
        &self,
        session: SessionId,
        request: &UpdateSessionRequest,
    ) -> Result<perry_protocol::rest::UpdateSessionResponse> {
        let rb = self
            .request(Method::PATCH, &format!("/sessions/{session}"))
            .json(request);
        self.send(rb).await
    }

    /// `DELETE /sessions/{s}`: remove an archived session for good. The server answers 409 for a
    /// session that is not archived.
    pub async fn delete_session(&self, session: SessionId) -> Result<()> {
        let rb = self.request(Method::DELETE, &format!("/sessions/{session}"));
        let _: Empty = self.send(rb).await?;
        Ok(())
    }

    pub async fn ui_response(&self, session: SessionId, request: &UiResponseRequest) -> Result<()> {
        let _: Empty = self
            .post(&format!("/sessions/{session}/ui-response"), request)
            .await?;
        Ok(())
    }

    /// Exchange a one-time code for a desktop token (design section 6.2, step 5).
    pub async fn exchange_code(
        &self,
        request: &perry_protocol::rest::TokenRequest,
    ) -> Result<perry_protocol::rest::TokenResponse> {
        self.post("/auth/token", request).await
    }

    /// Delete the token of this client on the server (`POST /auth/logout`).
    pub async fn logout(&self) -> Result<()> {
        self.send_raw(self.request(Method::POST, "/auth/logout"))
            .await
            .map(|_| ())
    }

    // ---- settings (WI-022) ----

    pub async fn me(&self) -> Result<User> {
        Ok(self.get::<MeResponse>("/me").await?.user)
    }

    pub async fn members(&self, workspace: WorkspaceId) -> Result<Vec<Member>> {
        let path = format!("/workspaces/{workspace}/members");
        Ok(self.get::<List<Member>>(&path).await?.items)
    }

    pub async fn add_member(
        &self,
        workspace: WorkspaceId,
        request: &AddMemberRequest,
    ) -> Result<Member> {
        self.post(&format!("/workspaces/{workspace}/members"), request)
            .await
    }

    pub async fn update_member(
        &self,
        workspace: WorkspaceId,
        user: UserId,
        request: &UpdateMemberRequest,
    ) -> Result<Member> {
        let rb = self
            .request(
                Method::PATCH,
                &format!("/workspaces/{workspace}/members/{user}"),
            )
            .json(request);
        self.send(rb).await
    }

    pub async fn remove_member(&self, workspace: WorkspaceId, user: UserId) -> Result<()> {
        let rb = self.request(
            Method::DELETE,
            &format!("/workspaces/{workspace}/members/{user}"),
        );
        let _: Empty = self.send(rb).await?;
        Ok(())
    }

    // ---- workspace links (WI-144) ----

    pub async fn workspace_links(&self, workspace: WorkspaceId) -> Result<Vec<WorkspaceLink>> {
        let path = format!("/workspaces/{workspace}/links");
        Ok(self.get::<List<WorkspaceLink>>(&path).await?.items)
    }

    pub async fn create_workspace_link(
        &self,
        workspace: WorkspaceId,
        request: &CreateWorkspaceLinkRequest,
    ) -> Result<WorkspaceLink> {
        self.post(&format!("/workspaces/{workspace}/links"), request)
            .await
    }

    pub async fn remove_workspace_link(&self, workspace: WorkspaceId, link_id: &str) -> Result<()> {
        let rb = self.request(
            Method::DELETE,
            &format!("/workspaces/{workspace}/links/{}", encode_path(link_id)),
        );
        // The route answers 204 with no body, so the body is not decoded.
        self.send_raw(rb).await.map(|_| ())
    }

    // ---- environment settings (WI-150, design v9 section 11.5) ----

    /// `GET /config/global/env` (instance admins). An older server answers 404.
    pub async fn global_env(&self) -> Result<GlobalEnv> {
        self.get("/config/global/env").await
    }

    /// `PUT /config/global/env`. A `revision` that is old gives 409.
    pub async fn put_global_env(&self, request: &PutGlobalEnv) -> Result<GlobalEnv> {
        let rb = self
            .request(Method::PUT, "/config/global/env")
            .json(request);
        self.send(rb).await
    }

    /// `GET /workspaces/{ws}/env`. An older server answers 404.
    pub async fn workspace_env(&self, workspace: WorkspaceId) -> Result<WorkspaceEnv> {
        self.get(&format!("/workspaces/{workspace}/env")).await
    }

    /// `PUT /workspaces/{ws}/env` (owners and admins). A `revision` that is old gives 409.
    pub async fn put_workspace_env(
        &self,
        workspace: WorkspaceId,
        request: &PutWorkspaceEnv,
    ) -> Result<WorkspaceEnv> {
        let rb = self
            .request(Method::PUT, &format!("/workspaces/{workspace}/env"))
            .json(request);
        self.send(rb).await
    }

    pub async fn create_project(
        &self,
        workspace: WorkspaceId,
        request: &CreateProjectRequest,
    ) -> Result<Project> {
        self.post(&format!("/workspaces/{workspace}/projects"), request)
            .await
    }

    pub async fn update_project(
        &self,
        project: ProjectId,
        request: &UpdateProjectRequest,
    ) -> Result<Project> {
        let rb = self
            .request(Method::PATCH, &format!("/projects/{project}"))
            .json(request);
        self.send(rb).await
    }

    /// Archive a project. The files stay in the runner.
    pub async fn archive_project(&self, project: ProjectId) -> Result<()> {
        let rb = self.request(Method::DELETE, &format!("/projects/{project}"));
        let _: Empty = self.send(rb).await?;
        Ok(())
    }

    /// `GET /users?query=`: find users by name or email (instance admins and owners).
    pub async fn users(&self, query: &str) -> Result<Vec<User>> {
        let rb = self
            .request(Method::GET, "/users")
            .query(&[("query", query)]);
        Ok(self.send::<List<User>>(rb).await?.items)
    }

    pub async fn schedules(&self, workspace: WorkspaceId) -> Result<Vec<Schedule>> {
        let path = format!("/workspaces/{workspace}/schedules");
        Ok(self.get::<List<Schedule>>(&path).await?.items)
    }

    pub async fn create_schedule(
        &self,
        workspace: WorkspaceId,
        request: &CreateScheduleRequest,
    ) -> Result<Schedule> {
        self.post(&format!("/workspaces/{workspace}/schedules"), request)
            .await
    }

    /// `PATCH /schedules/{id}`. With `revision`, the server answers 412 when the schedule
    /// changed since the client read it.
    pub async fn update_schedule(
        &self,
        schedule: ScheduleId,
        request: &UpdateScheduleRequest,
        revision: Option<u64>,
    ) -> Result<Schedule> {
        let mut rb = self
            .request(Method::PATCH, &format!("/schedules/{schedule}"))
            .json(request);
        if let Some(revision) = revision {
            rb = rb.header(reqwest::header::IF_MATCH, revision.to_string());
        }
        self.send(rb).await
    }

    pub async fn delete_schedule(&self, schedule: ScheduleId) -> Result<()> {
        let rb = self.request(Method::DELETE, &format!("/schedules/{schedule}"));
        let _: Empty = self.send(rb).await?;
        Ok(())
    }

    pub async fn schedule_runs(&self, schedule: ScheduleId) -> Result<Vec<ScheduleRun>> {
        let path = format!("/schedules/{schedule}/runs");
        Ok(self.get::<List<ScheduleRun>>(&path).await?.items)
    }

    pub async fn run_schedule(&self, schedule: ScheduleId) -> Result<ScheduleRun> {
        let response: RunScheduleResponse = self
            .post(&format!("/schedules/{schedule}/run"), &Empty {})
            .await?;
        Ok(response.run)
    }

    pub async fn config_files(&self, target: ConfigTarget) -> Result<Vec<ConfigFile>> {
        let path = format!("{}/files", target.base());
        Ok(self.get::<List<ConfigFile>>(&path).await?.items)
    }

    pub async fn config_file(&self, target: ConfigTarget, file: &str) -> Result<ConfigFile> {
        self.get(&format!("{}/files/{}", target.base(), encode_path(file)))
            .await
    }

    pub async fn put_config_file(
        &self,
        target: ConfigTarget,
        file: &str,
        content: &str,
        when: ConfigWrite,
    ) -> Result<Synced<ConfigFile>> {
        let mut rb = self
            .request(
                Method::PUT,
                &format!("{}/files/{}", target.base(), encode_path(file)),
            )
            .json(&PutConfigFileRequest {
                content: content.to_owned(),
            });
        rb = match when {
            ConfigWrite::Any => rb,
            ConfigWrite::Create => rb.header(reqwest::header::IF_NONE_MATCH, "*"),
            ConfigWrite::Replace(revision) => {
                rb.header(reqwest::header::IF_MATCH, revision.to_string())
            }
        };
        self.send_synced(rb).await
    }

    pub async fn delete_config_file(&self, target: ConfigTarget, file: &str) -> Result<SyncState> {
        let rb = self.request(
            Method::DELETE,
            &format!("{}/files/{}", target.base(), encode_path(file)),
        );
        Ok(self.send_raw(rb).await?.0)
    }

    /// The names of the secrets of a workspace. The server never sends a value.
    pub async fn secrets(&self, workspace: WorkspaceId) -> Result<Vec<SecretInfo>> {
        let path = format!("/workspaces/{workspace}/secrets");
        Ok(self.get::<List<SecretInfo>>(&path).await?.items)
    }

    pub async fn put_secret(
        &self,
        workspace: WorkspaceId,
        name: &str,
        value: &str,
    ) -> Result<Synced<SecretInfo>> {
        let rb = self
            .request(
                Method::PUT,
                &format!("/workspaces/{workspace}/secrets/{}", encode_path(name)),
            )
            .json(&PutSecretRequest {
                value: value.to_owned(),
            });
        self.send_synced(rb).await
    }

    pub async fn delete_secret(&self, workspace: WorkspaceId, name: &str) -> Result<SyncState> {
        let rb = self.request(
            Method::DELETE,
            &format!("/workspaces/{workspace}/secrets/{}", encode_path(name)),
        );
        Ok(self.send_raw(rb).await?.0)
    }

    /// The names of the global secrets (instance admins). The server never sends a value.
    pub async fn global_secrets(&self) -> Result<Vec<SecretInfo>> {
        Ok(self
            .get::<List<SecretInfo>>("/config/global/secrets")
            .await?
            .items)
    }

    pub async fn put_global_secret(&self, name: &str, value: &str) -> Result<Synced<SecretInfo>> {
        let rb = self
            .request(
                Method::PUT,
                &format!("/config/global/secrets/{}", encode_path(name)),
            )
            .json(&PutSecretRequest {
                value: value.to_owned(),
            });
        self.send_synced(rb).await
    }

    pub async fn delete_global_secret(&self, name: &str) -> Result<SyncState> {
        let rb = self.request(
            Method::DELETE,
            &format!("/config/global/secrets/{}", encode_path(name)),
        );
        Ok(self.send_raw(rb).await?.0)
    }
}
