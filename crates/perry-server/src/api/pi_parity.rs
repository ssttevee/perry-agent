//! The pi parity endpoints (design-v4 section 7.1).
//!
//! - `GET /workspaces/{ws}/commands?project=` lists the slash commands of pi (`View`).
//! - `POST /sessions/{s}/compact`, `/bash`, `/bash/abort`, `/queue/clear`, `/retry/abort`,
//!   `/export` and `/reload` need `UseSessions` and an active session.
//! - `GET /sessions/{s}/stats` and `GET /sessions/{s}/export.html` need `View`.
//!
//! The server never sends `set_steering_mode`, `set_follow_up_mode`, `set_auto_compaction` or
//! `set_auto_retry`: pi writes those into `settings.json`.
//!
//! An old runner answers a new request with `unsupported`. The API then gives 501.

use std::collections::HashMap;
use std::sync::Mutex;

use axum::Json;
use axum::extract::State;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use perry_protocol::rest::Empty;
use perry_protocol::{
    BashRequest, BashResponse, ClearQueueResponse, CommandsResponse, CompactRequest,
    CompactResponse, ExportResponse, ProjectId, SessionId, SessionStats, StatsResponse,
    WorkspaceId,
};
use serde::Deserialize;
use serde_json::{Value, json};

use super::error::{ApiErr, ApiResult};
use super::extract::{Auth, Body, Path, Query};
use super::mapping;
use super::runner::RunnerError;
use super::sessions::{check_rpc, ensure_started};
use super::state::AppState;
use crate::db::{self, Action};

/// The longest user bash command.
const MAX_BASH_COMMAND: usize = 64 * 1024;

/// The last stats of each session. Memory only.
#[derive(Default)]
pub struct ParityState {
    stats: Mutex<HashMap<SessionId, SessionStats>>,
}

impl ParityState {
    /// Keep the stats of a `stats` session event. Other events do nothing.
    pub fn observe(&self, session: SessionId, event: &Value) {
        if event.get("type").and_then(Value::as_str) != Some("stats") {
            return;
        }
        match serde_json::from_value::<SessionStats>(event.clone()) {
            Ok(stats) => {
                self.stats
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(session, stats);
            }
            Err(err) => tracing::debug!(%err, "a stats event has a wrong shape"),
        }
    }

    fn get(&self, session: SessionId) -> Option<SessionStats> {
        self.stats
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&session)
            .cloned()
    }
}

/// The usage totals of a `stats` session event: cost, input tokens (with the cache tokens)
/// and output tokens. `None` for other events, a wrong shape, a bad cost or an overflow.
pub fn usage_of_event(event: &Value) -> Option<(f64, i64, i64)> {
    if event.get("type").and_then(Value::as_str) != Some("stats") {
        return None;
    }
    let stats = serde_json::from_value::<SessionStats>(event.clone()).ok()?;
    if !stats.cost.is_finite() || stats.cost < 0.0 {
        return None;
    }
    let t = &stats.tokens;
    let tokens_in = t
        .input
        .checked_add(t.cache_read)?
        .checked_add(t.cache_write)?;
    Some((
        stats.cost,
        i64::try_from(tokens_in).ok()?,
        i64::try_from(t.output).ok()?,
    ))
}

/// Map the error of a parity request. These codes have a meaning for the client.
fn parity_err(err: RunnerError) -> ApiErr {
    match err {
        RunnerError::Rejected { code, .. } if code == "unsupported" => ApiErr::new(
            StatusCode::NOT_IMPLEMENTED,
            "runner_outdated",
            "the workspace container is too old for this feature: recreate the workspace container",
        ),
        RunnerError::Rejected { code, message } if code == "busy" => {
            ApiErr::new(StatusCode::CONFLICT, "busy", message)
        }
        RunnerError::Rejected { code, .. } if code == "not_found" => ApiErr::not_found("export"),
        RunnerError::Rejected { code, message } if code == "too_large" => {
            ApiErr::new(StatusCode::PAYLOAD_TOO_LARGE, "too_large", message)
        }
        other => other.into(),
    }
}

