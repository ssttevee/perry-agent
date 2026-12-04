//! Delegates in the fixture (design-v2 section 7).
//!
//! A prompt with the word `delegate` makes the scripted agent call a fake `delegate` tool. The
//! fixture adds a child session (trigger `delegate`, `parent_session_id` set) and runs a short
//! scripted turn in it. The tool call carries `details.session_id`, so a UI can link the call to
//! the child session. Like the real server, the list of the workspace leaves delegates out
//! unless the query has `include_delegates=true` or `parent=<id>`.

use super::{
    REPLY, Shared, St, assistant_entry, authorized, clock, emit, list, pause, publish_session,
    session_json, set_status, stream_text, user_entry,
};
use axum::extract::{Path, State};
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};
use std::sync::Arc;

const CALL_ID: &str = "call-delegate-1";

/// `GET /sessions/{s}/delegates`: the delegates of a session, oldest first.
pub(crate) async fn delegates(State(sh): St, h: HeaderMap, Path(s): Path<String>) -> Response {
    if !authorized(&h) {
        return (
            axum::http::StatusCode::UNAUTHORIZED,
            r#"{"code":"unauthorized","message":"sign in first"}"#,
        )
            .into_response();
    }
    let items = sh
        .state
        .lock()
        .unwrap()
        .sessions
        .iter()
        .filter(|x| x["parent_session_id"] == s.as_str() && x["trigger"] == "delegate")
        .cloned()
        .collect();
    list(items)
}

/// Used by the list of the workspace: should this session be in it?
pub(crate) fn in_list(session: &Value, query: &std::collections::HashMap<String, String>) -> bool {
    match (query.get("parent"), session["parent_session_id"].as_str()) {
        (Some(parent), Some(of)) => parent == of,
        (Some(_), None) => false,
        (None, None) => true,
        (None, Some(_)) => query.get("include_delegates").is_some_and(|v| v == "true"),
    }
}

/// The fake `delegate` tool call of one turn of the parent. It ends when the delegate ends.
pub(crate) async fn run_tool_call(sh: &Arc<Shared>, parent: &str, task: &str) {
    // The child session.
    let child = {
        let mut st = sh.state.lock().unwrap();
        st.next += 1;
        let n = st.next;
        let mut session = session_json(n, 1, "Fixture delegate", "idle", "2026-06-01T00:00:00Z");
        if let Some(p) = st.sessions.iter().find(|x| x["id"] == parent) {
            session["project_id"] = p["project_id"].clone();
            session["cwd"] = p["cwd"].clone();
            // A delegate of a private session is private, with the same owner.
            session["created_by"] = p["created_by"].clone();
            if p["private"] == json!(true) {
                session["private"] = json!(true);
            }
        }
        session["trigger"] = json!("delegate");
        session["parent_session_id"] = json!(parent);
        session["worktree"] = Value::Null;
        st.sessions.push(session.clone());
        session
    };
    let child_id = child["id"].as_str().unwrap().to_owned();
    publish_session(sh, &child);
    super::children::refresh_parent(sh, parent);

    let args = json!({"task": task, "title": "Fixture delegate"});
    emit(
        sh,
        parent,
        json!({"type": "message_end", "message": {"role": "assistant",
        "content": [{"type": "toolCall", "id": CALL_ID, "name": "delegate", "arguments": args}],
        "model": "fixture-model", "stopReason": "toolUse", "timestamp": clock()}}),
    );
    emit(
        sh,
        parent,
        json!({"type": "tool_execution_start", "toolCallId": CALL_ID,
        "toolName": "delegate", "args": args}),
    );
    emit(
        sh,
        parent,
        json!({"type": "tool_execution_update", "toolCallId": CALL_ID, "toolName": "delegate",
        "args": args, "partialResult": {
            "content": [{"type": "text", "text": format!("delegate {child_id} runs")}],
            "details": {"session_id": child_id, "status": "running"}}}),
    );

    // The turn of the child.
    set_status(sh, &child_id, "running");
    emit(sh, &child_id, json!({"type": "agent_start"}));
    emit(
        sh,
        &child_id,
        json!({"type": "message_end",
        "message": {"role": "user", "content": task, "timestamp": clock()}}),
    );
    let mut reply = String::new();
    stream_text(sh, &child_id, &mut reply, REPLY).await;
    emit(
        sh,
        &child_id,
        json!({"type": "message_end", "message": {"role": "assistant",
        "content": [{"type": "text", "text": reply}], "model": "fixture-model",
        "stopReason": "stop", "timestamp": clock()}}),
    );
    emit(sh, &child_id, json!({"type": "agent_end", "messages": []}));
    {
        let mut st = sh.state.lock().unwrap();
        let log = st.entries.entry(child_id.clone()).or_default();
        log.push(user_entry(task));
        log.push(assistant_entry(&reply));
    }
    set_status(sh, &child_id, "idle");
    pause(100).await;

    // The tool call ends with the text of the child.
    let result = json!({
        "content": [{"type": "text", "text": reply}],
        "details": {"session_id": child_id, "status": "done",
                    "usage": {"input": 1200, "output": 340, "cost_usd": 0.0123}}});
    emit(
        sh,
        parent,
        json!({"type": "tool_execution_end", "toolCallId": CALL_ID, "toolName": "delegate",
        "result": result, "isError": false}),
    );
    emit(
        sh,
        parent,
        json!({"type": "message_end", "message": {"role": "toolResult",
        "toolCallId": CALL_ID, "toolName": "delegate", "content": result["content"],
        "details": result["details"], "isError": false, "timestamp": clock()}}),
    );
}
