//! The pi parity endpoints of the fixture (WI-060): commands, compaction, stats, user bash,
//! queue clear, retry abort, export and reload. The fixture records each call and answers with
//! fixed data.
//!
//! A turn also sends sample events: a `stats` event after each turn, and extension events
//! (`notify`, `setStatus`, `setWidget`), compaction events and a retry for prompts with the
//! words `notify`, `compact` and `retry`.

use super::{Shared, St, authorized, emit, pause};
use axum::Router;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;

#[derive(Default)]
pub(crate) struct Parity {
    /// The calls, as `METHOD path` (without the `/api/v1` prefix), with the body if any.
    pub calls: Vec<(String, Value)>,
    /// The number of stats events that the fixture sent. The numbers in the event grow.
    pub turns: u64,
    /// `POST /sessions/{s}/reload` answers `409 busy` while this is set.
    pub reload_busy: bool,
    /// `POST /sessions/{s}/compact` waits (after `compaction_start`) while this is set.
    pub compact_hold: bool,
    /// A running `sleep` command ends when this is set.
    pub bash_aborted: bool,
    /// The queue of a busy session: the texts of steering and follow-up prompts.
    pub steering: Vec<String>,
    pub follow_up: Vec<String>,
    /// The links that the next run of a session shows as a `perry-thread-links` message (WI-072).
    pub link_deliveries: HashMap<String, Value>,
}

/// A busy session got a prompt: keep it in the queue and send the `queue_update` event.
pub(crate) fn queue_prompt(sh: &Shared, sid: &str, req: &Value) {
    let text = req["text"].as_str().unwrap_or_default().to_owned();
    let behavior = req["behavior"].as_str().unwrap_or("prompt").to_owned();
    let (steering, follow_up) = {
        let mut st = sh.state.lock().unwrap();
        st.parity
            .calls
            .push(("POST prompt (queued)".to_owned(), req.clone()));
        if behavior == "steer" {
            st.parity.steering.push(text);
        } else {
            st.parity.follow_up.push(text);
        }
        (st.parity.steering.clone(), st.parity.follow_up.clone())
    };
    emit(
        sh,
        sid,
        json!({"type": "queue_update", "steering": steering, "followUp": follow_up}),
    );
}

pub(crate) fn routes() -> Router<Arc<Shared>> {
    Router::new()
        .route("/api/v1/workspaces/{ws}/commands", get(commands))
        .route("/api/v1/sessions/{s}/compact", post(compact))
        .route("/api/v1/sessions/{s}/stats", get(stats))
        .route("/api/v1/sessions/{s}/bash", post(bash))
        .route("/api/v1/sessions/{s}/bash/abort", post(bash_abort))
        .route("/api/v1/sessions/{s}/queue/clear", post(queue_clear))
        .route("/api/v1/sessions/{s}/retry/abort", post(retry_abort))
        .route("/api/v1/sessions/{s}/export", post(export))
        .route("/api/v1/sessions/{s}/export.html", get(export_html))
        .route("/api/v1/sessions/{s}/reload", post(reload))
}

fn record(sh: &Shared, call: &str, body: Value) {
    sh.state
        .lock()
        .unwrap()
        .parity
        .calls
        .push((call.to_owned(), body));
}

fn json_ok(v: Value) -> Response {
    axum::Json(v).into_response()
}

async fn commands(State(sh): St, h: HeaderMap, Path(_ws): Path<String>) -> Response {
    if !authorized(&h) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    record(&sh, "GET commands", Value::Null);
    json_ok(json!({"items": [
        {"name": "review", "description": "Review the changes", "source": "prompt"},
        {"name": "skill:docs", "description": "Write docs", "source": "skill"},
        {"name": "plan", "description": "Plan mode", "source": "extension"},
        {"name": "mcp", "description": "MCP servers", "source": "builtin"},
    ]}))
}

async fn compact(
    State(sh): St,
    h: HeaderMap,
    Path(s): Path<String>,
    axum::Json(body): axum::Json<Value>,
) -> Response {
    if !authorized(&h) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    record(&sh, "POST compact", body);
    emit(
        &sh,
        &s,
        json!({"type": "compaction_start", "reason": "manual"}),
    );
    pause(200).await;
    while sh.state.lock().unwrap().parity.compact_hold {
        pause(20).await;
    }
    emit(
        &sh,
        &s,
        json!({"type": "compaction_end", "reason": "manual", "aborted": false,
            "willRetry": false,
            "result": {"summary": "The user asked for a sample. The agent wrote one.",
                "firstKeptEntryId": "e1", "tokensBefore": 1200}}),
    );
    json_ok(
        json!({"summary": "The user asked for a sample. The agent wrote one.",
        "tokens_before": 1200}),
    )
}

