//! The `perry_schedule` tool (WI-161, design-v10 section 6).
//!
//! Each action calls the function of the REST route with the user of the call (`ctx.user`).
//! So the checks of the route apply: the right, the cron and time zone rules, the project
//! rule and the revision. This file checks the arguments and the rules that are specific to
//! an agent:
//!
//! - The target is in the workspace of the calling session.
//! - A shared session never reaches a private schedule, also not one of its own user. A
//!   private session reaches the shared schedules and the private schedules of its owner.
//! - A schedule that a private session creates is private (`private: true`). The argument
//!   list has no `private` key, so the model cannot choose it.
//!
//! All actions are `free` (design-v10 section 4.1), so `plan` gives only the text for the
//! record and for a dialog that the core does not show today.

use async_trait::async_trait;
use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, header};
use perry_protocol::rest::{CreateScheduleRequest, UpdateScheduleRequest};
use perry_protocol::{ScheduleId, WorkspaceId};
use serde::Serialize;
use serde_json::{Map, Value, json};

use super::{ActionCtx, AgentTool, Plan};
use crate::api::error::{ApiErr, ApiResult};
use crate::api::extract::{Auth, Body, Path};
use crate::api::schedules;
use crate::db::{self, Action};

pub(super) struct Tool;

/// The keys that describe a schedule. `project` is the id of the project (`project_id` in
/// the REST body).
const FIELD_KEYS: &[&str] = &[
    "name",
    "project",
    "cron",
    "timezone",
    "prompt",
    "model",
    "worktree_mode",
    "branch",
    "overlap",
    "catch_up",
    "enabled",
];

/// The keys that a create must have. The REST route has no default for them.
const CREATE_REQUIRED: &[&str] = &["name", "project", "cron", "timezone", "prompt"];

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

