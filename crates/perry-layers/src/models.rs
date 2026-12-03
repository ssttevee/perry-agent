//! Merge rules for `models.json` (WI-140).
//!
//! Pi reads `<agentDir>/models.json`: `{ "providers": { "<id>": {...} }, ... }`. A provider that
//! the admin adds in the Instance (global) layer must reach all workspaces, also those that have
//! their own `models.json`. So Perry joins the two files by provider id:
//!
//! - A provider id in one layer only goes into the result as it is.
//! - If both layers have the same provider id, the workspace entry replaces the global entry as
//!   a whole (also its `models` and `modelOverrides`). Perry does not merge inside an entry.
//! - Other top-level keys: the workspace value replaces the global value.
//!
//! The merge never fails. If only one layer has the file, its bytes stay as they are. If a file
//! is not valid JSON, or its shape is wrong, Perry does not merge: the workspace file wins as a
//! whole, like before this rule. Pi then reports the broken file, as it did before.

use serde_json::{Map, Value};

/// Parse a file that can be merged: a JSON object whose `providers` is absent or an object.
fn parse(bytes: &[u8]) -> Option<Map<String, Value>> {
    let Value::Object(map) = serde_json::from_slice(bytes).ok()? else {
        return None;
    };
    match map.get("providers") {
        None | Some(Value::Object(_)) => Some(map),
        Some(_) => None,
    }
}

/// The content of the generated `models.json`, or `None` when neither layer has the file.
pub fn merge_models(global: Option<&[u8]>, workspace: Option<&[u8]>) -> Option<Vec<u8>> {
    let (global, workspace) = match (global, workspace) {
        (None, None) => return None,
        (Some(bytes), None) | (None, Some(bytes)) => return Some(bytes.to_vec()),
        (Some(g), Some(w)) => (g, w),
    };
    let (Some(mut out), Some(mut ws)) = (parse(global), parse(workspace)) else {
        return Some(workspace.to_vec());
    };
    let ws_providers = match ws.remove("providers") {
        Some(Value::Object(list)) => list,
        _ => Map::new(),
    };
    let mut providers = match out.remove("providers") {
        Some(Value::Object(list)) => list,
        _ => Map::new(),
    };
    providers.extend(ws_providers);
    out.extend(ws);
    out.insert("providers".to_owned(), Value::Object(providers));
    let mut bytes =
        serde_json::to_vec_pretty(&Value::Object(out)).expect("a JSON value always serializes");
    bytes.push(b'\n');
    Some(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn merged(g: Option<&str>, w: Option<&str>) -> Option<Value> {
        let bytes = merge_models(g.map(str::as_bytes), w.map(str::as_bytes))?;
        Some(serde_json::from_slice(&bytes).unwrap())
    }

    #[test]
    fn no_file_gives_no_file_and_one_file_stays_as_it_is() {
        assert_eq!(merge_models(None, None), None);
        let text = "{ \"providers\": {}  }";
        assert_eq!(
            merge_models(Some(text.as_bytes()), None).unwrap(),
            text.as_bytes()
        );
        assert_eq!(
            merge_models(None, Some(text.as_bytes())).unwrap(),
            text.as_bytes()
        );
    }

    #[test]
    fn providers_join_by_id_and_the_workspace_entry_replaces_the_global_entry() {
        let g = r#"{"$schema": "g", "x-g": 1, "providers": {
            "inst": {"baseUrl": "http://llm.example.org/v1", "models": [{"id": "a"}]},
            "both": {"baseUrl": "http://g.example.org", "modelOverrides": {"m": {"name": "G"}}}}}"#;
        let w = r#"{"$schema": "w", "providers": {
            "both": {"baseUrl": "http://w.example.org"},
            "mine": {"baseUrl": "http://mine.example.org"}}}"#;
        let v = merged(Some(g), Some(w)).unwrap();
        assert_eq!(v["$schema"], "w");
        assert_eq!(v["x-g"], 1);
        assert_eq!(v["providers"]["inst"]["models"], json!([{"id": "a"}]));
        // The whole entry is replaced: nothing of the global `modelOverrides` stays.
        assert_eq!(
            v["providers"]["both"],
            json!({"baseUrl": "http://w.example.org"})
        );
        assert_eq!(
            v["providers"]["mine"],
            json!({"baseUrl": "http://mine.example.org"})
        );
    }

    #[test]
    fn a_workspace_file_without_providers_keeps_the_global_providers() {
        let v = merged(
            Some(r#"{"providers": {"inst": {"baseUrl": "http://llm.example.org"}}}"#),
            Some(r#"{"x-w": true}"#),
        )
        .unwrap();
        assert_eq!(v["providers"]["inst"]["baseUrl"], "http://llm.example.org");
        assert_eq!(v["x-w"], true);
    }

    #[test]
    fn a_file_that_does_not_parse_is_not_merged() {
        let ok = r#"{"providers": {"inst": {}}}"#;
        let w_bad = "not json";
        assert_eq!(
            merge_models(Some(ok.as_bytes()), Some(w_bad.as_bytes())).unwrap(),
            w_bad.as_bytes()
        );
        // A global file that is broken: the workspace file wins as a whole.
        let w = r#"{"providers": {"mine": {}}}"#;
        assert_eq!(
            merge_models(Some(b"[1]"), Some(w.as_bytes())).unwrap(),
            w.as_bytes()
        );
        // A `providers` that is not an object.
        let bad = r#"{"providers": []}"#;
        assert_eq!(
            merge_models(Some(ok.as_bytes()), Some(bad.as_bytes())).unwrap(),
            bad.as_bytes()
        );
    }
}
