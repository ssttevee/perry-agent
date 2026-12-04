//! The `perry_schedule` tool (WI-161). The core of WI-158 has no action of this tool yet: every call is
//! refused with `unsupported` before a confirmation or a record.
//!
//! The work item WI-161 replaces the body of this file. It does not change `mod.rs`. The levels of
//! its actions are in `levels.rs`. See `docs/design-v10.md` section 7.1.

use async_trait::async_trait;
use serde_json::Value;

use super::{ActionCtx, AgentTool, Plan};
use crate::api::error::{ApiErr, ApiResult};

pub(super) struct Tool;

#[async_trait]
impl AgentTool for Tool {
    async fn plan(&self, _ctx: &ActionCtx<'_>, _action: &str, _args: &Value) -> ApiResult<Plan> {
        Err(ApiErr::not_implemented(
            "this tool has no actions in this version of the server",
        ))
    }

    async fn execute(
        &self,
        _ctx: &ActionCtx<'_>,
        _action: &str,
        _args: &Value,
        _plan: &Plan,
    ) -> ApiResult<Value> {
        Err(ApiErr::not_implemented(
            "this tool has no actions in this version of the server",
        ))
    }
}
