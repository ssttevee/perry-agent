//! The `perry_session` tool (WI-159, design-v10 section 6).
//!
//! Each action calls the function of the REST route, with the user of the call (`ctx.user`).
//! So the checks of the route apply: the right, the privacy rule, the archive rules and the
//! locks. This file only checks the arguments, and the rules that are specific to an agent:
//!
//! - The target is in the workspace of the calling session.
//! - A shared session never reaches a private session, also not the private sessions of its
//!   own user (`Session::open_to_session`, design-v10 section 2.4).
//! - A session that the tool makes from a private session is private (design-v10 section 2.2).
//!   A fork or a side chat copies `private` from its target, so a private session cannot use
//!   them on a shared target.
//!
//! The levels are in `levels.rs`. `delete` needs a confirmation in a shared session. The
//! core asks for it. `plan` here only gives the text of the dialog.

use async_trait::async_trait;
use axum::Json;
use axum::extract::State;
use perry_protocol::rest::{
    CreateChatRequest, CreateSessionRequest, CreateSideChatRequest, ListSessionsQuery,
    SetModelRequest, UpdateSessionRequest,
};
use perry_protocol::{self as p, CompactRequest, ForkSessionRequest, SessionId};
use serde::Serialize;
use serde_json::{Map, Value, json};

use super::{ActionCtx, AgentTool, Plan};
use crate::api::error::{ApiErr, ApiResult};
use crate::api::extract::{Auth, Body, Path, Query};
use crate::api::sessions::DeleteQuery;
use crate::api::{children, fork, pi_parity, sessions};
use crate::db::{self, Action};

pub(super) struct Tool;

/// The fields of the session in a list. The full record is for `get`.
const LIST_FIELDS: &[&str] = &[
    "id",
    "title",
    "status",
    "project_id",
    "parent_session_id",
    "model",
    "trigger",
    "private",
    "created_at",
    "last_activity_at",
    "archived_at",
    "child_count",
];

const LIST_KEYS: &[&str] = &[
    "project",
    "status",
    "trigger",
    "archived",
    "parent",
    "include_delegates",
];
const CREATE_KEYS: &[&str] = &[
    "project",
    "title",
    "model",
    "thinking",
    "prompt",
    "mode",
    "base_branch",
    "links",
];

/// The arguments as an object that has only the allowed keys.
fn object<'a>(args: &'a Value, allowed: &[&str]) -> ApiResult<&'a Map<String, Value>> {
    let Some(map) = args.as_object() else {
        return Err(ApiErr::bad_request("the arguments must be an object"));
    };
    if let Some(key) = map.keys().find(|k| !allowed.contains(&k.as_str())) {
        return Err(ApiErr::bad_request(format!(
            "unknown argument `{key}`. This action takes: {}",
            allowed.join(", ")
        )));
    }
    Ok(map)
}

fn text(map: &Map<String, Value>, key: &str) -> ApiResult<Option<String>> {
    match map.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.clone())),
        Some(_) => Err(ApiErr::bad_request(format!("`{key}` must be a string"))),
    }
}

fn flag(map: &Map<String, Value>, key: &str) -> ApiResult<Option<bool>> {
    match map.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(b)) => Ok(Some(*b)),
        Some(_) => Err(ApiErr::bad_request(format!(
            "`{key}` must be true or false"
        ))),
    }
}

fn session_id(value: &str, key: &str) -> ApiResult<SessionId> {
    value
        .parse()
        .map_err(|_| ApiErr::bad_request(format!("`{key}` is not a session id")))
}

fn json_of<T: Serialize>(value: T) -> ApiResult<Value> {
    serde_json::to_value(value).map_err(|e| ApiErr::bad_request(e.to_string()))
}

/// A line of text for a dialog: one line, no more than 80 characters.
fn short(value: &str) -> String {
    let line = value.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() <= 80 {
        return line;
    }
    let cut: String = line.chars().take(79).collect();
    format!("{cut}…")
}

fn name_of(row: &db::Session) -> String {
    match row.title.as_deref().filter(|t| !t.trim().is_empty()) {
        Some(t) => format!("\"{}\" ({})", short(t), row.id),
        None => format!("an untitled session ({})", row.id),
    }
}

