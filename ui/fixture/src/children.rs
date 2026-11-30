//! Side chats and the children list in the fixture (design-v3 sections 5 and 6).
//!
//! `POST /sessions/{s}/side-chats` makes a child session (trigger `side_chat`) that starts with a
//! copy of the transcript of its parent, like the fork of the real server. The parent gets the
//! count of its open children (`child_count`) and a higher `rev`, and the fixture publishes it.
//! `GET /sessions/{s}/children` lists the delegates and side chats of a session, newest first.
//! The rules of the lifecycle are those of the server: an archive of a parent archives its
//! children, and a child cannot be restored while its parent is archived.

use super::{St, authorized, list, not_found, publish_session, run_turn};
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};

use super::Shared;
use std::sync::Arc;

const ARCHIVED_AT: &str = "2026-07-01T00:00:00Z";

pub(crate) fn conflict(message: &str) -> Response {
    (
        StatusCode::CONFLICT,
        [("content-type", "application/json")],
        json!({"code": "conflict", "message": message}).to_string(),
    )
        .into_response()
}

/// Count the open children of a session, raise its `rev` and publish it.
pub(crate) fn refresh_parent(sh: &Shared, parent: &str) {
    let updated = {
        let mut st = sh.state.lock().unwrap();
        let open = st
            .sessions
            .iter()
            .filter(|x| x["parent_session_id"] == parent && x["archived_at"].is_null())
            .count();
        st.sessions.iter_mut().find(|x| x["id"] == parent).map(|p| {
            p["child_count"] = json!(open);
            p["rev"] = json!(p["rev"].as_u64().unwrap_or(0) + 1);
            p.clone()
        })
    };
    if let Some(parent) = updated {
        publish_session(sh, &parent);
    }
}

/// The archive of a parent archives its children first. Returns the children that changed.
pub(crate) fn archive_children(sh: &Shared, parent: &str) {
    let changed: Vec<Value> = {
        let mut st = sh.state.lock().unwrap();
        st.sessions
            .iter_mut()
            .filter(|x| x["parent_session_id"] == parent && x["archived_at"].is_null())
            .map(|x| {
                x["archived_at"] = json!(ARCHIVED_AT);
                x["status"] = json!("stopped");
                x["rev"] = json!(x["rev"].as_u64().unwrap_or(0) + 1);
                x.clone()
            })
            .collect()
    };
    for child in &changed {
        publish_session(sh, child);
    }
}

/// A restore of a child needs a parent that is not archived.
pub(crate) fn restore_blocked(sh: &Shared, session: &str) -> bool {
    let st = sh.state.lock().unwrap();
    let Some(parent) = st
        .sessions
        .iter()
        .find(|x| x["id"] == session)
        .and_then(|x| x["parent_session_id"].as_str())
    else {
        return false;
    };
    st.sessions
        .iter()
        .find(|x| x["id"] == parent)
        .is_none_or(|p| p["archived_at"].is_string())
}

pub(crate) fn blocked_response() -> Response {
    conflict("restore the parent session before you restore this one")
}

#[derive(serde::Deserialize)]
pub(crate) struct ChildrenQuery {
    archived: Option<bool>,
}

/// `GET /sessions/{s}/children`: delegates and side chats, newest first.
pub(crate) async fn children(
    State(sh): St,
    h: HeaderMap,
    Path(s): Path<String>,
    Query(q): Query<ChildrenQuery>,
) -> Response {
    auth!(h);
    let archived = q.archived == Some(true);
    let st = sh.state.lock().unwrap();
    if !st.sessions.iter().any(|x| x["id"] == s.as_str()) {
        return not_found();
    }
    let mut items: Vec<Value> = st
        .sessions
        .iter()
        .filter(|x| x["parent_session_id"] == s.as_str())
        .filter(|x| x["archived_at"].is_string() == archived)
        .cloned()
        .collect();
    // The ids of the fixture grow with the creation order.
    items.sort_by_key(|x| std::cmp::Reverse(x["id"].as_str().unwrap_or_default().to_owned()));
    list(items)
}

