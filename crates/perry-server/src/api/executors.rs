//! Executors: the registry REST API, enrollment, target choice, the relay requests of the home
//! runner and the `executor_status` events (WI-088, design-v6 sections 4 and 6).
//!
//! Rules:
//!
//! - Instance admins manage executors. A workspace member sees the executors that the workspace
//!   can use, without the admin fields.
//! - An enrollment token is 32 random bytes (base64url). The database keeps only its SHA-256
//!   hash. A token works once and for one hour.
//! - A workspace can use an executor when its `workspaces` list is `null` (all), or has the
//!   workspace. A revoked executor is never a target.
//! - A target is `id:<executor id>`, a label selector (it has `=`) or a name (see
//!   `perry_protocol::runner`). A selector picks the first online match sorted by name.
//! - `executor_status` goes to instance admins and to the users who are members of a workspace
//!   that can use the executor. A rename, a label change or an access change sends no event.

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use base64::Engine;
use perry_protocol::client_ws::ServerMsg;
use perry_protocol::executor::{
    ExecutorCapabilities, ExecutorInfo, ExecutorLabels, ExecutorStatus, MAX_FORCED_FILES_BYTES,
    MAX_TIMEOUT_SECS, REPORTED_LABEL_KEYS, forced_path_is_valid, parse_selector, selector_matches,
};
use perry_protocol::rest::{
    CreateEnrollmentRequest, EnrollExecutorRequest, EnrollExecutorResponse, Enrollment,
    EnrollmentCommands, List, UpdateExecutorRequest,
};
use perry_protocol::runner::{RunnerRequest, RunnerResponse};
use perry_protocol::{ExecutorId, SessionId, WorkspaceId};
use rand::RngCore;
use sha2::{Digest, Sha256};

use super::error::{ApiErr, ApiResult};
use super::executor_hub::{AcceptError, ExecParams, MAX_BUNDLE_CHUNKS, MAX_EXEC_ID_BYTES};
use super::extract::{Auth, Body, Path};
use super::mapping;
use super::state::AppState;
use crate::db::{self, DbError};
use crate::identity::AuthenticatedUser;

/// How long an enrollment token works.
pub const ENROLLMENT_TTL: std::time::Duration = std::time::Duration::from_secs(3600);

const MAX_NAME_CHARS: usize = 64;
const MAX_USER_LABELS: usize = 32;

// ---- helpers ----

fn require_admin(user: &AuthenticatedUser) -> ApiResult<()> {
    if user.is_admin {
        Ok(())
    } else {
        Err(ApiErr::forbidden(
            "only an instance admin can manage executors",
        ))
    }
}

/// The hash that the database keeps for a token (hex SHA-256).
pub fn token_hash(token: &str) -> String {
    let digest = Sha256::digest(token.as_bytes());
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

/// A name is 1 to 64 characters with no control character, no `=` or `,` (these make a
/// selector) and no `id:` prefix (this makes an id target).
pub fn validate_name(name: &str) -> ApiResult<()> {
    let ok = !name.trim().is_empty()
        && name.trim() == name
        && name.chars().count() <= MAX_NAME_CHARS
        && !name.chars().any(|c| c.is_control() || c == '=' || c == ',')
        && !name.starts_with("id:");
    if ok {
        Ok(())
    } else {
        Err(ApiErr::bad_request(
            "the name must have 1 to 64 characters, with no `=`, no `,`, no control character, no space at the ends and no `id:` prefix",
        ))
    }
}

fn validate_label(key: &str, value: &str) -> ApiResult<()> {
    let key_ok = (1..=64).contains(&key.len())
        && key.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_' | b'.')
        });
    let value_ok =
        value.chars().count() <= 128 && !value.chars().any(|c| c.is_control() || c == ',');
    if key_ok && value_ok {
        Ok(())
    } else {
        Err(ApiErr::bad_request(format!(
            "the label `{key}` is not valid: a key has 1 to 64 characters of a-z, 0-9, -, _ and ., a value has at most 128 characters and no `,`"
        )))
    }
}

/// The public key as 32 bytes. It must be a valid ed25519 point.
fn parse_public_key(text: &str) -> Option<ed25519_dalek::VerifyingKey> {
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(text)
        .ok()?;
    let bytes: [u8; 32] = bytes.try_into().ok()?;
    ed25519_dalek::VerifyingKey::from_bytes(&bytes).ok()
}

pub(crate) fn verifying_key(row: &db::Executor) -> Option<ed25519_dalek::VerifyingKey> {
    parse_public_key(&row.public_key)
}

fn capabilities_of(row: &db::Executor) -> Option<ExecutorCapabilities> {
    row.capabilities
        .as_deref()
        .and_then(|text| serde_json::from_str(text).ok())
}

fn user_labels_of(row: &db::Executor) -> ExecutorLabels {
    serde_json::from_str(&row.user_labels).unwrap_or_default()
}

/// The access list of an executor. `None` means all workspaces.
pub fn workspaces_of(row: &db::Executor) -> Option<Vec<String>> {
    row.workspaces
        .as_deref()
        .and_then(|text| serde_json::from_str(text).ok())
}

/// Can the workspace use the executor?
pub fn allows(row: &db::Executor, workspace: &str) -> bool {
    workspaces_of(row).is_none_or(|list| list.iter().any(|w| w == workspace))
}

/// All labels: the reported ones win over the user labels.
fn all_labels(row: &db::Executor) -> ExecutorLabels {
    let mut labels = user_labels_of(row);
    if let Some(caps) = capabilities_of(row) {
        labels.extend(caps.reported_labels());
    }
    labels
}