/// The target session of an action: `session`, or the calling session. The user must have
/// `action` on it, and the calling session must be allowed to reach it.
async fn target(
    ctx: &ActionCtx<'_>,
    map: &Map<String, Value>,
    action: Action,
    write: bool,
) -> ApiResult<db::Session> {
    let id = match text(map, "session")? {
        Some(s) => session_id(&s, "session")?.to_string(),
        None => ctx.session.id.clone(),
    };
    let (row, workspace) = ctx.st.session_access(&ctx.user, &id, action, write).await?;
    // The tools work in the own workspace only (design-v10 section 4).
    if workspace.id != ctx.workspace.id || !row.open_to_session(&ctx.session) {
        return Err(ApiErr::not_found("session"));
    }
    Ok(row)
}

/// What `plan` saw of a target. `execute` compares it with the target that it finds.
fn identity(row: &db::Session) -> Value {
    json!({
        "session": row.id,
        "workspace": row.workspace_id,
        "private": row.private,
        "owner": row.created_by,
    })
}

fn check_identity(plan: &Plan, row: &db::Session) -> ApiResult<()> {
    let seen = &plan.data["target"];
    if *seen != identity(row) {
        return Err(ApiErr::conflict(
            "the session changed after the plan. Call the action again.",
        ));
    }
    Ok(())
}

/// A fork and a side chat take `private` from the target. A private session must not make a
/// shared session that holds a copy of its context.
fn require_private_result(ctx: &ActionCtx<'_>, row: &db::Session, what: &str) -> ApiResult<()> {
    if ctx.session.private && !row.private {
        return Err(ApiErr::bad_request(format!(
            "a private session cannot {what} a shared session, because the new session would be shared"
        )));
    }
    Ok(())
}

/// The route reads the privacy of the source under its own lock, and the owner can make the
/// source shared (`PATCH`) at the same time, without that lock. The tool cannot take the lock
/// of the route (it is not reentrant). So the tool checks the new session after the route. A
/// shared result of a private session is archived, and the call fails. A prompt of a side
/// chat can be sent before this check. Follow-up: the route must do the check (WI-159 log).
async fn ensure_private_result(ctx: &ActionCtx<'_>, out: &Value) -> ApiResult<()> {
    if !ctx.session.private {
        return Ok(());
    }
    let new = if out["session"].is_object() {
        &out["session"]
    } else {
        out
    };
    if new["private"] == json!(true) {
        return Ok(());
    }
    if let Some(id) = new["id"].as_str().and_then(|i| i.parse::<SessionId>().ok()) {
        let _ = sessions::update(
            State(ctx.st.clone()),
            Auth(ctx.user.clone()),
            Path(id),
            Body(UpdateSessionRequest {
                title: None,
                archived: Some(true),
                private: None,
            }),
        )
        .await;
    }
    Err(ApiErr::conflict(
        "the source session became shared during the call, so the new session was shared. The server archived it.",
    ))
}

/// The error of a step that follows a step that is done already.
fn after_done(err: ApiErr, done: &str) -> ApiErr {
    ApiErr::new(
        err.status,
        err.code,
        format!("{} Already done and not undone: {done}.", err.message),
    )
}

/// The sessions that `row` is a descendant of, and the session itself.
async fn is_self_or_ancestor(ctx: &ActionCtx<'_>, row: &db::Session) -> ApiResult<bool> {
    let mut next = Some(ctx.session.clone());
    let mut guard = 0;
    while let Some(current) = next {
        if current.id == row.id {
            return Ok(true);
        }
        guard += 1;
        if guard > 16 {
            break;
        }
        next = match &current.parent_session_id {
            Some(parent) => ctx.st.db.get_session(parent).await?,
            None => None,
        };
    }
    Ok(false)
}

fn plan_for(row: &db::Session, title: &str, message: String, extra: Value) -> Plan {
    Plan {
        target: row.id.clone(),
        title: title.to_owned(),
        message,
        data: json!({"target": identity(row), "extra": extra}),
    }
}

