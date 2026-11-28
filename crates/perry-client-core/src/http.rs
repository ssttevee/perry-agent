//! REST client for one server. It uses `reqwest`. On wasm, `reqwest` uses browser `fetch`.

use crate::error::{Error, Result};
use perry_protocol::rest::{
    ApiError, CreateSessionRequest, Empty, EntriesQuery, EntriesResponse, List, PromptRequest,
    SetModelRequest, UiResponseRequest, UpdateSessionRequest, VersionResponse,
};
use perry_protocol::{Project, ProjectId, Session, SessionId, Workspace, WorkspaceId};
use reqwest::{Method, RequestBuilder, StatusCode};
use serde::Serialize;
use serde::de::DeserializeOwned;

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
            rb = rb.fetch_credentials_include();
        }
        rb
    }

    async fn send<T: DeserializeOwned>(&self, rb: RequestBuilder) -> Result<T> {
        let response = rb.send().await.map_err(|e| Error::Network(e.to_string()))?;
        let status = response.status();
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
        serde_json::from_slice(&body).map_err(|e| Error::Decode(e.to_string()))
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

    pub async fn projects(&self, workspace: WorkspaceId) -> Result<Vec<Project>> {
        let path = format!("/workspaces/{workspace}/projects");
        Ok(self.get::<List<Project>>(&path).await?.items)
    }

    pub async fn sessions(&self, workspace: WorkspaceId) -> Result<Vec<Session>> {
        let path = format!("/workspaces/{workspace}/sessions");
        Ok(self.get::<List<Session>>(&path).await?.items)
    }

    pub async fn create_session(
        &self,
        project: ProjectId,
        request: &CreateSessionRequest,
    ) -> Result<Session> {
        self.post(&format!("/projects/{project}/sessions"), request)
            .await
    }

    pub async fn entries(
        &self,
        session: SessionId,
        since: Option<String>,
    ) -> Result<EntriesResponse> {
        let rb = self
            .request(Method::GET, &format!("/sessions/{session}/entries"))
            .query(&EntriesQuery { since });
        self.send(rb).await
    }

    pub async fn prompt(&self, session: SessionId, request: &PromptRequest) -> Result<()> {
        let _: Empty = self
            .post(&format!("/sessions/{session}/prompt"), request)
            .await?;
        Ok(())
    }

    pub async fn abort(&self, session: SessionId) -> Result<()> {
        let _: Empty = self
            .post(&format!("/sessions/{session}/abort"), &Empty {})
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
    ) -> Result<Session> {
        let rb = self
            .request(Method::PATCH, &format!("/sessions/{session}"))
            .json(request);
        self.send(rb).await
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
}
