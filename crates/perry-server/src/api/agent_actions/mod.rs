//! The core of the agent actions (WI-158, design-v10 sections 3 to 6).
//!
//! Three tools use it: `perry_session`, `perry_config` and `perry_schedule`. A tool call goes
//! through the runner loopback to `RunnerRequest::AgentAction`, and `handle` below is the only
//! way in. The gate runs in this order, and a tool module cannot skip a step:
//!
//! 1. The session must exist and belong to the workspace of the runner that asks.
//! 2. The user of the call is found ([`acting_user`], section 3 of the design). No person means
//!    no call.
//! 3. The row of the level table ([`levels`]) is found. An unknown tool or action is refused.
//! 4. The level `no` and a missing right refuse the call. The refusal is recorded.
//! 5. The tool checks the arguments and the target, and names what will change
//!    ([`AgentTool::plan`]). It changes nothing.
//! 6. The level `confirm` asks the user in the app and waits ([`confirm`]). All checks run
//!    again after the answer.
//! 7. A change adds a record before the tool runs ([`AgentTool::execute`]), and the record gets
//!    its result after.
//!
//! The extension is not a part of this. The checks are in the server, so a call that goes
//! around the extension (for example `curl` to the loopback of the runner) gets them too.
//! How to add an action: `docs/design-v10.md` section 7.1.

mod config;
pub mod confirm;
pub mod levels;
mod schedule;
mod session;
#[cfg(test)]
mod test_tool;
#[cfg(test)]
mod tests;

use async_trait::async_trait;
use axum::http::StatusCode;
use perry_protocol::runner::RunnerResponse;
use perry_protocol::{SessionId, WorkspaceId};
use serde_json::Value;

use super::error::{ApiErr, ApiResult};
use super::state::AppState;
use crate::db::{self, NewAgentAction};
use crate::identity::{AuthMethod, AuthenticatedUser};
use confirm::{Dialog, Verdict};
use levels::{Level, Row};

/// What a tool says about a call after it checked the arguments. The server shows it to the
/// user, and the record keeps `target`.
// The tool items (WI-159 to WI-161) read the fields. The stubs of this item do not.
#[allow(dead_code)]
#[derive(Debug, Clone, Default)]
pub struct Plan {
    /// A short safe name of what changes: an id, a path or a name. It goes to the record. It
    /// never has a secret value or the raw arguments.
    pub target: String,
    /// The title of the dialog.
    pub title: String,
    /// The text of the dialog: what changes. For a config file: the path and a short diff.
    /// For a secret: the name only.
    pub message: String,
    /// What the tool resolved (ids, the state that it saw). [`AgentTool::execute`] gets it back,
    /// so the action does what the user saw.
    pub data: Value,
}

/// What a tool module gets for a call that passed the gate.
// The tool items (WI-159 to WI-161) read the fields. The stubs of this item do not.
#[allow(dead_code)]
pub struct ActionCtx<'a> {
    pub st: &'a AppState,
    /// The user of the call (design-v10 section 3). Use it for the REST code of the tool, so
    /// that the checks of the route apply (for example `session_access`).
    pub user: AuthenticatedUser,
    /// The session that makes the call.
    pub session: db::Session,
    /// The workspace of the session.
    pub workspace: db::Workspace,
    /// The level that applies to this call.
    pub level: Level,
}