fn with_schedule(keys: &[&'static str]) -> Vec<&'static str> {
    let mut all = vec!["schedule"];
    all.extend_from_slice(keys);
    all
}

fn json_of<T: Serialize>(value: T) -> ApiResult<Value> {
    serde_json::to_value(value).map_err(ApiErr::internal)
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

fn name_of(row: &db::Schedule) -> String {
    format!("\"{}\" ({})", short(&row.name), row.id)
}

fn workspace_id(ctx: &ActionCtx<'_>) -> ApiResult<WorkspaceId> {
    ctx.workspace.id.parse().map_err(ApiErr::internal)
}

fn schedule_id(row: &db::Schedule) -> ApiResult<ScheduleId> {
    row.id.parse().map_err(ApiErr::internal)
}

/// The target schedule of an action. The user must have `action` on it, and the calling
/// session must be allowed to reach it.
async fn target(
    ctx: &ActionCtx<'_>,
    map: &Map<String, Value>,
    action: Action,
    write: bool,
) -> ApiResult<db::Schedule> {
    let id: ScheduleId = match map.get("schedule") {
        Some(Value::String(s)) => s
            .parse()
            .map_err(|_| ApiErr::bad_request("`schedule` is not a schedule id"))?,
        Some(Value::Null) | None => {
            return Err(ApiErr::bad_request("`schedule` is required"));
        }
        Some(_) => return Err(ApiErr::bad_request("`schedule` must be a string")),
    };
    let (row, workspace) = ctx
        .st
        .schedule_access(&ctx.user, &id.to_string(), action, write)
        .await?;
    // The tools work in the own workspace only (design-v10 section 4). A shared session never
    // reaches a private schedule, because the sessions of that schedule are private.
    if workspace.id != ctx.workspace.id || (row.private && !ctx.session.private) {
        return Err(ApiErr::not_found("schedule"));
    }
    Ok(row)
}

/// What `plan` saw of a target. `execute` compares it with the target that it finds.
fn identity(row: &db::Schedule) -> Value {
    json!({
        "schedule": row.id,
        "workspace": row.workspace_id,
        "private": row.private,
        "owner": row.created_by,
    })
}

fn check_identity(plan: &Plan, row: &db::Schedule) -> ApiResult<()> {
    if plan.data["target"] != identity(row) {
        return Err(ApiErr::conflict(
            "the schedule changed after the plan. Call the action again.",
        ));
    }
    Ok(())
}

fn plan_for(row: &db::Schedule, title: &str, message: String) -> Plan {
    Plan {
        target: row.id.clone(),
        title: title.to_owned(),
        message,
        data: json!({"target": identity(row), "revision": row.edit_revision}),
    }
}

/// The text of one value for a dialog.
fn show(value: &Value) -> String {
    match value {
        Value::String(s) => format!("\"{}\"", short(s)),
        other => short(&other.to_string()),
    }
}

/// The body of a REST request from the arguments: `project` becomes `project_id`.
fn body_of(map: &Map<String, Value>) -> Map<String, Value> {
    let mut body = Map::new();
    for (key, value) in map {
        match key.as_str() {
            "schedule" => {}
            "project" => {
                body.insert("project_id".to_owned(), value.clone());
            }
            _ => {
                body.insert(key.clone(), value.clone());
            }
        }
    }
    body
}

fn invalid(err: serde_json::Error) -> ApiErr {
    ApiErr::bad_request(format!("an argument is not valid: {err}"))
}

/// The request of a create. The defaults are those that the tool text names. `private` comes
/// from the calling session and never from the arguments.
fn create_request(
    ctx: &ActionCtx<'_>,
    map: &Map<String, Value>,
) -> ApiResult<CreateScheduleRequest> {
    for key in CREATE_REQUIRED {
        if matches!(map.get(*key), None | Some(Value::Null)) {
            return Err(ApiErr::bad_request(format!("`{key}` is required")));
        }
    }
    let mut body = body_of(map);
    for (key, default) in [
        ("worktree_mode", json!("fresh_worktree")),
        ("overlap", json!("skip")),
        ("catch_up", json!("skip")),
        ("enabled", json!(true)),
    ] {
        if matches!(body.get(key), None | Some(Value::Null)) {
            body.insert(key.to_owned(), default);
        }
    }
    body.insert("private".to_owned(), json!(ctx.session.private));
    serde_json::from_value(Value::Object(body)).map_err(invalid)
}

fn update_request(map: &Map<String, Value>) -> ApiResult<UpdateScheduleRequest> {
    let body = body_of(map);
    if body.is_empty() {
        return Err(ApiErr::bad_request(
            "nothing to change. Give at least one field.",
        ));
    }
    // A null in `name`, `cron` and the other plain fields is not a clear: the route has no
    // meaning for it, and serde would read it as "missing". Refuse it.
    for key in [
        "name",
        "cron",
        "timezone",
        "prompt",
        "worktree_mode",
        "overlap",
        "catch_up",
        "enabled",
    ] {
        if body.get(key) == Some(&Value::Null) {
            return Err(ApiErr::bad_request(format!(
                "`{key}` cannot be null. Only `model` and `branch` can be cleared."
            )));
        }
    }
    serde_json::from_value(Value::Object(body)).map_err(invalid)
}

/// The project must be in the workspace of the calling session. The route checks it again.
async fn check_project(ctx: &ActionCtx<'_>, project: &str) -> ApiResult<()> {
    match ctx.st.db.get_project(project).await? {
        Some(p) if p.workspace_id == ctx.workspace.id => Ok(()),
        _ => Err(ApiErr::bad_request("project not found in this workspace")),
    }
}

#[async_trait]
impl AgentTool for Tool {
    async fn plan(&self, ctx: &ActionCtx<'_>, action: &str, args: &Value) -> ApiResult<Plan> {
        match action {
            "list" => {
                object(args, &[])?;
                Ok(Plan {
                    target: ctx.workspace.id.clone(),
                    title: "List schedules".into(),
                    message: "List the schedules of this workspace.".into(),
                    data: Value::Null,
                })
            }
            "get" | "runs" => {
                let map = object(args, &["schedule"])?;
                let row = target(ctx, map, Action::View, false).await?;
                let (title, verb) = if action == "get" {
                    ("Read a schedule", "Read")
                } else {
                    ("List the runs of a schedule", "List the runs of")
                };
                Ok(plan_for(
                    &row,
                    title,
                    format!("{verb} the schedule {}.", name_of(&row)),
                ))
            }
            "create" => {
                let map = object(args, FIELD_KEYS)?;
                let request = create_request(ctx, map)?;
                let project = request
                    .project_id
                    .as_ref()
                    .map(ToString::to_string)
                    .unwrap_or_default();
                check_project(ctx, &project).await?;
                let privacy = if request.private {
                    " It is private."
                } else {
                    ""
                };
                Ok(Plan {
                    target: project.clone(),
                    title: "Create a schedule".into(),
                    message: format!(
                        "Create the schedule \"{}\" ({}, {}) in the project {project}.{privacy}",
                        short(&request.name),
                        short(&request.cron),
                        short(&request.timezone),
                    ),
                    data: json!({"project": project}),
                })
            }
            "update" => {
                let keys = with_schedule(FIELD_KEYS);
                let map = object(args, &keys)?;
                update_request(map)?;
                let row = target(ctx, map, Action::ManageSchedules, true).await?;
                if let Some(Value::String(project)) = map.get("project") {
                    check_project(ctx, project).await?;
                }
                let changes: Vec<String> = map
                    .iter()
                    .filter(|(k, _)| k.as_str() != "schedule")
                    .map(|(k, v)| format!("{k} = {}", show(v)))
                    .collect();
                Ok(plan_for(
                    &row,
                    "Change a schedule",
                    format!(
                        "Change the schedule {}: {}.",
                        name_of(&row),
                        changes.join(", ")
                    ),
                ))
            }
            "delete" => {
                let map = object(args, &["schedule"])?;
                let row = target(ctx, map, Action::ManageSchedules, true).await?;
                Ok(plan_for(
                    &row,
                    "Delete a schedule",
                    format!(
                        "Delete the schedule {} with its runs. A delete cannot be undone.",
                        name_of(&row)
                    ),
                ))
            }
            "run" => {
                let map = object(args, &["schedule"])?;
                let row = target(ctx, map, Action::ManageSchedules, true).await?;
                Ok(plan_for(
                    &row,
                    "Run a schedule now",
                    format!("Start a run of the schedule {} now.", name_of(&row)),
                ))
            }
            other => Err(ApiErr::bad_request(format!(
                "unknown action perry_schedule {other}"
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
                let Json(list) =
                    schedules::list(State(st), Auth(user), Path(workspace_id(ctx)?)).await?;
                let mut list = json_of(list)?;
                // A shared session never sees a private schedule, not even of its own user.
                let items: Vec<Value> = list["items"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|item| ctx.session.private || item["private"] != json!(true))
                    .collect();
                list["items"] = Value::Array(items);
                Ok(list)
            }
            "get" => {
                let map = object(args, &["schedule"])?;
                let row = target(ctx, map, Action::View, false).await?;
                check_identity(plan, &row)?;
                let Json(view) =
                    schedules::get(State(st), Auth(user), Path(schedule_id(&row)?)).await?;
                json_of(view)
            }
            "runs" => {
                let map = object(args, &["schedule"])?;
                let row = target(ctx, map, Action::View, false).await?;
                check_identity(plan, &row)?;
                let Json(list) =
                    schedules::runs(State(st), Auth(user), Path(schedule_id(&row)?)).await?;
                json_of(list)
            }
            "create" => {
                let map = object(args, FIELD_KEYS)?;
                let request = create_request(ctx, map)?;
                let project = request
                    .project_id
                    .as_ref()
                    .map(ToString::to_string)
                    .unwrap_or_default();
                if plan.data["project"] != json!(project) {
                    return Err(ApiErr::conflict(
                        "the arguments changed after the plan. Call the action again.",
                    ));
                }
                check_project(ctx, &project).await?;
                let (_, Json(view)) = schedules::create(
                    State(st),
                    Auth(user),
                    Path(workspace_id(ctx)?),
                    Body(request),
                )
                .await?;
                json_of(view)
            }
            "update" => {
                let keys = with_schedule(FIELD_KEYS);
                let map = object(args, &keys)?;
                let request = update_request(map)?;
                let row = target(ctx, map, Action::ManageSchedules, true).await?;
                check_identity(plan, &row)?;
                // The route repeats the revision test in SQL, so no edit can come between
                // the plan and the write.
                let revision = plan.data["revision"].as_i64().unwrap_or(row.edit_revision);
                let mut headers = HeaderMap::new();
                let value =
                    HeaderValue::from_str(&revision.to_string()).map_err(ApiErr::internal)?;
                headers.insert(header::IF_MATCH, value);
                let Json(view) = schedules::update(
                    State(st),
                    Auth(user),
                    Path(schedule_id(&row)?),
                    headers,
                    Body(request),
                )
                .await?;
                json_of(view)
            }
            "delete" => {
                let map = object(args, &["schedule"])?;
                let row = target(ctx, map, Action::ManageSchedules, true).await?;
                check_identity(plan, &row)?;
                let _ = schedules::delete(State(st), Auth(user), Path(schedule_id(&row)?)).await?;
                Ok(json!({"deleted": row.id}))
            }
            "run" => {
                let map = object(args, &["schedule"])?;
                let row = target(ctx, map, Action::ManageSchedules, true).await?;
                check_identity(plan, &row)?;
                let Json(out) =
                    schedules::run_now(State(st), Auth(user), Path(schedule_id(&row)?)).await?;
                json_of(out)
            }
            other => Err(ApiErr::bad_request(format!(
                "unknown action perry_schedule {other}"
            ))),
        }
    }
}

#[cfg(test)]
#[path = "schedule_tests.rs"]
mod tests;
