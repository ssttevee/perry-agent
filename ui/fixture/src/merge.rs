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
        if !matches!(side["status"].as_str(), Some("idle" | "stopped"))
            || side["last_run_ended_at"].is_null()
        {
            return conflict("Complete a turn in this side chat before you merge it back.");
        }
        let Some(parent) = st
            .sessions
            .iter_mut()
            .find(|x| x["id"] == parent_id.as_str())
        else {
            return not_found();
        };
        if !matches!(parent["status"].as_str(), Some("idle" | "stopped")) {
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
            "created_at": super::marks::now(),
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
        let parent = st.sessions.iter_mut().find(|x| x["id"] == session)?;
        if parent["pending_merge"].is_null() {
            return None;
        }
        if matches!(request["behavior"].as_str(), Some("steer" | "follow_up")) {
            return Some(conflict(
                "Send a normal prompt to apply the pending context.",
            ));
        }
        // The text "nodeliver" makes the delivery fail: the prompt runs and the merge stays.
        if request["text"]
            .as_str()
            .is_some_and(|t| t.contains("nodeliver"))
        {
            return None;
        }
        let side_chat_id = parent["pending_merge"]["side_chat_id"].clone();
        let title = parent["pending_merge"]["title"]
            .as_str()
            .unwrap_or("")
            .to_owned();
        parent.as_object_mut().unwrap().remove("pending_merge");
        bump(parent);
        let delivered = parent.clone();
        let st = &mut *st;
        st.parity.merge_deliveries.insert(
            session.to_owned(),
            json!({"side_chat_id": side_chat_id, "text": format!("Context from side chat \"{title}\":\n\n- User: a question\n- Assistant: an answer")}),
        );
        delivered
    };
    publish_session(sh, &delivered);
    None
}

/// Called by the scripted run after the user message. A side chat gets the context message at
/// its first run, and a parent with a delivered merge gets the `perry-merge-back` message.
pub(crate) fn after_user_message(sh: &Shared, sid: &str) -> Vec<Value> {
    let mut customs = Vec::new();
    let (context, delivery) = {
        let mut st = sh.state.lock().unwrap();
        let side = st
            .sessions
            .iter()
            .find(|x| x["id"] == sid)
            .filter(|x| x["trigger"] == "side_chat")
            .cloned();
        let seen = st.events.get(sid).is_some_and(|log| {
            log.iter()
                .any(|(_, e)| e["message"]["customType"] == "perry-side-chat-context")
        });
        let context = side
            .filter(|_| !seen)
            .map(|s| s["parent_session_id"].clone());
        (context, st.parity.merge_deliveries.remove(sid))
    };
    if let Some(parent) = context {
        let message = json!({"role": "custom",
            "customType": "perry-side-chat-context",
            "content": "You are in a side chat beside the main session.\n\n- No new activity.",
            "display": true, "details": {"through_entry_id": "e1", "parent_session_id": parent},
            "timestamp": super::clock()});
        super::emit(sh, sid, json!({"type": "message_end", "message": message}));
        customs.push(message);
    }
    if let Some(d) = delivery {
        let message = json!({"role": "custom",
            "customType": "perry-merge-back", "content": d["text"],
            "display": true, "details": {"merge_id": "m1", "side_chat_id": d["side_chat_id"]},
            "timestamp": super::clock()});
        super::emit(sh, sid, json!({"type": "message_end", "message": message}));
        customs.push(message);
    }
    customs
}