/// Who looks at the executor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum View {
    /// An instance admin: all fields.
    Admin,
    /// A workspace member, or a runner: no address, user labels, access list or revoke time.
    Member,
}

impl AppState {
    /// The protocol view of an executor row.
    pub fn executor_info(&self, row: &db::Executor, view: View) -> ApiResult<ExecutorInfo> {
        let id: ExecutorId = mapping::id(&row.id)?;
        let online = self.executors.is_online(id);
        let admin = view == View::Admin;
        let workspaces = if admin {
            match workspaces_of(row) {
                None => None,
                Some(list) => Some(
                    list.iter()
                        .map(|w| mapping::id::<WorkspaceId>(w))
                        .collect::<ApiResult<Vec<_>>>()?,
                ),
            }
        } else {
            None
        };
        Ok(ExecutorInfo {
            id,
            name: row.name.clone(),
            labels: all_labels(row),
            user_labels: if admin {
                user_labels_of(row)
            } else {
                ExecutorLabels::new()
            },
            workspaces,
            status: if online {
                ExecutorStatus::Online
            } else {
                ExecutorStatus::Offline
            },
            capabilities: capabilities_of(row),
            created_at: row.created_at.clone(),
            last_seen_at: row.last_seen_at.clone(),
            last_address: row.last_address.clone().filter(|_| admin),
            version: row.version.clone(),
            revoked_at: row.revoked_at.clone().filter(|_| admin),
        })
    }

    /// Send `executor_status` to the users who may see the executor.
    pub async fn publish_executor_status(&self, row: &db::Executor, status: ExecutorStatus) {
        let Ok(id) = mapping::id::<ExecutorId>(&row.id) else {
            return;
        };
        let msg = ServerMsg::ExecutorStatus {
            id,
            status,
            last_seen_at: row.last_seen_at.clone(),
        };
        let list = workspaces_of(row);
        let mut allowed: std::collections::HashMap<String, bool> = Default::default();
        for (conn, user_id) in self.hub.connections() {
            let ok = match allowed.get(&user_id) {
                Some(ok) => *ok,
                None => {
                    let ok = self
                        .db
                        .can_see_executor(&user_id, list.as_deref())
                        .await
                        .unwrap_or(false);
                    allowed.insert(user_id, ok);
                    ok
                }
            };
            if ok {
                self.hub.send_to(conn, msg.clone());
            }
        }
    }
}

// ---- target choice ----

/// Why no executor could be chosen. `code` is a runner error code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TargetError {
    pub code: &'static str,
    pub message: String,
}

impl TargetError {
    fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

impl AppState {
    /// Choose the executor for a target that a workspace uses (design-v6 section 6.2).
    pub async fn resolve_target(
        &self,
        workspace: WorkspaceId,
        target: &str,
    ) -> Result<db::Executor, TargetError> {
        let ws = workspace.to_string();
        let internal = |e: DbError| TargetError::new("internal", e.to_string());
        if let Some(text) = target.strip_prefix("id:") {
            let id: ExecutorId = text.parse().map_err(|_| {
                TargetError::new("invalid_input", "the id of the target is not valid")
            })?;
            let row = self
                .db
                .get_executor(&id.to_string())
                .await
                .map_err(internal)?
                .filter(|r| r.revoked_at.is_none())
                .ok_or_else(|| TargetError::new("no_match", "no executor has this id"))?;
            return self.check_usable(&row, &ws);
        }
        let rows: Vec<db::Executor> = self
            .db
            .list_executors()
            .await
            .map_err(internal)?
            .into_iter()
            .filter(|r| r.revoked_at.is_none())
            .collect();
        if target.contains('=') {
            if parse_selector(target).is_none() {
                return Err(TargetError::new(
                    "invalid_input",
                    "the selector must be key=value pairs, separated by commas",
                ));
            }
            // `list_executors` sorts by name.
            let matches: Vec<&db::Executor> = rows
                .iter()
                .filter(|r| allows(r, &ws) && selector_matches(target, &all_labels(r)))
                .collect();
            if matches.is_empty() {
                return Err(TargetError::new(
                    "no_match",
                    "no executor that this workspace can use matches the selector",
                ));
            }
            return matches
                .iter()
                .find(|r| self.is_online_row(r))
                .map(|r| (*r).clone())
                .ok_or_else(|| {
                    TargetError::new(
                        "offline",
                        "all executors that match the selector are offline",
                    )
                });
        }
        let row = rows
            .into_iter()
            .find(|r| r.name == target)
            .ok_or_else(|| TargetError::new("no_match", "no executor has this name"))?;
        self.check_usable(&row, &ws)
    }

    fn is_online_row(&self, row: &db::Executor) -> bool {
        mapping::id::<ExecutorId>(&row.id).is_ok_and(|id| self.executors.is_online(id))
    }