/// One tool: the part of the core that a tool item writes.
#[async_trait]
pub trait AgentTool: Send + Sync {
    /// Check the arguments and the target. Change nothing. A failure goes to the agent as it
    /// is. The result names what `execute` will change.
    async fn plan(&self, ctx: &ActionCtx<'_>, action: &str, args: &Value) -> ApiResult<Plan>;

    /// Do the action. The gate has checked the level, the right and the confirmation. Use the
    /// same code as the REST route, and keep its checks. `plan` is the result of `plan` for
    /// the same `args`.
    async fn execute(
        &self,
        ctx: &ActionCtx<'_>,
        action: &str,
        args: &Value,
        plan: &Plan,
    ) -> ApiResult<Value>;
}

/// The module of a tool. A tool item replaces the body of its own module and leaves this
/// function as it is.
fn tool(name: &str) -> Option<&'static dyn AgentTool> {
    match name {
        levels::SESSION_TOOL => Some(&session::Tool),
        levels::CONFIG_TOOL => Some(&config::Tool),
        levels::SCHEDULE_TOOL => Some(&schedule::Tool),
        #[cfg(test)]
        "perry_test" => Some(&test_tool::Tool),
        _ => None,
    }
}

fn denied(message: impl Into<String>) -> ApiErr {
    ApiErr::new(StatusCode::FORBIDDEN, "denied", message)
}

fn forbidden(message: impl Into<String>) -> ApiErr {
    ApiErr::forbidden(message)
}

/// The error as a runner answer. The codes are in `RunnerRequest::AgentAction`.
fn to_response(err: ApiErr) -> RunnerResponse {
    let code = match err.code {
        "bad_request" | "invalid_request" => "invalid_input",
        "not_implemented" => "unsupported",
        "timeout" => "timeout",
        other => other,
    };
    RunnerResponse::Error {
        code: code.to_owned(),
        message: err.message,
    }
}

/// The user of a call (design-v10 section 3): the owner of a private session, or the user who
/// sent the last prompt of a shared one.
///
/// A delegate and a side chat have the user of their root session. A delegate gets its prompt
/// from the owner of the parent, not from the person who steered the parent, so the prompts of
/// a child do not name the right person.
///
/// `None` when no person sent a prompt. The call then fails.
pub async fn acting_user(st: &AppState, session: &db::Session) -> ApiResult<Option<String>> {
    let mut root = session.clone();
    // A chain has a few levels. The limit stops a loop in bad data.
    for _ in 0..8 {
        let Some(parent) = root.parent_session_id.clone() else {
            break;
        };
        match st.db.get_session(&parent).await? {
            Some(p) => root = p,
            None => break,
        }
    }
    if session.private || root.private {
        // Children of a private session have its owner. A shared child of a private root
        // cannot say more than the owner of the root.
        return Ok(Some(root.created_by.clone()));
    }
    Ok(st.db.last_prompt_user(&root.id).await?)
}

/// What the gate knows about a call after the checks.
struct Gate {
    ctx_user: AuthenticatedUser,
    session: db::Session,
    workspace: db::Workspace,
    level: Level,
}

/// The checks that run before the call and again after a confirmation: the session, the user,
/// the level and the right. `expected_user` is the user of the first run.
async fn check(
    st: &AppState,
    workspace_id: WorkspaceId,
    session_id: SessionId,
    row: &'static Row,
    expected_user: Option<&str>,
) -> ApiResult<Gate> {
    let session = st
        .db
        .get_session(&session_id.to_string())
        .await?
        .filter(|s| s.workspace_id == workspace_id.to_string())
        .ok_or_else(|| ApiErr::not_found("session"))?;
    let workspace = st
        .db
        .get_workspace(&session.workspace_id)
        .await?
        .ok_or_else(|| ApiErr::not_found("workspace"))?;
    let Some(user_id) = acting_user(st, &session).await? else {
        return Err(forbidden(
            "no person sent a prompt to this session, so no user can own this action",
        ));
    };
    if expected_user.is_some_and(|u| u != user_id) {
        return Err(forbidden(
            "the user of the session changed during the confirmation",
        ));
    }
    let Some(user) = st.db.get_user(&user_id).await? else {
        return Err(forbidden("the user of this session does not exist"));
    };
    let ctx_user = AuthenticatedUser {
        user_id: user.id.clone(),
        is_admin: user.is_admin,
        method: AuthMethod::Agent,
    };
    // A private session belongs to its owner only. The same rule as for a user of the API.
    if !session.visible_to(&user.id) {
        return Err(ApiErr::not_found("session"));
    }
    let level = row.level(session.private);
    if level == Level::No {
        return Err(forbidden(format!(
            "this action is not available to an agent in a {} session",
            if session.private { "private" } else { "shared" }
        )));
    }
    if !st.db.can(&user.id, row.right, Some(&workspace.id)).await?
        || !st
            .db
            .can(&user.id, db::Action::View, Some(&workspace.id))
            .await?
    {
        return Err(forbidden(
            "the user of this session does not have the right for this action",
        ));
    }
    if row.writes && workspace.archived_at.is_some() {
        return Err(ApiErr::conflict("the workspace is archived"));
    }
    Ok(Gate {
        ctx_user,
        session,
        workspace,
        level,
    })
}