#[async_trait]
impl AgentTool for Tool {
    async fn plan(&self, ctx: &ActionCtx<'_>, action: &str, args: &Value) -> ApiResult<Plan> {
        match action {
            "list" => {
                object(args, LIST_KEYS)?;
                query_of(args)?;
                Ok(Plan {
                    target: ctx.workspace.id.clone(),
                    title: "List sessions".into(),
                    message: "List the sessions of this workspace.".into(),
                    data: Value::Null,
                })
            }
            "get" => {
                let map = object(args, &["session"])?;
                let row = target(ctx, map, Action::View, false).await?;
                Ok(plan_for(
                    &row,
                    "Read a session",
                    format!("Read the state of the session {}.", name_of(&row)),
                    Value::Null,
                ))
            }
            "create" => plan_create(ctx, args).await,
            "update" => plan_update(ctx, args).await,
            "compact" => {
                let map = object(args, &["session", "instructions"])?;
                text(map, "instructions")?;
                let row = target(ctx, map, Action::UseSessions, true).await?;
                Ok(plan_for(
                    &row,
                    "Compact a session",
                    format!("Compact the context of the session {}.", name_of(&row)),
                    Value::Null,
                ))
            }
            "fork" => {
                let map = object(args, &["session", "entry_id"])?;
                let entry = text(map, "entry_id")?
                    .ok_or_else(|| ApiErr::bad_request("`entry_id` is required"))?;
                let row = target(ctx, map, Action::UseSessions, true).await?;
                require_private_result(ctx, &row, "fork")?;
                Ok(plan_for(
                    &row,
                    "Fork a session",
                    format!(
                        "Make a new session from the entry {} of the session {}.",
                        short(&entry),
                        name_of(&row)
                    ),
                    Value::Null,
                ))
            }
            "side_chat" => {
                let map = object(args, &["session", "prompt", "client_request_id"])?;
                text(map, "prompt")?;
                text(map, "client_request_id")?;
                let row = target(ctx, map, Action::UseSessions, true).await?;
                require_private_result(ctx, &row, "start a side chat of")?;
                Ok(plan_for(
                    &row,
                    "Start a side chat",
                    format!("Start a side chat of the session {}.", name_of(&row)),
                    Value::Null,
                ))
            }
            "abort" => {
                let map = object(args, &["session"])?;
                let row = target(ctx, map, Action::UseSessions, true).await?;
                Ok(plan_for(
                    &row,
                    "Stop a session",
                    format!("Stop the current turn of the session {}.", name_of(&row)),
                    Value::Null,
                ))
            }
            "delete" => {
                let map = object(args, &["session"])?;
                let row = target(ctx, map, Action::UseSessions, true).await?;
                if is_self_or_ancestor(ctx, &row).await? {
                    return Err(ApiErr::bad_request(
                        "a session cannot delete itself or its parent. Archive it, or ask a person to delete it.",
                    ));
                }
                let archived = if row.archived_at.is_some() {
                    ""
                } else {
                    " The server archives it first."
                };
                Ok(plan_for(
                    &row,
                    "Delete a session",
                    format!(
                        "Delete the session {} with its history and its children. A delete cannot be undone.{archived}",
                        name_of(&row)
                    ),
                    Value::Null,
                ))
            }
            other => Err(ApiErr::bad_request(format!(
                "unknown action perry_session {other}"
            ))),
        }
    }

