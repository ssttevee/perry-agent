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
use std::sync::Arc;

#[derive(Default)]
pub(crate) struct Parity {
    /// The calls, as `METHOD path` (without the `/api/v1` prefix), with the body if any.
    pub calls: Vec<(String, Value)>,
    /// The number of stats events that the fixture sent. The numbers in the event grow.
    pub turns: u64,
    /// `POST /sessions/{s}/reload` answers `409 busy` while this is set.
    pub reload_busy: bool,
}

pub(crate) fn routes() -> Router<Arc<Shared>> {
    Router::new()
        .route("/api/v1/workspaces/{ws}/commands", get(commands))
        .route("/api/v1/sessions/{s}/compact", post(compact))
        .route("/api/v1/sessions/{s}/stats", get(stats))
        .route("/api/v1/sessions/{s}/bash", post(bash))
        .route("/api/v1/sessions/{s}/bash/abort", post(ok_empty))
        .route("/api/v1/sessions/{s}/queue/clear", post(queue_clear))
        .route("/api/v1/sessions/{s}/retry/abort", post(ok_empty))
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
    emit(
        &sh,
        &s,
        json!({"type": "bash_execution_update", "id": "bash-1", "delta": "file-a\n"}),
    );
    pause(100).await;
    emit(
        &sh,
        &s,
        json!({"type": "bash_execution_update", "id": "bash-1", "delta": "file-b\n"}),
    );
    emit(
        &sh,
        &s,
        json!({"type": "message_end", "message": {"role": "bashExecution", "command": command,
            "output": "file-a\nfile-b\n", "exitCode": 0, "cancelled": false, "truncated": false,
            "timestamp": super::clock()}}),
    );
    json_ok(
        json!({"output": "file-a\nfile-b\n", "exit_code": 0, "cancelled": false,
        "truncated": false}),
    )
}

async fn ok_empty(State(sh): St, h: HeaderMap, Path(_s): Path<String>) -> Response {
    if !authorized(&h) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    record(&sh, "POST abort", Value::Null);
    json_ok(json!({}))
}

async fn queue_clear(State(sh): St, h: HeaderMap, Path(s): Path<String>) -> Response {
    if !authorized(&h) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    record(&sh, "POST queue/clear", Value::Null);
    emit(
        &sh,
        &s,
        json!({"type": "queue_update", "steering": [], "followUp": []}),
    );
    json_ok(json!({"steering": ["steer text"], "follow_up": ["follow-up text"]}))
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
    if text.contains("retry") {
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
    let turns = {
        let mut st = sh.state.lock().unwrap();
        st.parity.turns += 1;
        st.parity.turns
    };
    let mut event = stats_value(turns);
    event["type"] = json!("stats");
    emit(sh, sid, event);
}
