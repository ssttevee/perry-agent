//! Merge rules for `mcp.json`.
//!
//! pi reads `<agentDir>/mcp.json`. Its format is `{ "mcpServers": { "<name>": {...} } }`.
//! Perry joins the global file and the workspace file by server name. If both layers have a
//! server with the same name, the workspace entry replaces the global entry as a whole.
//! Other top-level keys follow the same rule: the workspace value replaces the global value.

use crate::LayerError;
use serde_json::{Map, Value};

/// Parse one `mcp.json`. The top-level value and `mcpServers` must be objects.
fn parse(layer: &'static str, bytes: &[u8]) -> Result<Map<String, Value>, LayerError> {
    let value: Value =
        serde_json::from_slice(bytes).map_err(|source| LayerError::McpJson { layer, source })?;
    let shape = |reason: &str| LayerError::McpShape {
        layer,
        reason: reason.to_owned(),
    };
    let Value::Object(map) = value else {
        return Err(shape("top-level value must be an object"));
    };
    match map.get("mcpServers") {
        None | Some(Value::Object(_)) => Ok(map),
        Some(_) => Err(shape("`mcpServers` must be an object")),
    }
}

/// Merge the two `mcp.json` files.
///
/// Returns `None` when neither layer has the file. Then Perry writes no `mcp.json`.
pub fn merge_mcp(
    global: Option<&[u8]>,
    workspace: Option<&[u8]>,
) -> Result<Option<Value>, LayerError> {
    if global.is_none() && workspace.is_none() {
        return Ok(None);
    }
    let mut out = Map::new();
    let mut servers = Map::new();
    for (layer, bytes) in [("global", global), ("workspace", workspace)] {
        let Some(bytes) = bytes else { continue };
        let mut map = parse(layer, bytes)?;
        if let Some(Value::Object(list)) = map.remove("mcpServers") {
            servers.extend(list);
        }
        out.extend(map);
    }
    out.insert("mcpServers".to_owned(), Value::Object(servers));
    Ok(Some(Value::Object(out)))
}