    async fn execute(
        &self,
        ctx: &ActionCtx<'_>,
        action: &str,
        args: &Value,
        plan: &Plan,
    ) -> ApiResult<Value> {
        let st = ctx.st.clone();
        let user = ctx.user.clone();
        match action {
            "list" => {
                let query = query_of(args)?;
                let Json(list) = sessions::list(
                    State(st),
                    Auth(user),
                    Path(ctx.workspace.id.parse().map_err(internal)?),
                    Query(query),
                )
                .await?;
                let mut list = json_of(list)?;
                let items = list["items"].as_array().cloned().unwrap_or_default();
                // A shared session never sees a private session, not even of its own user.
                let items: Vec<Value> = items
                    .iter()
                    .filter(|item| ctx.session.private || item["private"] != json!(true))
                    .map(|item| {
                        let mut brief = Map::new();
                        for key in LIST_FIELDS {
                            if let Some(v) = item.get(*key) {
                                brief.insert((*key).to_owned(), v.clone());
                            }
                        }
                        Value::Object(brief)
                    })
                    .collect();
                // The count of hidden private sessions is for the app of an admin.
                list["items"] = Value::Array(items);
                list.as_object_mut().map(|m| m.remove("hidden_private"));
                Ok(list)
            }
            "get" => {
                let map = object(args, &["session"])?;
                let row = target(ctx, map, Action::View, false).await?;
                check_identity(plan, &row)?;
                let Json(view) = sessions::get(State(st), Auth(user), Path(sid(&row)?)).await?;
                json_of(view)
            }
            "create" => exec_create(ctx, args, plan).await,
            "update" => exec_update(ctx, args, plan).await,
            "compact" => {
                let map = object(args, &["session", "instructions"])?;
                let row = target(ctx, map, Action::UseSessions, true).await?;
                check_identity(plan, &row)?;
                let Json(out) = pi_parity::compact(
                    State(st),
                    Auth(user),
                    Path(sid(&row)?),
                    Body(CompactRequest {
                        instructions: text(map, "instructions")?,
                    }),
                )
                .await?;
                json_of(out)
            }
            "fork" => {
                let map = object(args, &["session", "entry_id"])?;
                let row = target(ctx, map, Action::UseSessions, true).await?;
                check_identity(plan, &row)?;
                require_private_result(ctx, &row, "fork")?;
                let entry_id = text(map, "entry_id")?.unwrap_or_default();
                let (_, Json(out)) = fork::fork(
                    State(st),
                    Auth(user),
                    Path(sid(&row)?),
                    Body(ForkSessionRequest { entry_id }),
                )
                .await?;
                let out = json_of(out)?;
                ensure_private_result(ctx, &out).await?;
                Ok(out)
            }
            "side_chat" => {
                let map = object(args, &["session", "prompt", "client_request_id"])?;
                let row = target(ctx, map, Action::UseSessions, true).await?;
                check_identity(plan, &row)?;
                require_private_result(ctx, &row, "start a side chat of")?;
                let (_, Json(out)) = children::create_side_chat(
                    State(st),
                    Auth(user),
                    Path(sid(&row)?),
                    Body(CreateSideChatRequest {
                        prompt: text(map, "prompt")?,
                        client_request_id: text(map, "client_request_id")?,
                    }),
                )
                .await?;
                let out = json_of(out)?;
                ensure_private_result(ctx, &out).await?;
                Ok(out)
            }
            "abort" => {
                let map = object(args, &["session"])?;
                let row = target(ctx, map, Action::UseSessions, true).await?;
                check_identity(plan, &row)?;
                let _ = sessions::abort(State(st), Auth(user), Path(sid(&row)?)).await?;
                Ok(json!({"aborted": row.id}))
            }
            "delete" => {
                let map = object(args, &["session"])?;
                let row = target(ctx, map, Action::UseSessions, true).await?;
                check_identity(plan, &row)?;
                if is_self_or_ancestor(ctx, &row).await? {
                    return Err(ApiErr::bad_request(
                        "a session cannot delete itself or its parent",
                    ));
                }
                // The route deletes an archived session only. The dialog said that the
                // archive comes first.
                if row.archived_at.is_none() {
                    let _ = sessions::update(
                        State(st.clone()),
                        Auth(user.clone()),
                        Path(sid(&row)?),
                        Body(UpdateSessionRequest {
                            title: None,
                            archived: Some(true),
                            private: None,
                        }),
                    )
                    .await?;
                }
                let _ = sessions::delete(
                    State(st),
                    Auth(user),
                    Path(sid(&row)?),
                    Query(DeleteQuery::default()),
                )
                .await?;
                Ok(json!({"deleted": row.id}))
            }
            other => Err(ApiErr::bad_request(format!(
                "unknown action perry_session {other}"
            ))),
        }
    }
}

fn internal(_: impl std::fmt::Display) -> ApiErr {
    ApiErr::new(
        axum::http::StatusCode::INTERNAL_SERVER_ERROR,
        "internal",
        "the server has an id that is not valid",
    )
}

fn sid(row: &db::Session) -> ApiResult<SessionId> {
    row.id.parse().map_err(internal)
}

/// The query of a list. The keys are those of `GET /workspaces/{ws}/sessions`.
fn query_of(args: &Value) -> ApiResult<ListSessionsQuery> {
    let map = object(args, LIST_KEYS)?;
    serde_json::from_value(Value::Object(map.clone()))
        .map_err(|e| ApiErr::bad_request(format!("the list arguments are not valid: {e}")))
}

// ---- create ----