async fn stats(State(sh): St, h: HeaderMap, Path(_s): Path<String>) -> Response {
    if !authorized(&h) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    record(&sh, "GET stats", Value::Null);
    let turns = sh.state.lock().unwrap().parity.turns;
    if turns == 0 {
        return json_ok(json!({}));
    }
    json_ok(json!({"stats": stats_value(turns)}))
}

/// The stats after `turns` turns.
fn stats_value(turns: u64) -> Value {
    let total = 400 * turns;
    json!({"tokens": {"input": total / 2, "output": total / 4, "cache_read": total / 8,
            "cache_write": 0, "total": total},
        "cost": 0.01 * turns as f64,
        "context_percent": (turns as f64 * 3.5).min(95.0),
        "context_tokens": total, "context_window": 128000,
        "user_messages": turns, "assistant_messages": turns, "tool_calls": 0,
        "total_messages": turns * 2})
}

async fn bash(
    State(sh): St,
    h: HeaderMap,
    Path(s): Path<String>,
    axum::Json(body): axum::Json<Value>,
) -> Response {
    if !authorized(&h) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let command = body["command"].as_str().unwrap_or_default().to_owned();
    record(&sh, "POST bash", body);
    let bash_id = format!("bash-{}", super::clock() as u64);
    if command.starts_with("sleep") {
        // A long command: it ends when the test calls the abort endpoint.
        sh.state.lock().unwrap().parity.bash_aborted = false;
        emit(
            &sh,
            &s,
            json!({"type": "bash_execution_update", "id": "bash-2", "delta": "waiting\n"}),
        );
        for _ in 0..400 {
            if sh.state.lock().unwrap().parity.bash_aborted {
                break;
            }
            pause(25).await;
        }
        emit(
            &sh,
            &s,
            json!({"type": "message_end", "message": {"role": "bashExecution", "command": command,
                "output": "waiting\n", "exitCode": null, "cancelled": true, "truncated": false,
                "timestamp": super::clock()}}),
        );
        return json_ok(json!({"output": "waiting\n", "cancelled": true, "truncated": false}));
    }
    emit(
        &sh,
        &s,
        json!({"type": "bash_execution_update", "id": bash_id, "delta": "file-a\n"}),
    );
    pause(100).await;
    emit(
        &sh,
        &s,
        json!({"type": "bash_execution_update", "id": bash_id, "delta": "file-b\n"}),
    );
    // A command with the word `noevent` sends no `bashExecution` message, as pi in RPC mode can
    // do: the client must end the live row from the answer of the request.
    if !command.contains("noevent") {
        emit(
            &sh,
            &s,
            json!({"type": "message_end", "message": {"role": "bashExecution", "command": command,
                "output": "file-a\nfile-b\n", "exitCode": 0, "cancelled": false,
                "truncated": false, "timestamp": super::clock()}}),
        );
    }
    json_ok(
        json!({"output": "file-a\nfile-b\n", "exit_code": 0, "cancelled": false,
        "truncated": false}),
    )
}

async fn bash_abort(State(sh): St, h: HeaderMap, Path(_s): Path<String>) -> Response {
    if !authorized(&h) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    record(&sh, "POST bash/abort", Value::Null);
    sh.state.lock().unwrap().parity.bash_aborted = true;
    json_ok(json!({}))
}

async fn retry_abort(State(sh): St, h: HeaderMap, Path(s): Path<String>) -> Response {
    if !authorized(&h) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    record(&sh, "POST retry/abort", Value::Null);
    emit(
        &sh,
        &s,
        json!({"type": "auto_retry_end", "success": false, "attempt": 1}),
    );
    json_ok(json!({}))
}

async fn queue_clear(State(sh): St, h: HeaderMap, Path(s): Path<String>) -> Response {
    if !authorized(&h) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    record(&sh, "POST queue/clear", Value::Null);
    let (steering, follow_up) = {
        let mut st = sh.state.lock().unwrap();
        (
            std::mem::take(&mut st.parity.steering),
            std::mem::take(&mut st.parity.follow_up),
        )
    };
    emit(
        &sh,
        &s,
        json!({"type": "queue_update", "steering": [], "followUp": []}),
    );
    // An empty queue answers with sample texts, so a call without a busy session has data.
    if steering.is_empty() && follow_up.is_empty() {
        return json_ok(json!({"steering": ["steer text"], "follow_up": ["follow-up text"]}));
    }
    json_ok(json!({"steering": steering, "follow_up": follow_up}))
}