/// A pi command that needs a running process. A session without one has nothing to abort or
/// clear, so `None` is not an error for those commands.
async fn rpc_if_running(
    st: &AppState,
    ws: WorkspaceId,
    sid: SessionId,
    command: Value,
) -> ApiResult<Option<Value>> {
    match st.runner.rpc(ws, sid, command).await {
        Ok(response) => Ok(Some(check_rpc(response)?)),
        Err(RunnerError::Rejected { code, .. })
            if matches!(code.as_str(), "not_running" | "unknown_session") =>
        {
            Ok(None)
        }
        Err(err) => Err(parity_err(err)),
    }
}

/// Load a session for a change: the right `UseSessions`, and the session is not archived.
async fn mutable(
    st: &AppState,
    user: &crate::identity::AuthenticatedUser,
    sid: SessionId,
) -> ApiResult<(db::Session, WorkspaceId)> {
    let (row, workspace) = st
        .session_access(user, &sid.to_string(), Action::UseSessions, true)
        .await?;
    if row.archived_at.is_some() {
        return Err(ApiErr::conflict("the session is archived"));
    }
    Ok((row, mapping::id(&workspace.id)?))
}

#[derive(Debug, Deserialize)]
pub struct CommandsQuery {
    #[serde(default)]
    pub project: Option<ProjectId>,
}

pub async fn commands(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path(ws): Path<WorkspaceId>,
    Query(q): Query<CommandsQuery>,
) -> ApiResult<Json<CommandsResponse>> {
    let ws_id = ws.to_string();
    st.authorize(&user, &ws_id, Action::View).await?;
    let cwd = match q.project {
        Some(project) => {
            let (project, _) = st
                .project_access(&user, &project.to_string(), Action::View, false)
                .await?;
            // A project of another workspace does not exist for this workspace.
            if project.workspace_id != ws_id {
                return Err(ApiErr::not_found("project"));
            }
            project.path
        }
        None => st.ws_root.clone(),
    };
    let items = st.runner.commands(ws, cwd).await.map_err(parity_err)?;
    Ok(Json(CommandsResponse { items }))
}

pub async fn compact(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path(sid): Path<SessionId>,
    Body(req): Body<CompactRequest>,
) -> ApiResult<Json<CompactResponse>> {
    let (row, ws) = mutable(&st, &user, sid).await?;
    ensure_started(&st, &row).await?;
    let mut command = json!({"type": "compact"});
    if let Some(text) = req.instructions.filter(|t| !t.trim().is_empty()) {
        command["customInstructions"] = json!(text);
    }
    let response = st.runner.rpc(ws, sid, command).await.map_err(parity_err)?;
    let response = check_rpc(response)?;
    let data = response.get("data").unwrap_or(&Value::Null);
    Ok(Json(CompactResponse {
        summary: data
            .get("summary")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        tokens_before: data.get("tokensBefore").and_then(Value::as_u64),
    }))
}

pub async fn stats(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path(sid): Path<SessionId>,
) -> ApiResult<Json<StatsResponse>> {
    st.session_access(&user, &sid.to_string(), Action::View, false)
        .await?;
    Ok(Json(StatsResponse {
        stats: st.parity.get(sid),
    }))
}

pub async fn bash(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path(sid): Path<SessionId>,
    Body(req): Body<BashRequest>,
) -> ApiResult<Json<BashResponse>> {
    let (row, ws) = mutable(&st, &user, sid).await?;
    if req.command.trim().is_empty() {
        return Err(ApiErr::bad_request("command must not be empty"));
    }
    if req.command.len() > MAX_BASH_COMMAND {
        return Err(ApiErr::bad_request("command is too long"));
    }
    ensure_started(&st, &row).await?;
    let command = json!({
        "type": "bash",
        "command": req.command,
        "excludeFromContext": req.exclude_from_context,
    });
    let response = st.runner.rpc(ws, sid, command).await.map_err(parity_err)?;
    let response = check_rpc(response)?;
    let data = response.get("data").unwrap_or(&Value::Null);
    Ok(Json(BashResponse {
        output: data
            .get("output")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        exit_code: data
            .get("exitCode")
            .and_then(Value::as_i64)
            .and_then(|c| i32::try_from(c).ok()),
        cancelled: data.get("cancelled").and_then(Value::as_bool) == Some(true),
        truncated: data.get("truncated").and_then(Value::as_bool) == Some(true),
    }))
}