    fn check_usable(
        &self,
        row: &db::Executor,
        workspace: &str,
    ) -> Result<db::Executor, TargetError> {
        if !allows(row, workspace) {
            return Err(TargetError::new(
                "forbidden",
                "this workspace cannot use this executor",
            ));
        }
        if !self.is_online_row(row) {
            return Err(TargetError::new("offline", "the executor is offline"));
        }
        Ok(row.clone())
    }
}

// ---- REST ----

/// `GET /executors` (instance admins)
pub async fn list(
    State(st): State<AppState>,
    Auth(user): Auth,
) -> ApiResult<Json<List<ExecutorInfo>>> {
    require_admin(&user)?;
    let rows = st.db.list_executors().await?;
    let items = rows
        .iter()
        .map(|r| st.executor_info(r, View::Admin))
        .collect::<ApiResult<Vec<_>>>()?;
    Ok(Json(List { items }))
}

/// `GET /workspaces/{ws}/executors` (members)
pub async fn list_for_workspace(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path(ws): Path<WorkspaceId>,
) -> ApiResult<Json<List<ExecutorInfo>>> {
    st.authorize(&user, &ws.to_string(), db::Action::View)
        .await?;
    let rows = st.db.list_executors().await?;
    let items = rows
        .iter()
        .filter(|r| r.revoked_at.is_none() && allows(r, &ws.to_string()))
        .map(|r| st.executor_info(r, View::Member))
        .collect::<ApiResult<Vec<_>>>()?;
    Ok(Json(List { items }))
}

/// `POST /executors/enrollments` (instance admins)
pub async fn create_enrollment(
    State(st): State<AppState>,
    Auth(user): Auth,
    Body(req): Body<CreateEnrollmentRequest>,
) -> ApiResult<Json<Enrollment>> {
    require_admin(&user)?;
    validate_name(&req.name)?;
    let mut bytes = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    let token = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes);
    let expires_at = st
        .db
        .create_enrollment(
            &token_hash(&token),
            &req.name,
            &user.user_id,
            ENROLLMENT_TTL,
        )
        .await?;
    let (commands, note) = enrollment_commands(
        &st.public_url,
        &token,
        &st.executor_ca,
        env!("CARGO_PKG_VERSION"),
    );
    Ok(Json(Enrollment {
        commands,
        note,
        token,
        expires_at,
    }))
}

/// How an executor gets the CA certificate of a server with a private CA.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum ExecutorCa {
    /// The server certificate comes from a public CA.
    #[default]
    None,
    /// The commands download the CA from this URL.
    Url(String),
    /// The administrator copies this file of the server host to the machine.
    File(String),
}

impl ExecutorCa {
    /// The URL has precedence over the file. An empty value counts as not set.
    pub fn from_config(config: &super::ApiConfig) -> Self {
        fn set(v: &Option<String>) -> Option<&str> {
            v.as_deref().map(str::trim).filter(|v| !v.is_empty())
        }
        match (set(&config.executor_ca_url), set(&config.executor_ca_file)) {
            (Some(url), _) => Self::Url(url.to_owned()),
            (None, Some(file)) => Self::File(file.to_owned()),
            (None, None) => Self::None,
        }
    }
}

/// Quote a text as one argument for a POSIX shell.
fn sh_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

/// Quote a text as one argument for PowerShell.
fn ps_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "''"))
}

/// The directory name for the CA file of one server: its host and port, with only safe
/// characters. `enroll` stores the path of the file in its config, so the file must stay there.
/// One directory for each server keeps the CA files of two servers apart.
fn ca_dir_name(public_url: &str) -> String {
    let authority = public_url
        .split_once("://")
        .map_or(public_url, |(_, rest)| rest)
        .split('/')
        .next()
        .unwrap_or_default();
    let name: String = authority
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if name.is_empty() {
        "server".to_owned()
    } else {
        name
    }
}

/// The base URL of the release files. The installers and the archives are there.
const RELEASE_URL: &str = "https://github.com/ssttevee/perry-agent/releases/download";

/// The image of the executor for a release version.
fn executor_image(version: &str) -> String {
    format!("ghcr.io/ssttevee/perry-executor:{version}")
}

/// The enrollment commands for each OS, and a note for the administrator.
///
/// The commands download the installer of the release `version`. The installer downloads the
/// binary, enrolls it, and installs a service (`perry-executor install`).
fn enrollment_commands(
    public_url: &str,
    token: &str,
    ca: &ExecutorCa,
    version: &str,
) -> (EnrollmentCommands, Option<String>) {
    let url = public_url.trim_end_matches('/');
    let dir = ca_dir_name(url);
    let ca_args_unix = match ca {
        ExecutorCa::None => String::new(),
        ExecutorCa::Url(ca_url) => format!(" --ca-url {}", sh_quote(ca_url)),
        ExecutorCa::File(_) => format!(" --ca-cert \"$HOME/.perry-executor/{dir}/ca.crt\""),
    };
    let ca_args_windows = match ca {
        ExecutorCa::None => String::new(),
        ExecutorCa::Url(ca_url) => format!(" --ca-url {}", ps_quote(ca_url)),
        ExecutorCa::File(_) => {
            format!(" --ca-cert \"$env:USERPROFILE\\.perry-executor\\{dir}\\ca.crt\"")
        }
    };
    let unix = format!(
        "curl -fsSL {RELEASE_URL}/v{version}/install-executor.sh | sh -s -- --url {} --token {}{ca_args_unix}",
        sh_quote(url),
        sh_quote(token)
    );
    let windows = format!(
        "& ([scriptblock]::Create((Invoke-WebRequest -UseBasicParsing {}).Content)) --url {} --token {}{ca_args_windows}",
        ps_quote(&format!("{RELEASE_URL}/v{version}/install-executor.ps1")),
        ps_quote(url),
        ps_quote(token)
    );
    // The container reads the CA file from a mount.
    let (docker_prefix, docker_ca) = match ca {
        ExecutorCa::None => (String::new(), String::new()),
        ExecutorCa::Url(ca_url) => (
            format!(
                "mkdir -p \"$HOME/.perry-executor/{dir}\" && curl -fsSLo \"$HOME/.perry-executor/{dir}/ca.crt\" {} && ",
                sh_quote(ca_url)
            ),
            format!(
                " -v \"$HOME/.perry-executor/{dir}/ca.crt:/ca.crt:ro\" -e PERRY_EXECUTOR_CA_CERT=/ca.crt"
            ),
        ),
        ExecutorCa::File(_) => (
            String::new(),
            format!(
                " -v \"$HOME/.perry-executor/{dir}/ca.crt:/ca.crt:ro\" -e PERRY_EXECUTOR_CA_CERT=/ca.crt"
            ),
        ),
    };
    let docker = format!(
        "{docker_prefix}docker run -d --name perry-executor --restart unless-stopped -v perry-executor-data:/data{docker_ca} -e PERRY_EXECUTOR_URL={} -e PERRY_EXECUTOR_TOKEN={} {}",
        sh_quote(url),
        sh_quote(token),
        executor_image(version)
    );
    let note = match ca {
        ExecutorCa::File(path) => Some(format!(
            "The server uses a private CA. Copy the file {path} from the server host to \
             ~/.perry-executor/{dir}/ca.crt (Windows: %USERPROFILE%\\.perry-executor\\{dir}\\ca.crt) \
             on the machine. Create the directory first. Then run the command."
        )),
        _ => None,
    };
    (
        EnrollmentCommands {
            macos: unix.clone(),
            linux: unix,
            windows,
            docker,
        },
        note,
    )
}