/// The project of a create call. `None` means a chat.
async fn create_project(
    ctx: &ActionCtx<'_>,
    map: &Map<String, Value>,
) -> ApiResult<Option<db::Project>> {
    let Some(raw) = text(map, "project")? else {
        return Ok(None);
    };
    let id: p::ProjectId = raw
        .parse()
        .map_err(|_| ApiErr::bad_request("`project` is not a project id"))?;
    let (project, workspace) = ctx
        .st
        .project_access(&ctx.user, &id.to_string(), Action::UseSessions, true)
        .await?;
    if workspace.id != ctx.workspace.id {
        return Err(ApiErr::not_found("project"));
    }
    if project.archived_at.is_some() {
        return Err(ApiErr::conflict("the project is archived"));
    }
    Ok(Some(project))
}

fn links_of(map: &Map<String, Value>) -> ApiResult<Vec<SessionId>> {
    match map.get("links") {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Array(items)) => items
            .iter()
            .map(|v| {
                v.as_str()
                    .ok_or_else(|| ApiErr::bad_request("`links` must be a list of session ids"))
                    .and_then(|s| session_id(s, "links"))
            })
            .collect(),
        Some(_) => Err(ApiErr::bad_request("`links` must be a list of session ids")),
    }
}

fn mode_of(map: &Map<String, Value>) -> ApiResult<Option<p::SessionMode>> {
    match text(map, "mode")? {
        None => Ok(None),
        Some(m) => serde_json::from_value(Value::String(m))
            .map(Some)
            .map_err(|_| ApiErr::bad_request("`mode` must be `checkout` or `worktree`")),
    }
}

async fn plan_create(ctx: &ActionCtx<'_>, args: &Value) -> ApiResult<Plan> {
    let map = object(args, CREATE_KEYS)?;
    let project = create_project(ctx, map).await?;
    let mode = mode_of(map)?;
    let base = text(map, "base_branch")?;
    if project.is_none() && (mode.is_some() || base.is_some()) {
        return Err(ApiErr::bad_request(
            "`mode` and `base_branch` are for a session in a project. A chat has none.",
        ));
    }
    if let Some(base) = &base {
        crate::api::validate_ref("base_branch", base)?;
    }
    links_of(map)?;
    for key in ["title", "model", "thinking", "prompt"] {
        text(map, key)?;
    }
    let (target, kind) = match &project {
        Some(project) => (
            project.id.clone(),
            format!("in the project {}", project.name),
        ),
        None => (ctx.workspace.id.clone(), "as a chat".to_owned()),
    };
    let privacy = if ctx.session.private {
        "private"
    } else {
        "shared"
    };
    Ok(Plan {
        target,
        title: "Create a session".into(),
        message: format!("Create a new {privacy} session {kind}."),
        data: json!({"project": project.map(|p| p.id), "private": ctx.session.private}),
    })
}

async fn exec_create(ctx: &ActionCtx<'_>, args: &Value, plan: &Plan) -> ApiResult<Value> {
    let map = object(args, CREATE_KEYS)?;
    let project = create_project(ctx, map).await?;
    let seen = plan.data["project"].as_str();
    if project.as_ref().map(|p| p.id.as_str()) != seen {
        return Err(ApiErr::conflict(
            "the project changed after the plan. Call the action again.",
        ));
    }
    // A session that a private session makes is private (design-v10 section 2.2).
    let private = ctx.session.private;
    let st = ctx.st.clone();
    let user = ctx.user.clone();
    let links = links_of(map)?;
    let out = match project {
        Some(project) => {
            sessions::create(
                State(st),
                Auth(user),
                Path(project.id.parse().map_err(internal)?),
                Body(CreateSessionRequest {
                    mode: mode_of(map)?.unwrap_or(p::SessionMode::Worktree),
                    base_branch: text(map, "base_branch")?,
                    title: text(map, "title")?,
                    model: text(map, "model")?,
                    prompt: text(map, "prompt")?,
                    links,
                    thinking: text(map, "thinking")?,
                    client_request_id: None,
                    attachments: Vec::new(),
                    private,
                }),
            )
            .await?
            .1
            .0
        }
        None => {
            sessions::create_chat(
                State(st),
                Auth(user),
                Path(ctx.workspace.id.parse().map_err(internal)?),
                Body(CreateChatRequest {
                    title: text(map, "title")?,
                    model: text(map, "model")?,
                    prompt: text(map, "prompt")?,
                    links,
                    thinking: text(map, "thinking")?,
                    client_request_id: None,
                    attachments: Vec::new(),
                    private,
                }),
            )
            .await?
            .1
            .0
        }
    };
    json_of(out)
}

