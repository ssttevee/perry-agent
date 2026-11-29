//! Session marks of the fixture (WI-030): `GET /workspaces/{ws}/session-marks`,
//! `PUT /sessions/{s}/marks`, the `session_marks` event, and the `activity_rev` counter of
//! the sessions. The rules follow the real server (design v2 section 4.4). The fixture has one
//! user, so each mark belongs to that user.

use super::{Shared, St, authorized, list, not_found, publish_session};
use axum::Router;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, put};
use perry_protocol::client_ws::ServerMsg;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

/// The marks of the fixture user, by session ID. Each value is a `SessionMarks` JSON object.
pub(crate) type Marks = HashMap<String, Value>;

pub(crate) fn routes() -> Router<Arc<Shared>> {
    Router::new()
        .route("/api/v1/workspaces/{ws}/session-marks", get(list_marks))
        .route("/api/v1/sessions/{s}/marks", put(put_marks))
}

/// The current time as RFC 3339 text with millisecond precision.
pub(crate) fn now() -> String {
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64);
    let (secs, millis) = (ms.div_euclid(1000), ms.rem_euclid(1000));
    let (days, rest) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Civil date from days since 1970-01-01.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{millis:03}Z",
        rest / 3600,
        rest % 3600 / 60,
        rest % 60
    )
}

/// A kind of meaningful activity (design v2 section 4.4).
#[derive(Clone, Copy)]
pub(crate) enum Activity {
    /// A recorded prompt.
    Prompt,
    /// The end of a run (`agent_end`).
    RunEnd,
    /// The start of an extension UI request.
    UiRequest,
}

/// Add 1 to `activity_rev` of a session, set the time, and send `session_updated`.
pub(crate) fn bump(sh: &Shared, sid: &str, kind: Activity) {
    let updated = {
        let mut st = sh.state.lock().unwrap();
        st.sessions.iter_mut().find(|x| x["id"] == sid).map(|s| {
            s["activity_rev"] = json!(s["activity_rev"].as_u64().unwrap_or(0) + 1);
            match kind {
                Activity::Prompt => s["last_prompt_at"] = json!(now()),
                Activity::RunEnd => s["last_run_ended_at"] = json!(now()),
                Activity::UiRequest => {}
            }
            s.clone()
        })
    };
    if let Some(s) = updated {
        publish_session(sh, &s);
    }
}

async fn list_marks(State(sh): St, h: HeaderMap, Path(ws): Path<String>) -> Response {
    if !authorized(&h) {
        return unauthorized();
    }
    let st = sh.state.lock().unwrap();
    let mut items: Vec<Value> = st
        .sessions
        .iter()
        .filter(|x| x["workspace_id"] == ws.as_str())
        .filter_map(|x| st.marks.get(x["id"].as_str()?).cloned())
        .collect();
    items.sort_by(|a, b| a["session_id"].as_str().cmp(&b["session_id"].as_str()));
    list(items)
}

async fn put_marks(
    State(sh): St,
    h: HeaderMap,
    Path(s): Path<String>,
    axum::Json(req): axum::Json<Value>,
) -> Response {
    if !authorized(&h) {
        return unauthorized();
    }
    let marks = {
        let mut st = sh.state.lock().unwrap();
        let Some(rev) = st
            .sessions
            .iter()
            .find(|x| x["id"] == s.as_str())
            .map(|x| x["activity_rev"].as_u64().unwrap_or(0))
        else {
            return not_found();
        };
        let marks = st
            .marks
            .entry(s.clone())
            .or_insert_with(|| json!({"session_id": s}));
        match req["settled"].as_bool() {
            Some(true) => {
                marks["settled_rev"] = json!(rev);
                marks["settled_at"] = json!(now());
            }
            Some(false) => {
                let obj = marks.as_object_mut().unwrap();
                obj.remove("settled_rev");
                obj.remove("settled_at");
                obj.insert("unsettled_at".into(), json!(now()));
            }
            None => {}
        }
        match req["seen"].as_bool() {
            Some(true) => marks["seen_rev"] = json!(rev),
            Some(false) => {
                marks.as_object_mut().unwrap().remove("seen_rev");
            }
            None => {}
        }
        let version = marks["version"].as_u64().unwrap_or(0) + 1;
        marks["version"] = json!(version);
        marks.clone()
    };
    if let Ok(parsed) = serde_json::from_value(marks.clone()) {
        let _ = sh.tx.send(ServerMsg::SessionMarks { marks: parsed });
    }
    axum::Json(marks).into_response()
}

fn unauthorized() -> Response {
    (
        StatusCode::UNAUTHORIZED,
        r#"{"code":"unauthorized","message":"sign in first"}"#,
    )
        .into_response()
}