/// `POST /executors/enroll` (no session: the token is the credential)
pub async fn enroll(
    State(st): State<AppState>,
    Body(req): Body<EnrollExecutorRequest>,
) -> ApiResult<Json<EnrollExecutorResponse>> {
    if parse_public_key(&req.public_key).is_none() {
        return Err(ApiErr::bad_request(
            "public_key must be an ed25519 public key (32 bytes) in base64",
        ));
    }
    if let Some(name) = &req.name {
        validate_name(name)?;
    }
    let caps = serde_json::to_string(&req.capabilities).map_err(ApiErr::internal)?;
    let row = st
        .db
        .enroll_executor(
            &token_hash(&req.token),
            &req.public_key,
            req.name.as_deref(),
            &caps,
        )
        .await
        .map_err(|e| match e {
            DbError::NotFound => ApiErr::new(
                StatusCode::UNAUTHORIZED,
                "invalid_token",
                "the enrollment token is not valid, was used or has expired",
            ),
            other => other.into(),
        })?;
    // The instance admins see the new runner in their list. It is offline until it connects.
    st.publish_executor_status(&row, ExecutorStatus::Offline)
        .await;
    Ok(Json(EnrollExecutorResponse {
        executor_id: mapping::id(&row.id)?,
        name: row.name,
    }))
}

/// `PATCH /executors/{id}` (instance admins)
pub async fn update(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path(id): Path<ExecutorId>,
    Body(req): Body<UpdateExecutorRequest>,
) -> ApiResult<Json<ExecutorInfo>> {
    require_admin(&user)?;
    let mut update = db::UpdateExecutor::default();
    if let Some(name) = req.name {
        validate_name(&name)?;
        update.name = Some(name);
    }
    if let Some(labels) = req.labels {
        if labels.len() > MAX_USER_LABELS {
            return Err(ApiErr::bad_request(format!(
                "an executor has at most {MAX_USER_LABELS} labels"
            )));
        }
        for (key, value) in &labels {
            if REPORTED_LABEL_KEYS.contains(&key.as_str()) {
                return Err(ApiErr::bad_request(format!(
                    "the label `{key}` is reported by the executor and cannot be set"
                )));
            }
            validate_label(key, value)?;
        }
        update.user_labels = Some(serde_json::to_string(&labels).map_err(ApiErr::internal)?);
    }
    if let Some(workspaces) = req.workspaces {
        update.workspaces = Some(match workspaces {
            None => None,
            Some(list) => {
                let mut ids: Vec<String> = list.iter().map(ToString::to_string).collect();
                ids.sort();
                ids.dedup();
                for ws in &ids {
                    if st.db.get_workspace(ws).await?.is_none() {
                        return Err(ApiErr::bad_request(format!(
                            "the workspace {ws} does not exist"
                        )));
                    }
                }
                Some(serde_json::to_string(&ids).map_err(ApiErr::internal)?)
            }
        });
    }
    let row = st
        .db
        .update_executor(&id.to_string(), update)
        .await
        .map_err(|e| match e {
            DbError::NotFound => ApiErr::not_found("executor"),
            DbError::Conflict(_) => ApiErr::conflict("another executor has this name"),
            other => other.into(),
        })?;
    Ok(Json(st.executor_info(&row, View::Admin)?))
}

/// `DELETE /executors/{id}` (instance admins): revoke the executor and close its socket.
pub async fn revoke(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path(id): Path<ExecutorId>,
) -> ApiResult<Json<ExecutorInfo>> {
    require_admin(&user)?;
    let row = st
        .db
        .revoke_executor(&id.to_string())
        .await
        .map_err(|e| match e {
            DbError::NotFound => ApiErr::not_found("executor"),
            other => other.into(),
        })?;
    // The connection task ends the terminals and the execs and sends the status event.
    st.executors.close(id);
    Ok(Json(st.executor_info(&row, View::Admin)?))
}

/// `POST /executors/{id}/delete` (instance admins): delete a revoked executor for ever.
/// A runner that is not revoked gives 409. Old rows keep the stored runner name.
pub async fn purge(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path(id): Path<ExecutorId>,
) -> ApiResult<StatusCode> {
    require_admin(&user)?;
    st.db
        .delete_revoked_executor(&id.to_string())
        .await
        .map_err(|e| match e {
            DbError::NotFound => ApiErr::not_found("executor"),
            DbError::Conflict(_) => ApiErr::conflict("revoke the executor before you delete it"),
            other => other.into(),
        })?;
    Ok(StatusCode::NO_CONTENT)
}

// ---- the requests of the home runner ----