/// The record of a call. A failure to write a refusal does not change the refusal.
async fn record_end(
    st: &AppState,
    gate_info: &RecordInfo<'_>,
    result: &str,
    confirmed_by: Option<&str>,
) {
    let new = gate_info.row(result, confirmed_by);
    if let Err(err) = st.db.insert_agent_action(new).await {
        tracing::error!(%err, "cannot write the record of an agent action");
    }
}

struct RecordInfo<'a> {
    workspace_id: &'a str,
    session_id: &'a str,
    user_id: &'a str,
    tool: &'a str,
    action: &'a str,
    target: &'a str,
    level: &'a str,
}

impl<'a> RecordInfo<'a> {
    fn row(&self, result: &'a str, confirmed_by: Option<&'a str>) -> NewAgentAction<'a> {
        NewAgentAction {
            workspace_id: self.workspace_id,
            session_id: self.session_id,
            user_id: self.user_id,
            tool: self.tool,
            action: self.action,
            target: self.target,
            level: self.level,
            confirmed_by,
            result,
        }
    }
}

/// `RunnerRequest::AgentAction`: the gate and the dispatch of an agent action.
///
/// `workspace` is the workspace of the runner that sent the request. The session must be in it.
pub(crate) async fn handle(
    st: &AppState,
    workspace: WorkspaceId,
    session_id: SessionId,
    tool_name: String,
    action: String,
    args: Value,
) -> RunnerResponse {
    match run(st, workspace, session_id, &tool_name, &action, &args).await {
        Ok(result) => RunnerResponse::AgentActionResult { result },
        Err(err) => to_response(err),
    }
}