/// A side chat gets the title of its first prompt: its first 48 characters (design-v4
/// section 5.4). A title that is not "Side chat N" stays.
pub(crate) fn name_side_chat(sh: &Arc<Shared>, id: &str, text: &str) {
    let mut st = sh.state.lock().unwrap();
    let first = !st.prompts.iter().any(|(sid, _)| sid == id);
    let Some(row) = st.sessions.iter_mut().find(|x| x["id"] == id) else {
        return;
    };
    let default = row["title"]
        .as_str()
        .and_then(|t| t.strip_prefix("Side chat "))
        .is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()));
    if row["trigger"] != "side_chat" || !first || !default {
        return;
    }
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if !flat.is_empty() {
        row["title"] = json!(flat.chars().take(48).collect::<String>());
    }
}

/// `POST /sessions/{s}/side-chats`.
pub(crate) async fn create_side_chat(
    State(sh): St,
    h: HeaderMap,
    Path(s): Path<String>,
    axum::Json(req): axum::Json<Value>,
) -> Response {
    auth!(h);
    let (child, text) = {
        let mut st = sh.state.lock().unwrap();
        let Some(parent) = st.sessions.iter().find(|x| x["id"] == s.as_str()).cloned() else {
            return not_found();
        };
        // A repeated `client_request_id` returns the same side chat and runs no prompt.
        if let Some(rid) = req["client_request_id"].as_str()
            && let Some(sid) = st.request_ids.get(rid)
            && let Some(found) = st.sessions.iter().find(|x| x["id"] == sid.as_str())
        {
            return axum::Json(found.clone()).into_response();
        }
        if parent["archived_at"].is_string() {
            return conflict("the session is archived");
        }
        if parent["parent_session_id"].is_string() {
            return conflict("a delegate or side chat cannot have a side chat");
        }
        st.next += 1;
        let n = st.next;
        let mut child = parent.clone();
        child["id"] = json!(super::id(n));
        // "Side chat N": N counts the side chats of the parent (the server does the same).
        let side_chats = st
            .sessions
            .iter()
            .filter(|x| x["parent_session_id"] == s.as_str() && x["trigger"] == "side_chat")
            .count();
        child["title"] = json!(format!("Side chat {}", side_chats + 1));
        child["status"] = json!("idle");
        child["trigger"] = json!("side_chat");
        child["parent_session_id"] = json!(s);
        child["worktree"] = Value::Null;
        child["schedule_run_id"] = Value::Null;
        child["archived_at"] = Value::Null;
        child["child_count"] = json!(0);
        child["rev"] = json!(1);
        child["created_at"] = json!("2026-06-01T00:00:00Z");
        child["last_activity_at"] = json!("2026-06-01T00:00:00Z");
        child["cost_usd"] = json!(0.0);
        child["tokens_in"] = json!(0);
        child["tokens_out"] = json!(0);
        // The fork: the side chat starts with the transcript of the parent.
        let copy = st.entries.get(&s).cloned().unwrap_or_default();
        // The fork point: the last entry that came from the parent, when it has an id.
        if let Some(entry_id) = copy.last().and_then(|e| e["id"].as_str()) {
            child["fork_entry_id"] = json!(entry_id);
        }
        let child_id = super::id(n);
        st.entries.insert(child_id.clone(), copy);
        st.sessions.push(child.clone());
        if let Some(rid) = req["client_request_id"].as_str() {
            st.request_ids.insert(rid.to_owned(), child_id);
        }
        (child, req["prompt"].as_str().map(str::to_owned))
    };
    publish_session(&sh, &child);
    refresh_parent(&sh, &s);
    if let Some(text) = text {
        let id = child["id"].as_str().unwrap().to_owned();
        name_side_chat(&sh, &id, &text);
        sh.state
            .lock()
            .unwrap()
            .prompts
            .push((id.clone(), text.clone()));
        tokio::spawn(run_turn(sh.clone(), id, text));
    }
    (StatusCode::CREATED, axum::Json(child)).into_response()
}