fn error(code: &str, message: impl Into<String>) -> RunnerResponse {
    RunnerResponse::Error {
        code: code.to_owned(),
        message: message.into(),
    }
}

impl AppState {
    /// The session must belong to the workspace of the runner that asks. The error is the
    /// answer for the runner.
    #[allow(clippy::result_large_err)]
    async fn runner_session_row(
        &self,
        workspace: WorkspaceId,
        session: SessionId,
    ) -> Result<db::Session, RunnerResponse> {
        match self.db.get_session(&session.to_string()).await {
            Ok(Some(row)) if row.workspace_id == workspace.to_string() => Ok(row),
            Ok(_) => Err(error("invalid_input", "no such session in this workspace")),
            Err(err) => Err(error("internal", err.to_string())),
        }
    }

    /// Answer `list_executors`, `resolve_executor` and `exec_start`.
    pub(crate) async fn handle_executor_request(
        &self,
        workspace: WorkspaceId,
        body: RunnerRequest,
    ) -> RunnerResponse {
        match body {
            RunnerRequest::ListExecutors { session_id } => {
                if let Err(response) = self.runner_session_row(workspace, session_id).await {
                    return response;
                }
                let rows = match self.db.list_executors().await {
                    Ok(rows) => rows,
                    Err(err) => return error("internal", err.to_string()),
                };
                let ws = workspace.to_string();
                let executors = rows
                    .iter()
                    .filter(|r| r.revoked_at.is_none() && allows(r, &ws))
                    .map(|r| self.executor_info(r, View::Member))
                    .collect::<ApiResult<Vec<_>>>();
                match executors {
                    Ok(executors) => RunnerResponse::Executors { executors },
                    Err(err) => error(err.code, err.message),
                }
            }
            RunnerRequest::ResolveExecutor { session_id, target } => {
                if let Err(response) = self.runner_session_row(workspace, session_id).await {
                    return response;
                }
                match self.resolve_target(workspace, &target).await {
                    Ok(row) => match self.executor_info(&row, View::Member) {
                        Ok(executor) => RunnerResponse::Executor { executor },
                        Err(err) => error(err.code, err.message),
                    },
                    Err(err) => error(err.code, err.message),
                }
            }
            RunnerRequest::ExecStart {
                session_id,
                exec_id,
                target,
                snapshot,
                bundle_chunks,
                forced_files,
                command,
                timeout_s,
                sync_back,
                ..
            } => {
                let result = self
                    .start_exec(
                        workspace,
                        session_id,
                        exec_id.clone(),
                        &target,
                        snapshot,
                        bundle_chunks,
                        forced_files,
                        command,
                        timeout_s,
                        sync_back,
                    )
                    .await;
                // The record of the early chunks ends here, whatever the result is.
                self.executors.finish_pending(workspace, &exec_id);
                match result {
                    Ok(executor) => RunnerResponse::ExecAccepted { executor },
                    Err(response) => response,
                }
            }
            _ => error("unsupported", "not an executor request"),
        }
    }

    #[allow(clippy::too_many_arguments, clippy::result_large_err)]
    async fn start_exec(
        &self,
        workspace: WorkspaceId,
        session_id: SessionId,
        exec_id: String,
        target: &str,
        snapshot: String,
        bundle_chunks: u32,
        forced_files: Vec<perry_protocol::executor::ForcedFile>,
        command: Option<String>,
        timeout_s: u32,
        sync_back: bool,
    ) -> Result<ExecutorInfo, RunnerResponse> {
        let invalid = |message: &str| error("invalid_input", message);
        if exec_id.is_empty() || exec_id.len() > MAX_EXEC_ID_BYTES {
            return Err(invalid("exec_id must have 1 to 128 bytes"));
        }
        // A snapshot is a commit id. It goes to git on the executor: no option, no ref name.
        let hex = snapshot.len() >= 40
            && snapshot.len() <= 64
            && snapshot.bytes().all(|b| b.is_ascii_hexdigit());
        if !hex {
            return Err(invalid("snapshot must be a commit id in hex"));
        }
        if bundle_chunks > MAX_BUNDLE_CHUNKS {
            return Err(invalid("the bundle has too many chunks"));
        }
        if command.is_none() && (!forced_files.is_empty() || sync_back) {
            return Err(invalid("a sync only has no forced files and no sync_back"));
        }
        let mut forced_bytes = 0usize;
        for file in &forced_files {
            if !forced_path_is_valid(&file.path) {
                return Err(invalid("a forced file has a path that is not valid"));
            }
            forced_bytes += file.data_base64.len() / 4 * 3;
        }
        if forced_bytes > MAX_FORCED_FILES_BYTES {
            return Err(invalid("the forced files are larger than 10 MiB"));
        }
        let session = self.runner_session_row(workspace, session_id).await?;
        let row = self
            .resolve_target(workspace, target)
            .await
            .map_err(|e| error(e.code, e.message))?;
        let executor_id: ExecutorId = mapping::id(&row.id).map_err(|e| error(e.code, e.message))?;
        let info = self
            .executor_info(&row, View::Member)
            .map_err(|e| error(e.code, e.message))?;
        // Note the checkout first, so that an archive finds it. A failed exec leaves a pair
        // that only makes a harmless `checkout_remove` later.
        if let Err(err) = self
            .db
            .record_executor_checkout(&session.id, &row.id, &session.workspace_id)
            .await
        {
            return Err(error("internal", err.to_string()));
        }
        // The environment of the workspace goes with each command (design-v9 section 11.3). A
        // failed read does not stop the command: it runs with the environment of the executor.
        let env = match crate::layers::env::effective(&self.db, &workspace.to_string()).await {
            Ok(merged) => merged.to_map(),
            Err(err) => {
                tracing::warn!(%err, "cannot read the environment settings; sending none");
                Default::default()
            }
        };
        let params = ExecParams {
            workspace,
            session: session_id,
            exec_id,
            bundle_chunks,
            snapshot,
            forced_files,
            command,
            timeout_s: if timeout_s == 0 {
                0
            } else {
                timeout_s.min(MAX_TIMEOUT_SECS)
            },
            sync_back,
            env,
        };
        match self.executors.accept(executor_id, params) {
            Ok(()) => Ok(info),
            Err(AcceptError::Offline) => Err(error("offline", "the executor went offline")),
            Err(AcceptError::Invalid(why)) => Err(error("invalid_input", why)),
        }
    }
}