async fn export(State(sh): St, h: HeaderMap, Path(s): Path<String>) -> Response {
    if !authorized(&h) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    record(&sh, "POST export", Value::Null);
    json_ok(json!({"path": format!("/ws/.perry/exports/{s}.html")}))
}

async fn export_html(State(sh): St, h: HeaderMap, Path(s): Path<String>) -> Response {
    if !authorized(&h) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    record(&sh, "GET export.html", Value::Null);
    (
        [
            (header::CONTENT_TYPE, "text/html; charset=utf-8".to_owned()),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"perry-session-{s}.html\""),
            ),
        ],
        "<html><body>fixture export</body></html>",
    )
        .into_response()
}

async fn reload(State(sh): St, h: HeaderMap, Path(_s): Path<String>) -> Response {
    if !authorized(&h) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    record(&sh, "POST reload", Value::Null);
    if sh.state.lock().unwrap().parity.reload_busy {
        return (
            StatusCode::CONFLICT,
            [("content-type", "application/json")],
            r#"{"code":"busy","message":"the agent is busy"}"#,
        )
            .into_response();
    }
    json_ok(json!({}))
}

/// The sample events after a turn: the stats, and the events that the prompt asks for.
pub(crate) fn after_turn(sh: &Shared, sid: &str, text: &str) {
    if text.contains("notify") {
        let ui = |extra: Value| {
            let mut e = json!({"type": "extension_ui_request", "id": "fx-ui"});
            for (k, v) in extra.as_object().unwrap() {
                e[k] = v.clone();
            }
            e
        };
        emit(
            sh,
            sid,
            ui(json!({"method": "notify", "message": "Build finished", "notifyType": "info"})),
        );
        emit(
            sh,
            sid,
            ui(json!({"method": "setStatus", "statusKey": "build", "statusText": "build: ok"})),
        );
        emit(
            sh,
            sid,
            ui(json!({"method": "setWidget", "widgetKey": "todo",
                "widgetLines": ["1. write tests", "2. ship"], "widgetPlacement": "aboveEditor"})),
        );
    }
    if text.contains("retrystay") {
        // The retry waits until the test stops it (`POST .../retry/abort`).
        emit(
            sh,
            sid,
            json!({"type": "auto_retry_start", "attempt": 1, "maxAttempts": 3, "delayMs": 60000,
                "errorMessage": "overloaded"}),
        );
    } else if text.contains("retry") {
        emit(
            sh,
            sid,
            json!({"type": "auto_retry_start", "attempt": 1, "maxAttempts": 3, "delayMs": 2000,
                "errorMessage": "overloaded"}),
        );
        emit(
            sh,
            sid,
            json!({"type": "auto_retry_end", "success": true, "attempt": 1}),
        );
    }
    if text.contains("custom") {
        for (display, content) in [
            (true, "**Hello** from an extension"),
            (false, "Hidden note"),
        ] {
            emit(
                sh,
                sid,
                json!({"type": "message_end", "message": {"role": "custom", "customType": "note",
                    "content": content, "display": display, "timestamp": super::clock()}}),
            );
        }
    }
    // A message from a linked workspace (design v9 section 5, WI-144).
    super::workspace_links::emit_message(sh, sid, text);
    if text.contains("editor") {
        emit(
            sh,
            sid,
            json!({"type": "extension_ui_request", "id": "fx-ui", "method": "set_editor_text",
                "text": "Text from an extension"}),
        );
    }
    if text.contains("exterror") {
        emit(
            sh,
            sid,
            json!({"type": "extension_error", "extensionPath": "/ws/.pi/ext/lint.ts",
                "event": "turn_end", "error": "lint failed"}),
        );
    }
    let turns = {
        let mut st = sh.state.lock().unwrap();
        st.parity.turns += 1;
        st.parity.turns
    };
    let mut event = stats_value(turns);
    if text.contains("nopercent") {
        event.as_object_mut().unwrap().remove("context_percent");
    }
    event["type"] = json!("stats");
    emit(sh, sid, event);
}
