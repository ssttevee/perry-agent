//! Thread links in the fixture (WI-072, design-v5 section 7.1).
//!
//! A prompt with `links: [session_id]` follows the rules of the server: only a normal prompt
//! can have links, a link cannot point to the session itself, the target must exist (404) and be
//! in the same workspace, or in a workspace that a link joins to it (design v9 section 10.1;
//! else 400 `not_linked`). A server before design v9 (`set_links_supported(false)`) answers 400
//! for any other workspace. The session then has `links` (with a higher `rev`), and the next
//! scripted run shows the custom message `perry-thread-links` with `details.delivery_id`. An
//! entry for a target in another workspace has `workspace_id` and `workspace_name` (section
//! 10.2 and 10.3).

use super::{Shared, publish_session};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};

fn refuse(status: StatusCode, message: &str) -> Response {
    refuse_code(status, "bad_request", message)
}

fn refuse_code(status: StatusCode, code: &str, message: &str) -> Response {
    (
        status,
        [("content-type", "application/json")],
        json!({"code": code, "message": message}).to_string(),
    )
        .into_response()
}

fn bump(session: &mut Value) {
    session["rev"] = json!(session["rev"].as_u64().unwrap_or(0) + 1);
}

/// Called by the prompt route before it runs the prompt. Returns a refusal, or `None`.
pub(crate) fn before_prompt(sh: &Shared, session: &str, request: &Value) -> Option<Response> {
    let ids: Vec<String> = request["links"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    if ids.is_empty() {
        return None;
    }
    if matches!(request["behavior"].as_str(), Some("steer" | "follow_up")) {
        return Some(refuse(
            StatusCode::BAD_REQUEST,
            "links work only with a normal prompt, not with steer or follow-up",
        ));
    }
    let updated = {
        let mut st = sh.state.lock().unwrap();
        let workspace = st
            .sessions
            .iter()
            .find(|x| x["id"] == session)?
            .get("workspace_id")
            .cloned();
        let mut links: Vec<Value> = Vec::new();
        for id in &ids {
            if id == session {
                return Some(refuse(
                    StatusCode::BAD_REQUEST,
                    "a thread cannot link itself",
                ));
            }
            let Some(target) = st.sessions.iter().find(|x| x["id"] == id.as_str()) else {
                return Some(super::not_found());
            };
            let mut entry = json!({
                "id": id,
                "title": target["title"],
                "kind": target["trigger"],
                "archived": target["archived_at"].is_string(),
            });
            if Some(&target["workspace_id"]) != workspace.as_ref() {
                let other = (2..=20).find(|n| target["workspace_id"] == super::id(*n).as_str());
                let linked = st.links.supported
                    && other.is_some_and(|n| st.links.items.iter().any(|(_, o)| *o == n));
                let Some(n) = other.filter(|_| linked) else {
                    return Some(if st.links.supported {
                        refuse_code(
                            StatusCode::BAD_REQUEST,
                            "not_linked",
                            "the target thread is in a workspace that is not linked to this workspace",
                        )
                    } else {
                        refuse(
                            StatusCode::BAD_REQUEST,
                            "a link must point to a thread of the same workspace",
                        )
                    });
                };
                let name = st
                    .workspaces
                    .iter()
                    .find(|w| w["id"] == super::id(n).as_str())
                    .map(|w| w["name"].clone())
                    .unwrap_or_default();
                entry["workspace_id"] = target["workspace_id"].clone();
                entry["workspace_name"] = name;
            }
            if links.iter().any(|l| l["id"] == id.as_str()) {
                continue;
            }
            links.push(entry);
        }
        let delivery = json!({"delivery_id": format!("d-{}", super::clock()), "links": links});
        let row = st.sessions.iter_mut().find(|x| x["id"] == session)?;
        let mut all: Vec<Value> = row["links"].as_array().cloned().unwrap_or_default();
        for link in &links {
            all.retain(|l| l["id"] != link["id"]);
            all.push(link.clone());
        }
        row["links"] = json!(all);
        bump(row);
        let updated = row.clone();
        st.parity
            .link_deliveries
            .insert(session.to_owned(), delivery);
        updated
    };
    publish_session(sh, &updated);
    None
}

/// Called by the scripted run after the user message. A side chat gets the context message at
/// its first run, and a session with links gets the `perry-thread-links` message.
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
        (context, st.parity.link_deliveries.remove(sid))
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
        let titles: Vec<String> = d["links"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|l| {
                format!(
                    "- \"{}\" (thread id {})",
                    l["title"].as_str().unwrap_or("Untitled"),
                    l["id"].as_str().unwrap_or("")
                )
            })
            .collect();
        let message = json!({"role": "custom",
            "customType": "perry-thread-links",
            "content": format!("The user linked these threads. Use the read_thread tool to read them.\n{}", titles.join("\n")),
            "display": true, "details": {"delivery_id": d["delivery_id"], "links": d["links"]},
            "timestamp": super::clock()});
        super::emit(sh, sid, json!({"type": "message_end", "message": message}));
        customs.push(message);
    }
    customs
}