// ---- terminals on an executor ----

/// The time that an executor has to answer a terminal request.
const EXECUTOR_REQUEST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// The time that the home runner has to sync a snapshot for a terminal.
pub const EXECUTOR_SYNC_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(180);

fn executor_offline() -> ApiErr {
    ApiErr::new(
        StatusCode::CONFLICT,
        "executor_offline",
        "the executor is offline",
    )
}

impl AppState {
    /// A request to an executor. A failure maps to the runner error that the terminal code
    /// already handles.
    async fn executor_request(
        &self,
        executor: ExecutorId,
        build: impl FnOnce(perry_protocol::RequestId) -> perry_protocol::executor::ServerToExecutor,
    ) -> Result<perry_protocol::executor::ExecutorToServer, super::runner::RunnerError> {
        use super::executor_hub::RequestError;
        use super::runner::RunnerError;
        use perry_protocol::executor::ExecutorToServer;
        match self
            .executors
            .request(executor, build, EXECUTOR_REQUEST_TIMEOUT)
            .await
        {
            Ok(ExecutorToServer::Error { code, message, .. }) => {
                Err(RunnerError::Rejected { code, message })
            }
            Ok(answer) => Ok(answer),
            Err(RequestError::Timeout) => Err(RunnerError::Timeout),
            Err(RequestError::Offline | RequestError::Lost) => Err(RunnerError::Unavailable(
                "the executor is offline".to_owned(),
            )),
        }
    }

    pub(crate) async fn executor_terminal_close(
        &self,
        executor: ExecutorId,
        terminal_id: perry_protocol::TerminalId,
    ) -> Result<(), super::runner::RunnerError> {
        use perry_protocol::executor::ServerToExecutor;
        self.executor_request(executor, |id| ServerToExecutor::TerminalClose {
            id,
            terminal_id,
        })
        .await
        .map(|_| ())
    }

    pub(crate) async fn executor_terminal_unsubscribe(
        &self,
        executor: ExecutorId,
        terminal_id: perry_protocol::TerminalId,
    ) -> Result<(), super::runner::RunnerError> {
        use perry_protocol::executor::ServerToExecutor;
        self.executor_request(executor, |id| ServerToExecutor::TerminalUnsubscribe {
            id,
            terminal_id,
        })
        .await
        .map(|_| ())
    }

    pub(crate) async fn executor_terminal_subscribe(
        &self,
        executor: ExecutorId,
        terminal_id: perry_protocol::TerminalId,
    ) -> Result<super::runner::TerminalReplay, super::runner::RunnerError> {
        use super::runner::{RunnerError, TerminalReplay};
        use perry_protocol::executor::{ExecutorToServer, ServerToExecutor};
        let answer = self
            .executor_request(executor, |id| ServerToExecutor::TerminalSubscribe {
                id,
                terminal_id,
            })
            .await?;
        match answer {
            ExecutorToServer::TerminalReplay {
                offset,
                data,
                start_size,
                resizes,
                ..
            } => {
                let data = perry_protocol::terminal::decode(&data).ok_or_else(|| {
                    RunnerError::Rejected {
                        code: "invalid_replay".to_owned(),
                        message: "the replay is not base64".to_owned(),
                    }
                })?;
                Ok(TerminalReplay {
                    offset,
                    data,
                    start_size,
                    resizes,
                })
            }
            _ => Err(RunnerError::Rejected {
                code: "unexpected_answer".to_owned(),
                message: "the executor answered terminal_subscribe with another message".to_owned(),
            }),
        }
    }

    pub(crate) fn executor_terminal_input(
        &self,
        executor: ExecutorId,
        terminal_id: perry_protocol::TerminalId,
        bytes: &[u8],
    ) -> Result<(), super::runner::RunnerError> {
        use perry_protocol::executor::ServerToExecutor;
        let data = perry_protocol::terminal::encode(bytes);
        if self.executors.send(
            executor,
            ServerToExecutor::TerminalInput { terminal_id, data },
        ) {
            Ok(())
        } else {
            Err(super::runner::RunnerError::Unavailable(
                "the executor is offline".to_owned(),
            ))
        }
    }

    pub(crate) fn executor_terminal_resize(
        &self,
        executor: ExecutorId,
        terminal_id: perry_protocol::TerminalId,
        cols: u16,
        rows: u16,
    ) -> Result<(), super::runner::RunnerError> {
        use perry_protocol::executor::ServerToExecutor;
        if self.executors.send(
            executor,
            ServerToExecutor::TerminalResize {
                terminal_id,
                cols,
                rows,
            },
        ) {
            Ok(())
        } else {
            Err(super::runner::RunnerError::Unavailable(
                "the executor is offline".to_owned(),
            ))
        }
    }

