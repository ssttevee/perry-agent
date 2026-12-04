//! The tool `perry_test` for the tests of the core. It exists only in a test build. It changes
//! nothing: `execute` only notes the call in memory.

use std::sync::Mutex;

use async_trait::async_trait;
use serde_json::{Value, json};

use super::{ActionCtx, AgentTool, Plan};
use crate::api::error::{ApiErr, ApiResult};

/// The markers of the calls that ran. A test uses a marker of its own.
static EXECUTED: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// How often the call with this marker ran.
pub(super) fn executed(marker: &str) -> usize {
    EXECUTED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .filter(|m| *m == marker)
        .count()
}

pub(super) struct Tool;

#[async_trait]
impl AgentTool for Tool {
    async fn plan(&self, ctx: &ActionCtx<'_>, action: &str, args: &Value) -> ApiResult<Plan> {
        // A test makes a private session shared while the call is between the check and the
        // change.
        if args.get("share").and_then(Value::as_bool) == Some(true) {
            ctx.st.db.make_session_shared(&ctx.session.id).await?;
        }
        let Some(marker) = args.get("marker").and_then(Value::as_str) else {
            return Err(ApiErr::bad_request("marker is required"));
        };
        Ok(Plan {
            target: format!("test:{marker}"),
            title: format!("Run {action}?"),
            message: format!("The test action {action} with the marker {marker}."),
            data: json!({"marker": marker}),
        })
    }

    async fn execute(
        &self,
        ctx: &ActionCtx<'_>,
        action: &str,
        args: &Value,
        plan: &Plan,
    ) -> ApiResult<Value> {
        if args.get("fail").and_then(Value::as_bool) == Some(true) {
            return Err(ApiErr::conflict("the test action failed"));
        }
        let marker = plan.data["marker"].as_str().unwrap_or_default().to_owned();
        EXECUTED
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(marker.clone());
        Ok(json!({
            "ran": action,
            "marker": marker,
            "user": ctx.user.user_id,
            "level": ctx.level.as_str(),
        }))
    }
}
