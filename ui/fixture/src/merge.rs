//! Merge back in the fixture (WI-066, design-v4 section 5.3).
//!
//! `POST /sessions/{side}/merge-back` gives the parent a `pending_merge` (with a higher `rev`)
//! under the rules of the server: the session is a side chat, the side chat and the parent are
//! idle, and no other side chat has a pending merge. `DELETE /sessions/{parent}/pending-merge`
//! cancels it. The next normal prompt of the parent delivers the merge at once (the pending
//! merge goes away). Steer and follow-up get 409 while a merge is pending.

use super::{Shared, St, authorized, not_found, publish_session};
use axum::Router;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, post};
use serde_json::{Value, json};
use std::sync::Arc;

pub(crate) fn routes() -> Router<Arc<Shared>> {
    Router::new()
        .route("/api/v1/sessions/{s}/merge-back", post(merge_back))
        .route("/api/v1/sessions/{s}/pending-merge", delete(cancel))
}

fn conflict(message: &str) -> Response {
    (
        StatusCode::CONFLICT,
        [("content-type", "application/json")],
        json!({"code": "conflict", "message": message}).to_string(),
    )
        .into_response()
}

fn bump(session: &mut Value) {
    session["rev"] = json!(session["rev"].as_u64().unwrap_or(0) + 1);
}

async fn merge_back(State(sh): St, h: HeaderMap, Path(s): Path<String>) -> Response {
    if !authorized(&h) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let parent = {
        let mut st = sh.state.lock().unwrap();
        let Some(side) = st.sessions.iter().find(|x| x["id"] == s.as_str()).cloned() else {
            return not_found();
        };
        let Some(parent_id) = side["parent_session_id"].as_str().map(str::to_owned) else {
            return conflict("only a side chat can merge back");
        };
        if side["trigger"] != "side_chat" {
            return conflict("only a side chat can merge back");
        }
        if side["archived_at"].is_string() {
            return conflict("the session is archived");
        }
        if side["status"] != "idle" {
            return conflict("Complete a turn in this side chat before you merge it back.");
        }
        let Some(parent) = st
            .sessions
            .iter_mut()
            .find(|x| x["id"] == parent_id.as_str())
        else {
            return not_found();
        };
        if parent["status"] != "idle" {
            return conflict(
                "Finish or stop the work of the main session and clear its queue before you merge back.",
            );
        }
        if parent["pending_merge"]["side_chat_id"]
            .as_str()
            .is_some_and(|other| other != s)
        {
            return conflict(
                "The main session already has pending context from another side chat. Send a message there first.",
            );
        }
        parent["pending_merge"] = json!({
            "side_chat_id": s,
            "title": side["title"],
            "created_at": "2026-06-01T00:00:00Z",
        });
        bump(parent);
        parent.clone()
    };
    publish_session(&sh, &parent);
    axum::Json(parent).into_response()
}

async fn cancel(State(sh): St, h: HeaderMap, Path(s): Path<String>) -> Response {
    if !authorized(&h) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let parent = {
        let mut st = sh.state.lock().unwrap();
        let Some(parent) = st.sessions.iter_mut().find(|x| x["id"] == s.as_str()) else {
            return not_found();
        };
        if parent["pending_merge"].is_null() {
            return (
                StatusCode::NOT_FOUND,
                [("content-type", "application/json")],
                r#"{"code":"not_found","message":"pending merge not found"}"#,
            )
                .into_response();
        }
        parent.as_object_mut().unwrap().remove("pending_merge");
        bump(parent);
        parent.clone()
    };
    publish_session(&sh, &parent);
    axum::Json(parent).into_response()
}

/// Called by the prompt route before it runs the prompt. Steer and follow-up get 409 while a
/// merge is pending. A normal prompt delivers the merge: the fixture drops the pending merge.
pub(crate) fn before_prompt(sh: &Shared, session: &str, request: &Value) -> Option<Response> {
    let delivered = {
        let mut st = sh.state.lock().unwrap();
        let Some(parent) = st.sessions.iter_mut().find(|x| x["id"] == session) else {
            return None;
        };
        if parent["pending_merge"].is_null() {
            return None;
        }
        if matches!(request["behavior"].as_str(), Some("steer" | "follow_up")) {
            return Some(conflict(
                "Send a normal prompt to apply the pending context.",
            ));
        }
        parent.as_object_mut().unwrap().remove("pending_merge");
        bump(parent);
        parent.clone()
    };
    publish_session(sh, &delivered);
    None
}