// ---- update ----

const UPDATE_KEYS: &[&str] = &[
    "session", "title", "archived", "provider", "model_id", "thinking",
];

/// The changes of an update call, checked.
struct Changes {
    title: Option<String>,
    archive: bool,
    model: Option<SetModelRequest>,
}

fn changes_of(map: &Map<String, Value>) -> ApiResult<Changes> {
    let title = text(map, "title")?;
    let provider = text(map, "provider")?;
    let model_id = text(map, "model_id")?;
    let thinking = text(map, "thinking")?;
    let archive = match flag(map, "archived")? {
        Some(true) => true,
        Some(false) => {
            return Err(ApiErr::bad_request(
                "an archive cannot be undone. Do not give `archived: false`.",
            ));
        }
        None => false,
    };
    let model = match (provider, model_id) {
        (Some(provider), Some(model_id)) => {
            if provider.is_empty() || model_id.is_empty() {
                return Err(ApiErr::bad_request(
                    "`provider` and `model_id` must not be empty",
                ));
            }
            Some(SetModelRequest {
                provider,
                model_id,
                thinking: thinking.clone(),
            })
        }
        (None, None) => {
            if thinking.is_some() {
                return Err(ApiErr::bad_request(
                    "`thinking` needs `provider` and `model_id`. Give the current model to change only the thinking level.",
                ));
            }
            None
        }
        _ => {
            return Err(ApiErr::bad_request(
                "give `provider` and `model_id` together",
            ));
        }
    };
    if title.is_none() && !archive && model.is_none() {
        return Err(ApiErr::bad_request(
            "give at least one change: `title`, `archived`, or `provider` with `model_id`",
        ));
    }
    Ok(Changes {
        title,
        archive,
        model,
    })
}

async fn plan_update(ctx: &ActionCtx<'_>, args: &Value) -> ApiResult<Plan> {
    let map = object(args, UPDATE_KEYS)?;
    let changes = changes_of(map)?;
    let row = target(ctx, map, Action::UseSessions, true).await?;
    let mut parts = Vec::new();
    if let Some(title) = &changes.title {
        parts.push(format!("set the title to \"{}\"", short(title)));
    }
    if let Some(model) = &changes.model {
        let level = model
            .thinking
            .as_deref()
            .map(|t| format!(" with the thinking level {}", short(t)))
            .unwrap_or_default();
        parts.push(format!(
            "set the model to {}/{}{level}",
            short(&model.provider),
            short(&model.model_id)
        ));
    }
    if changes.archive {
        parts.push("archive it".to_owned());
    }
    Ok(plan_for(
        &row,
        "Change a session",
        format!("For the session {}: {}.", name_of(&row), parts.join(", ")),
        Value::Null,
    ))
}

async fn exec_update(ctx: &ActionCtx<'_>, args: &Value, plan: &Plan) -> ApiResult<Value> {
    let map = object(args, UPDATE_KEYS)?;
    let changes = changes_of(map)?;
    let row = target(ctx, map, Action::UseSessions, true).await?;
    check_identity(plan, &row)?;
    let id = sid(&row)?;
    let st = ctx.st.clone();
    let user = ctx.user.clone();
    // The routes are separate, so a failure of a later step leaves the earlier steps done.
    // The model comes first. The archive is last, because an archived session cannot change.
    let mut view = None;
    let mut model_done = false;
    if let Some(model) = changes.model {
        let Json(out) =
            sessions::set_model(State(st.clone()), Auth(user.clone()), Path(id), Body(model))
                .await?;
        view = Some(json_of(out)?);
        model_done = true;
    }
    if changes.title.is_some() || changes.archive {
        let Json(out) = sessions::update(
            State(st),
            Auth(user),
            Path(id),
            Body(UpdateSessionRequest {
                title: changes.title,
                archived: changes.archive.then_some(true),
                private: None,
            }),
        )
        .await
        .map_err(|e| {
            if model_done {
                after_done(e, "the model change")
            } else {
                e
            }
        })?;
        view = Some(json_of(out.session)?);
    }
    Ok(json!({"session": view}))
}

#[cfg(test)]
#[path = "session_tests.rs"]
mod tests;