pub async fn bash_abort(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path(sid): Path<SessionId>,
) -> ApiResult<Json<Empty>> {
    let (_, ws) = mutable(&st, &user, sid).await?;
    rpc_if_running(&st, ws, sid, json!({"type": "abort_bash"})).await?;
    Ok(Json(Empty {}))
}

pub async fn retry_abort(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path(sid): Path<SessionId>,
) -> ApiResult<Json<Empty>> {
    let (_, ws) = mutable(&st, &user, sid).await?;
    rpc_if_running(&st, ws, sid, json!({"type": "abort_retry"})).await?;
    Ok(Json(Empty {}))
}

pub async fn queue_clear(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path(sid): Path<SessionId>,
) -> ApiResult<Json<ClearQueueResponse>> {
    let (_, ws) = mutable(&st, &user, sid).await?;
    let Some(response) = rpc_if_running(&st, ws, sid, json!({"type": "clear_queue"})).await? else {
        return Ok(Json(ClearQueueResponse::default()));
    };
    let data = response.get("data").unwrap_or(&Value::Null);
    let list = |key: &str| -> Vec<String> {
        data.get(key)
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default()
    };
    Ok(Json(ClearQueueResponse {
        steering: list("steering"),
        follow_up: list("followUp"),
    }))
}

/// The path of the export file inside the runner.
fn export_path(st: &AppState, sid: SessionId) -> String {
    format!("{}/.perry/exports/{sid}.html", st.ws_root)
}

pub async fn export(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path(sid): Path<SessionId>,
) -> ApiResult<Json<ExportResponse>> {
    let (row, ws) = mutable(&st, &user, sid).await?;
    ensure_started(&st, &row).await?;
    let path = export_path(&st, sid);
    let response = st
        .runner
        .rpc(ws, sid, json!({"type": "export_html", "outputPath": path}))
        .await
        .map_err(parity_err)?;
    check_rpc(response)?;
    Ok(Json(ExportResponse { path }))
}

pub async fn export_html(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path(sid): Path<SessionId>,
) -> ApiResult<Response> {
    let (_, workspace) = st
        .session_access(&user, &sid.to_string(), Action::View, false)
        .await?;
    let html = st
        .runner
        .read_export(mapping::id(&workspace.id)?, sid)
        .await
        .map_err(parity_err)?;
    // The file comes from pi and holds the transcript. A download does not run it in the
    // origin of Perry: `attachment` and the `sandbox` policy both stop that.
    Ok((
        [
            (header::CONTENT_TYPE, "text/html; charset=utf-8".to_owned()),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"perry-session-{sid}.html\""),
            ),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff".to_owned()),
            (header::CONTENT_SECURITY_POLICY, "sandbox".to_owned()),
            (header::CACHE_CONTROL, "no-store".to_owned()),
        ],
        html,
    )
        .into_response())
}

pub async fn reload(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path(sid): Path<SessionId>,
) -> ApiResult<Json<Empty>> {
    let (_, ws) = mutable(&st, &user, sid).await?;
    match st.runner.reload_session(ws, sid).await {
        Ok(()) => {}
        // The runner does not know the session: no process runs, and the next start reads the
        // new files.
        Err(RunnerError::Rejected { code, .. }) if code == "unknown_session" => {}
        Err(err) => return Err(parity_err(err)),
    }
    Ok(Json(Empty {}))
}
