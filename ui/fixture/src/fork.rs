//! `POST /sessions/{s}/fork` in the fixture (design-v4 section 7.4).
//!
//! The new session is top-level and has `forked_from`. Its transcript is the prefix of the source
//! entries before the chosen user message, like the file of pi after a fork. A worktree session
//! gets a new worktree. The answer has the text of the message. A user message that starts with
//! "cancel" makes the fork fail like an extension that cancels it (`409 fork_cancelled`).

use super::{St, authorized, id, not_found, publish_session};
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};

fn refuse(code: &str, message: &str) -> Response {
    (
        StatusCode::CONFLICT,
        [("content-type", "application/json")],
        json!({"code": code, "message": message}).to_string(),
    )
        .into_response()
}

/// The text of a user entry, or `None` for another entry.
pub(crate) fn fork_text(entry: &Value) -> Option<String> {
    let message = &entry["message"];
    if message["role"] != "user" {
        return None;
    }
    Some(match &message["content"] {
        Value::String(text) => text.clone(),
        other => other[0]["text"].as_str().unwrap_or_default().to_owned(),
    })
}

pub(crate) async fn fork_session(
    State(sh): St,
    h: HeaderMap,
    Path(s): Path<String>,
    axum::Json(req): axum::Json<Value>,
) -> Response {
    if !authorized(&h) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let (session, text) = {
        let mut st = sh.state.lock().unwrap();
        let Some(source) = st.sessions.iter().find(|x| x["id"] == s.as_str()).cloned() else {
            return not_found();
        };
        if source["archived_at"].is_string() {
            return refuse("conflict", "the session is archived");
        }
        if source["parent_session_id"].is_string() {
            return refuse("conflict", "a delegate or side chat cannot be forked");
        }
        let entries = st.entries.get(&s).cloned().unwrap_or_default();
        let entry_id = req["entry_id"].as_str().unwrap_or_default();
        let Some(at) = entries.iter().position(|e| e["id"] == entry_id) else {
            return refuse(
                "invalid_entry",
                "pi did not fork: Invalid entry ID for forking",
            );
        };
        let Some(text) = fork_text(&entries[at]) else {
            return refuse(
                "invalid_entry",
                "pi did not fork: Invalid entry ID for forking",
            );
        };
        if text.starts_with("cancel") {
            return refuse("fork_cancelled", "an extension cancelled the fork");
        }
        st.next += 1;
        let n = st.next;
        let mut session = source.clone();
        session["id"] = json!(id(n));
        session["title"] = match source["title"].as_str() {
            Some(title) => json!(format!("Fork of {title}")),
            None => Value::Null,
        };
        session["forked_from"] = json!(s);
        session["status"] = json!("idle");
        session["child_count"] = json!(0);
        session["rev"] = json!(1);
        session["archived_at"] = Value::Null;
        session["created_at"] = json!("2026-06-01T00:00:00Z");
        session["last_activity_at"] = json!("2026-06-01T00:00:00Z");
        session["cost_usd"] = json!(0.0);
        session["tokens_in"] = json!(0);
        session["tokens_out"] = json!(0);
        if source["worktree"].is_object() {
            let base = source["worktree"]["base_branch"].clone();
            session["worktree"] = json!({"id": id(n + 5000),
                "project_id": source["project_id"],
                "path": format!("/ws/worktrees/fork{n}"), "branch": format!("perry/fork{n}"),
                "base_branch": base, "created_at": "2026-06-01T00:00:00Z", "removed_at": null});
            session["cwd"] = session["worktree"]["path"].clone();
        } else if source["project_id"].is_null() {
            session["cwd"] = json!(format!("/ws/chats/fork-{n}"));
        }
        st.entries.insert(id(n), entries[..at].to_vec());
        st.sessions.push(session.clone());
        (session, text)
    };
    publish_session(&sh, &session);
    let mut body = session;
    body["text"] = json!(text);
    (StatusCode::CREATED, axum::Json(body)).into_response()
}