async fn run(
    st: &AppState,
    workspace: WorkspaceId,
    session_id: SessionId,
    tool_name: &str,
    action: &str,
    args: &Value,
) -> ApiResult<Value> {
    // 3. The row. No row, no call.
    let (Some(row), Some(tool)) = (levels::find(tool_name, action), tool(tool_name)) else {
        return Err(ApiErr::bad_request(format!(
            "unknown action {tool_name} {action}"
        )));
    };
    let args = if args.is_null() {
        &Value::Object(Default::default())
    } else {
        args
    };
    // 1, 2 and 4. The checks. A refusal that comes from the level or from a right is recorded.
    let sid = session_id.to_string();
    let gate = match check(st, workspace, session_id, row, None).await {
        Ok(g) => g,
        Err(err) => {
            if row.writes && err.code == "forbidden" {
                record_refusal(st, workspace, session_id, row).await;
            }
            return Err(err);
        }
    };
    let ctx = ActionCtx {
        st,
        user: gate.ctx_user.clone(),
        session: gate.session.clone(),
        workspace: gate.workspace.clone(),
        level: gate.level,
    };
    // 5. The plan.
    let plan = tool.plan(&ctx, action, args).await?;
    let user_id = gate.ctx_user.user_id.clone();
    let info = |level: Level| RecordInfo {
        workspace_id: &gate.workspace.id,
        session_id: &sid,
        user_id: &user_id,
        tool: row.tool,
        action: row.action,
        target: &plan.target,
        level: level.as_str(),
    };
    // 6. The confirmation.
    let mut confirmed_by = None;
    let mut ctx = ctx;
    if gate.level == Level::Confirm {
        let verdict = confirm::ask(
            st,
            workspace,
            session_id,
            &user_id,
            Dialog {
                title: &plan.title,
                message: &plan.message,
            },
            st.agent_confirms.wait(),
        )
        .await;
        let (result, error) = match verdict {
            Verdict::Allow => ("", None),
            Verdict::Deny => ("denied", Some(denied("the user said no. Nothing changed."))),
            Verdict::Timeout => (
                "timeout",
                Some(ApiErr::new(
                    StatusCode::REQUEST_TIMEOUT,
                    "timeout",
                    "the user did not answer in time. Nothing changed.",
                )),
            ),
            Verdict::Cancelled => (
                "cancelled",
                Some(ApiErr::new(
                    StatusCode::CONFLICT,
                    "cancelled",
                    "the session stopped before the user answered. Nothing changed.",
                )),
            ),
        };
        if let Some(err) = error {
            record_end(st, &info(gate.level), result, None).await;
            return Err(err);
        }
        // The state can change during the wait. Check it all again, with the same user. A
        // change of the level (a private session became shared) counts too.
        match check(st, workspace, session_id, row, Some(&user_id)).await {
            Ok(again) => {
                ctx = ActionCtx {
                    st,
                    user: again.ctx_user,
                    session: again.session,
                    workspace: again.workspace,
                    level: again.level,
                };
            }
            Err(err) => {
                record_end(st, &info(gate.level), "refused", None).await;
                return Err(err);
            }
        }
        confirmed_by = Some(user_id.clone());
    }
    // A free action: check again right before the change. A private session that became
    // shared in the meantime can make the level `confirm`. Then the action does not run
    // without the question. The agent can call again.
    if gate.level != Level::Confirm {
        let again = check(st, workspace, session_id, row, Some(&user_id)).await?;
        if again.level != gate.level {
            return Err(ApiErr::conflict(
                "the level of this action changed. Call it again.",
            ));
        }
        ctx = ActionCtx {
            st,
            user: again.ctx_user,
            session: again.session,
            workspace: again.workspace,
            level: again.level,
        };
    }
    // 7. The record before the change. If it fails, nothing changes.
    let record_id = if row.writes {
        let new = info(gate.level).row("started", confirmed_by.as_deref());
        match st.db.insert_agent_action(new).await {
            Ok(id) => Some(id),
            Err(err) => {
                tracing::error!(%err, "cannot write the record of an agent action");
                return Err(ApiErr::new(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "internal",
                    "the server cannot write the record of this action, so nothing changed",
                ));
            }
        }
    } else {
        None
    };
    let outcome = tool.execute(&ctx, action, args, &plan).await;
    if let Some(id) = record_id {
        let result = if outcome.is_ok() { "done" } else { "failed" };
        if let Err(err) = st.db.finish_agent_action(&id, result).await {
            tracing::error!(%err, "cannot finish the record of an agent action");
        }
    }
    outcome
}

/// A refusal has no plan, so its target is `-`.
async fn record_refusal(st: &AppState, workspace: WorkspaceId, session: SessionId, row: &Row) {
    let sid = session.to_string();
    let session_row = match st.db.get_session(&sid).await {
        Ok(Some(r)) => r,
        _ => return,
    };
    let user = match acting_user(st, &session_row).await {
        Ok(Some(u)) => u,
        // No person: the record needs a user, so there is no row.
        _ => return,
    };
    let level = row.level(session_row.private);
    let ws = workspace.to_string();
    let info = RecordInfo {
        workspace_id: &ws,
        session_id: &sid,
        user_id: &user,
        tool: row.tool,
        action: row.action,
        target: "-",
        level: level.as_str(),
    };
    record_end(st, &info, "refused", None).await;
}