    /// The executor of a new terminal: it exists, the workspace can use it and it is online.
    /// The REST create calls this before it takes a slot, so a refusal costs no title number.
    pub(crate) async fn executor_for_terminal(
        &self,
        workspace: WorkspaceId,
        executor: ExecutorId,
    ) -> ApiResult<db::Executor> {
        let row = self
            .db
            .get_executor(&executor.to_string())
            .await?
            .filter(|r| r.revoked_at.is_none())
            .ok_or_else(|| ApiErr::not_found("executor"))?;
        if !allows(&row, &workspace.to_string()) {
            return Err(ApiErr::forbidden("this workspace cannot use this executor"));
        }
        if !self.executors.is_online(executor) {
            return Err(executor_offline());
        }
        Ok(row)
    }

    /// Open a terminal on an executor: check the access, sync a snapshot through the home
    /// runner, then open the shell in the checkout. Returns the name of the executor.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn open_executor_terminal(
        &self,
        workspace: WorkspaceId,
        session: &db::Session,
        executor: ExecutorId,
        terminal_id: perry_protocol::TerminalId,
        req: &perry_protocol::rest::CreateTerminalRequest,
        title: &str,
        created_by: Option<perry_protocol::UserId>,
        created_at: &str,
    ) -> ApiResult<String> {
        use super::runner::RunnerError;
        use perry_protocol::executor::ServerToExecutor;
        let row = self.executor_for_terminal(workspace, executor).await?;
        let session_id: SessionId = mapping::id(&session.id)?;
        // The checkout must exist on the executor before the shell opens.
        self.runner
            .executor_sync(workspace, session_id, executor, EXECUTOR_SYNC_TIMEOUT)
            .await
            .map_err(|err| match err {
                RunnerError::Timeout => ApiErr::new(
                    StatusCode::GATEWAY_TIMEOUT,
                    "executor_sync_timeout",
                    "the code of the session was not synced to the executor in time",
                ),
                RunnerError::Rejected { code, .. }
                    if code == "offline" || code == "executor_lost" =>
                {
                    executor_offline()
                }
                RunnerError::Rejected { code, message } if code == "forbidden" => {
                    ApiErr::forbidden(message)
                }
                RunnerError::Rejected { code, .. } if code == "unsupported" => {
                    ApiErr::not_implemented(
                        "the workspace container is too old to sync code to an executor; recreate the workspace container",
                    )
                }
                other => other.into(),
            })?;
        let env = match crate::layers::env::effective(&self.db, &workspace.to_string()).await {
            Ok(merged) => merged.to_map(),
            Err(err) => {
                tracing::warn!(%err, "cannot read the environment settings; sending none");
                Default::default()
            }
        };
        let opened = self
            .executor_request(executor, |id| ServerToExecutor::TerminalOpen {
                id,
                terminal_id,
                workspace_id: workspace,
                session_id,
                cols: req.cols,
                rows: req.rows,
                title: Some(title.to_owned()),
                created_by,
                created_at: Some(created_at.to_owned()),
                env: env.clone(),
            })
            .await;
        match opened {
            Ok(_) => {}
            Err(RunnerError::Unavailable(_)) => return Err(executor_offline()),
            Err(RunnerError::Rejected { code, message }) if code == "no_checkout" => {
                return Err(ApiErr::new(
                    StatusCode::CONFLICT,
                    "executor_no_checkout",
                    message,
                ));
            }
            Err(err) => return Err(err.into()),
        }
        if let Err(err) = self
            .db
            .record_executor_checkout(&session.id, &row.id, &session.workspace_id)
            .await
        {
            tracing::warn!(%err, "cannot record a checkout");
        }
        Ok(row.name)
    }
}

// ---- checkout clean-up ----

impl AppState {
    /// Ask one executor to remove the checkout of a session. The pair leaves the table when
    /// the executor answers. An offline executor keeps the pair until it connects again.
    async fn remove_checkout(
        &self,
        executor: ExecutorId,
        workspace: WorkspaceId,
        session: SessionId,
    ) {
        use perry_protocol::executor::ServerToExecutor;
        let result = self
            .executor_request(executor, |id| ServerToExecutor::CheckoutRemove {
                id,
                workspace_id: workspace,
                session_id: session,
            })
            .await;
        match result {
            Ok(_) => {
                if let Err(err) = self
                    .db
                    .delete_due_checkout(&session.to_string(), &executor.to_string())
                    .await
                {
                    tracing::warn!(%err, "cannot forget a removed checkout");
                }
            }
            Err(err) => {
                tracing::debug!(%err, %executor, %session, "cannot remove a checkout; it stays due");
            }
        }
    }

    /// The session is archived or deleted. Mark its checkouts due and ask the online executors
    /// to remove them. The work runs in the background.
    pub async fn queue_checkout_removals(&self, session_id: &str) {
        let pairs = match self.db.mark_checkouts_due(session_id).await {
            Ok(pairs) => pairs,
            Err(err) => {
                tracing::warn!(%err, session = session_id, "cannot mark checkouts due");
                return;
            }
        };
        for pair in pairs {
            let (Ok(executor), Ok(workspace), Ok(session)) = (
                pair.executor_id.parse::<ExecutorId>(),
                pair.workspace_id.parse::<WorkspaceId>(),
                pair.session_id.parse::<SessionId>(),
            ) else {
                continue;
            };
            if !self.executors.is_online(executor) {
                continue;
            }
            let st = self.clone();
            tokio::spawn(async move { st.remove_checkout(executor, workspace, session).await });
        }
    }

    /// An executor connected: send the removals that are due. Stops when the connection is
    /// replaced.
    pub(crate) async fn send_due_checkout_removals(
        &self,
        executor: ExecutorId,
        generation: super::executor_hub::Generation,
    ) {
        let due = match self.db.due_checkouts(&executor.to_string()).await {
            Ok(due) => due,
            Err(err) => {
                tracing::warn!(%err, "cannot read the due checkouts");
                return;
            }
        };
        for pair in due {
            if self.executors.generation(executor) != Some(generation) {
                return;
            }
            let (Ok(workspace), Ok(session)) = (
                pair.workspace_id.parse::<WorkspaceId>(),
                pair.session_id.parse::<SessionId>(),
            ) else {
                continue;
            };
            self.remove_checkout(executor, workspace, session).await;
        }
    }
}

#[cfg(test)]
mod command_tests {
    use super::*;

    const V: &str = "0.0.1";

    #[test]
    fn without_a_private_ca_the_commands_have_no_ca_step() {
        let (c, note) = enrollment_commands("https://perry.example/", "tok", &ExecutorCa::None, V);
        assert_eq!(
            c.macos,
            "curl -fsSL https://github.com/ssttevee/perry-agent/releases/download/v0.0.1/install-executor.sh | sh -s -- --url 'https://perry.example' --token 'tok'"
        );
        assert_eq!(c.linux, c.macos);
        assert!(
            c.windows
                .contains("releases/download/v0.0.1/install-executor.ps1")
        );
        assert!(
            c.windows
                .ends_with("--url 'https://perry.example' --token 'tok'")
        );
        assert!(c.docker.starts_with("docker run -d "));
        assert!(c.docker.ends_with("ghcr.io/ssttevee/perry-executor:0.0.1"));
        assert!(c.docker.contains("-e PERRY_EXECUTOR_TOKEN='tok'"));
        assert!(!c.docker.contains("CA_CERT"));
        assert_eq!(note, None);
    }

    #[test]
    fn a_ca_url_goes_to_the_installer() {
        let ca = ExecutorCa::Url("http://10.0.0.2:9080/perry-ca.crt".into());
        let (c, note) = enrollment_commands("https://perry.example", "tok", &ca, V);
        assert_eq!(note, None);
        assert!(
            c.macos
                .ends_with("--ca-url 'http://10.0.0.2:9080/perry-ca.crt'")
        );
        assert!(
            c.windows
                .ends_with("--ca-url 'http://10.0.0.2:9080/perry-ca.crt'")
        );
        // Docker downloads the file first, then mounts it.
        let curl = c.docker.find("curl -fsSLo").unwrap();
        let run = c.docker.find("docker run").unwrap();
        assert!(curl < run);
        assert!(c.docker.contains("PERRY_EXECUTOR_CA_CERT=/ca.crt"));
    }

    #[test]
    fn a_ca_file_without_a_url_gives_a_note_and_a_local_path() {
        let ca = ExecutorCa::File("/etc/perry/ca.crt".into());
        let (c, note) = enrollment_commands("https://perry.example", "tok", &ca, V);
        assert!(!c.macos.contains("--ca-url"));
        assert!(
            c.macos
                .contains("--ca-cert \"$HOME/.perry-executor/perry.example/ca.crt\"")
        );
        assert!(
            c.windows
                .contains("--ca-cert \"$env:USERPROFILE\\.perry-executor\\perry.example\\ca.crt\"")
        );
        assert!(!c.docker.contains("curl"));
        let note = note.unwrap();
        assert!(note.contains("/etc/perry/ca.crt"), "{note}");
    }

    #[test]
    fn each_server_has_its_own_ca_directory() {
        assert_eq!(
            ca_dir_name("https://perry.example:9443/"),
            "perry.example_9443"
        );
        assert_eq!(ca_dir_name("https://a'b$(x)"), "a_b__x_");
        assert_eq!(ca_dir_name(""), "server");
        let ca = ExecutorCa::File("/ca".into());
        let (c, note) = enrollment_commands("https://perry.example:9443", "t", &ca, V);
        assert!(
            c.macos
                .contains("/.perry-executor/perry.example_9443/ca.crt")
        );
        assert!(note.unwrap().contains("perry.example_9443"));
    }

    #[test]
    fn the_version_picks_the_release() {
        let (c, _) = enrollment_commands("https://p", "t", &ExecutorCa::None, "1.2.3");
        assert!(c.macos.contains("/v1.2.3/install-executor.sh"));
        assert!(c.docker.ends_with("perry-executor:1.2.3"));
    }

    #[test]
    fn quotes_in_a_value_cannot_end_the_argument() {
        assert_eq!(sh_quote("a'b c"), r#"'a'\''b c'"#);
        assert_eq!(ps_quote("a'b c"), "'a''b c'");
        let ca = ExecutorCa::Url("http://h/x'y".into());
        let (c, _) = enrollment_commands("https://p", "t'k", &ca, V);
        assert!(c.macos.contains(r#"'http://h/x'\''y'"#));
        assert!(c.macos.contains(r#"--token 't'\''k'"#));
        assert!(c.windows.contains("'http://h/x''y'"));
        assert!(c.docker.contains(r#"'http://h/x'\''y'"#));
    }

    #[test]
    fn the_url_has_precedence_and_empty_values_count_as_unset() {
        let mut config = crate::api::ApiConfig::default();
        assert_eq!(ExecutorCa::from_config(&config), ExecutorCa::None);
        config.executor_ca_url = Some("  ".into());
        config.executor_ca_file = Some("/ca".into());
        assert_eq!(
            ExecutorCa::from_config(&config),
            ExecutorCa::File("/ca".into())
        );
        config.executor_ca_url = Some("http://h/ca".into());
        assert_eq!(
            ExecutorCa::from_config(&config),
            ExecutorCa::Url("http://h/ca".into())
        );
    }
}
