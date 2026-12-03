//! The settings routes of the fixture: members, projects, schedules, config layers and secrets.
//!
//! The rules follow the real server (design section 7, WI-016 and WI-018): roles, 400 messages,
//! 409 for run now, `x-perry-sync` headers and hidden `perry.*` secrets. The data is in memory.
//! No call and no accessor gives a secret value back to a client.

use super::{St, authorized};
use axum::extract::{Path, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};

/// The ID of the signed-in fixture user. This user is a member of the fixture workspace.
pub(crate) const ME: u64 = 901;
const T0: &str = "2026-03-05T00:00:00Z";

pub(crate) struct Settings {
    /// The role of the signed-in user. `None` for an admin who is not a member.
    pub role: Option<String>,
    pub is_admin: bool,
    /// The sync header of config and secret writes.
    pub sync_pending: bool,
    pub members: Vec<(u64, String)>,
    /// Files: `(scope, path, content, revision)`. The scope is `global` or `workspace`.
    pub files: Vec<(String, String, String, u64)>,
    pub secrets: Vec<(String, String)>,
    /// The global secrets (instance admins).
    pub global_secrets: Vec<(String, String)>,
    /// The ids that `POST .../pi/provider-models` answers.
    pub provider_models: Vec<String>,
    /// The error text that the next provider models call answers with 502.
    pub provider_models_error: Option<String>,
    /// The provider models calls: `(base_url, api_key)`.
    pub provider_model_calls: Vec<(String, Option<String>)>,
    pub schedules: Vec<Value>,
    pub runs: Vec<Value>,
    /// How many times an admin recreated the runner.
    pub recreated: u32,
}

impl Default for Settings {
    fn default() -> Self {
        Self::new()
    }
}

impl Settings {
    pub fn new() -> Self {
        Self {
            role: Some("owner".to_owned()),
            is_admin: false,
            sync_pending: false,
            members: vec![
                (900, "owner".into()),
                (ME, "owner".into()),
                (902, "editor".into()),
            ],
            files: vec![
                (
                    "workspace".into(),
                    "AGENTS.md".into(),
                    "# Workspace rules\n\nBe brief.\n".into(),
                    1,
                ),
                (
                    "workspace".into(),
                    "settings.json".into(),
                    "{\n  \"theme\": \"dark\"\n}\n".into(),
                    1,
                ),
                (
                    "workspace".into(),
                    "skills/review/SKILL.md".into(),
                    "Review the diff.\n".into(),
                    1,
                ),
                (
                    "global".into(),
                    "AGENTS.md".into(),
                    "# Global rules\n".into(),
                    1,
                ),
            ],
            secrets: vec![
                ("provider.openai".into(), "sk-fixture-1".into()),
                ("perry.runner_token".into(), "hidden".into()),
            ],
            global_secrets: Vec::new(),
            provider_models: vec!["model-a".into(), "model-b".into()],
            provider_models_error: None,
            provider_model_calls: Vec::new(),
            schedules: vec![schedule_json(1, "Nightly tests", 1)],
            runs: vec![
                run_json(1, 1, Some("success")),
                run_json(2, 1, Some("failed")),
                run_json(3, 1, Some("skipped")),
            ],
            recreated: 0,
        }
    }
}

fn id(n: u64) -> String {
    format!("0190b000-0000-7000-8000-{n:012}")
}

fn user_json(n: u64) -> Value {
    let (name, email) = match n {
        900 => ("Olive", "olive@example.invalid"),
        ME => ("You", "you@example.invalid"),
        902 => ("Eli", "eli@example.invalid"),
        904 => ("Vera Stone", "vera.stone@example.invalid"),
        _ => ("Vera", "vera@example.invalid"),
    };
    json!({"id": id(n), "email": email, "display_name": name, "is_admin": false,
           "created_at": T0, "last_seen_at": null})
}

fn schedule_json(n: u64, name: &str, project: u64) -> Value {
    json!({"id": id(5000 + n), "workspace_id": id(1), "project_id": id(project), "name": name,
           "cron": "0 3 * * *", "timezone": "UTC", "prompt": "Run the tests and report.",
           "model": null, "worktree_mode": "checkout", "branch": null, "overlap": "skip",
           "catch_up": "skip", "enabled": true, "next_run_at": "2026-03-06T03:00:00Z",
           "created_by": id(ME), "created_at": T0, "revision": 1})
}

fn run_json(n: u64, schedule: u64, outcome: Option<&str>) -> Value {
    json!({"id": id(6000 + n), "schedule_id": id(5000 + schedule), "session_id": null,
           "planned_at": format!("2026-03-0{n}T03:00:00Z"),
           "started_at": format!("2026-03-0{n}T03:00:01Z"),
           "finished_at": outcome.map(|_| format!("2026-03-0{n}T03:05:00Z")),
           "outcome": outcome})
}

fn err(status: StatusCode, code: &str, message: &str) -> Response {
    (
        status,
        axum::Json(json!({"code": code, "message": message})),
    )
        .into_response()
}

/// The 412 answer of a conditional write.
fn changed_by_someone_else() -> Response {
    err(
        StatusCode::PRECONDITION_FAILED,
        "precondition_failed",
        "changed by someone else; reload and try again",
    )
}

/// The revision of an `If-Match` header. A header that is not a number gives a 400.
fn header_revision(headers: &HeaderMap) -> Result<Option<u64>, &'static str> {
    let Some(value) = headers.get("if-match") else {
        return Ok(None);
    };
    value
        .to_str()
        .ok()
        .and_then(|v| v.trim().trim_matches('"').parse().ok())
        .map(Some)
        .ok_or("If-Match must be a revision number")
}

fn bad(message: &str) -> Response {
    err(StatusCode::BAD_REQUEST, "bad_request", message)
}

fn forbidden() -> Response {
    err(
        StatusCode::FORBIDDEN,
        "forbidden",
        "your role cannot do this",
    )
}

fn with_sync(sync_pending: bool, mut response: Response) -> Response {
    response.headers_mut().insert(
        "x-perry-sync",
        HeaderValue::from_static(if sync_pending { "pending" } else { "ok" }),
    );
    response
}

/// The rights of the fixture user. See the table in design section 7.
#[derive(Clone, Copy, PartialEq)]
enum Need {
    /// Manage projects, schedules and the workspace config.
    Content,
    /// Manage members and secrets.
    Owner,
}

fn allowed(s: &Settings, need: Need) -> bool {
    if s.is_admin {
        return true;
    }
    matches!(
        (s.role.as_deref(), need),
        (Some("owner"), _) | (Some("editor"), Need::Content)
    )
}

fn archived(st: &super::State_) -> bool {
    !st.workspaces[0]["archived_at"].is_null()
}

pub(crate) fn apply_role(st: &mut super::State_) {
    let role = st.settings.role.clone();
    st.workspaces[0]["my_role"] = json!(role);
    st.settings.members.retain(|(n, _)| *n != ME);
    if let Some(role) = role {
        st.settings.members.insert(1, (ME, role));
    }
}

/// `POST /workspaces/{ws}/recreate`: instance admins only, like the real server.
pub(crate) async fn recreate(State(sh): St, h: HeaderMap, Path(_ws): Path<String>) -> Response {
    auth!(h);
    let mut st = sh.state.lock().unwrap();
    if !st.settings.is_admin {
        return err(
            StatusCode::FORBIDDEN,
            "forbidden",
            "only an instance admin can recreate a workspace container",
        );
    }
    st.settings.recreated += 1;
    axum::Json(st.workspaces[0].clone()).into_response()
}

/// `POST /workspaces`: any signed-in user makes a workspace and becomes its owner. The rules
/// follow the real server: the slug is 1 to 64 characters of `a-z 0-9 -` and the name is not
/// empty. A slug that exists gives 409.
pub(crate) async fn create_workspace(
    State(sh): St,
    h: HeaderMap,
    axum::Json(req): axum::Json<Value>,
) -> Response {
    auth!(h);
    let slug = req["slug"].as_str().unwrap_or_default().to_owned();
    let name = req["name"].as_str().unwrap_or_default().trim().to_owned();
    let valid = (1..=64).contains(&slug.len())
        && slug
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        && !slug.starts_with('-')
        && !slug.ends_with('-');
    if !valid {
        return err(StatusCode::BAD_REQUEST, "bad_request", "invalid slug");
    }
    if name.is_empty() {
        return err(
            StatusCode::BAD_REQUEST,
            "bad_request",
            "name must not be empty",
        );
    }
    let mut st = sh.state.lock().unwrap();
    if st.workspaces.iter().any(|w| w["slug"] == slug.as_str()) {
        return err(StatusCode::CONFLICT, "conflict", "the slug is in use");
    }
    st.next += 1;
    let n = st.next;
    let item = json!({"id": super::id(n), "slug": slug, "name": name,
        "owner_id": super::id(ME), "runner_state": "running",
        "runner_image": req["runner_image"].clone(),
        "created_at": T0, "archived_at": null, "my_role": "owner"});
    st.workspaces.push(item.clone());
    (StatusCode::CREATED, axum::Json(item)).into_response()
}

/// `PATCH /workspaces/{ws}`: rename and archive (owner or admin).
pub(crate) async fn update_workspace(
    State(sh): St,
    h: HeaderMap,
    Path(ws): Path<String>,
    axum::Json(req): axum::Json<Value>,
) -> Response {
    auth!(h);
    let mut st = sh.state.lock().unwrap();
    let is_admin = st.settings.is_admin;
    let allowed = is_admin || st.settings.role.as_deref() == Some("owner");
    let Some(item) = st.workspaces.iter_mut().find(|w| w["id"] == ws.as_str()) else {
        return err(StatusCode::NOT_FOUND, "not_found", "no such workspace");
    };
    if !allowed {
        return err(StatusCode::FORBIDDEN, "forbidden", "owners only");
    }
    // The image and the limits are for an instance admin. An empty string clears the field.
    for key in ["image_override", "cpus_override", "memory_override"] {
        if let Some(text) = req[key].as_str() {
            if !is_admin {
                return err(StatusCode::FORBIDDEN, "forbidden", "instance admins only");
            }
            if text.is_empty() {
                item.as_object_mut().unwrap().remove(key);
            } else {
                item[key] = json!(text);
            }
        }
    }
    if let Some(name) = req["name"].as_str() {
        if name.trim().is_empty() {
            return err(
                StatusCode::BAD_REQUEST,
                "bad_request",
                "name must not be empty",
            );
        }
        item["name"] = json!(name);
    }
    if let Some(on) = req["auto_continue"].as_bool() {
        item["auto_continue"] = json!(on);
    }
    match req["archived"].as_bool() {
        Some(true) => item["archived_at"] = json!(T0),
        Some(false) => item["archived_at"] = Value::Null,
        None => {}
    }
    axum::Json(item.clone()).into_response()
}

// ---- user lookup ----

/// `GET /users?query=`: admins and owners can look up users by name or email.
pub(crate) async fn search_users(
    State(sh): St,
    h: HeaderMap,
    axum::extract::Query(q): axum::extract::Query<std::collections::HashMap<String, String>>,
) -> Response {
    auth!(h);
    let st = sh.state.lock().unwrap();
    if !st.settings.is_admin && st.settings.role.as_deref() != Some("owner") {
        return forbidden();
    }
    let needle = q
        .get("query")
        .map(|q| q.trim().to_lowercase())
        .unwrap_or_default();
    let items: Vec<Value> = if needle.is_empty() {
        Vec::new()
    } else {
        [900, ME, 902, 903, 904]
            .into_iter()
            .map(user_json)
            .filter(|u| {
                ["display_name", "email"].iter().any(|k| {
                    u[*k]
                        .as_str()
                        .is_some_and(|v| v.to_lowercase().contains(&needle))
                })
            })
            .collect()
    };
    axum::Json(json!({ "items": items })).into_response()
}

// ---- me and members ----

pub(crate) async fn me(State(sh): St, h: HeaderMap) -> Response {
    auth!(h);
    let admin = sh.state.lock().unwrap().settings.is_admin;
    let mut user = user_json(ME);
    user["is_admin"] = json!(admin);
    axum::Json(json!({ "user": user })).into_response()
}

fn member_json(n: u64, role: &str) -> Value {
    json!({"workspace_id": id(1), "user": user_json(n), "role": role,
           "added_by": id(900), "added_at": T0})
}

pub(crate) async fn list_members(State(sh): St, h: HeaderMap, Path(_ws): Path<String>) -> Response {
    auth!(h);
    let st = sh.state.lock().unwrap();
    let items: Vec<Value> = st
        .settings
        .members
        .iter()
        .map(|(n, r)| member_json(*n, r))
        .collect();
    axum::Json(json!({ "items": items })).into_response()
}

pub(crate) async fn add_member(
    State(sh): St,
    h: HeaderMap,
    Path(_ws): Path<String>,
    axum::Json(req): axum::Json<Value>,
) -> Response {
    auth!(h);
    let mut st = sh.state.lock().unwrap();
    if !allowed(&st.settings, Need::Owner) {
        return forbidden();
    }
    let target = (900..=904).find(|n| req["user_id"] == id(*n).as_str());
    let Some(target) = target else {
        return err(StatusCode::NOT_FOUND, "not_found", "user not found");
    };
    let role = req["role"].as_str().unwrap_or("viewer").to_owned();
    st.settings.members.retain(|(n, _)| *n != target);
    st.settings.members.push((target, role.clone()));
    (StatusCode::CREATED, axum::Json(member_json(target, &role))).into_response()
}

pub(crate) async fn update_member(
    State(sh): St,
    h: HeaderMap,
    Path((_ws, user)): Path<(String, String)>,
    axum::Json(req): axum::Json<Value>,
) -> Response {
    auth!(h);
    let mut st = sh.state.lock().unwrap();
    if !allowed(&st.settings, Need::Owner) {
        return forbidden();
    }
    let role = req["role"].as_str().unwrap_or("viewer").to_owned();
    let Some(n) = (900..=903).find(|n| user == id(*n)) else {
        return err(StatusCode::NOT_FOUND, "not_found", "member not found");
    };
    let owners = st
        .settings
        .members
        .iter()
        .filter(|(_, r)| r == "owner")
        .count();
    let is_owner = st
        .settings
        .members
        .iter()
        .any(|(m, r)| *m == n && r == "owner");
    if is_owner && role != "owner" && owners == 1 {
        return err(
            StatusCode::CONFLICT,
            "conflict",
            "the workspace needs one owner",
        );
    }
    let Some(entry) = st.settings.members.iter_mut().find(|(m, _)| *m == n) else {
        return err(StatusCode::NOT_FOUND, "not_found", "member not found");
    };
    entry.1 = role.clone();
    if n == ME {
        st.settings.role = Some(role.clone());
        st.workspaces[0]["my_role"] = json!(role);
    }
    axum::Json(member_json(n, &role)).into_response()
}

pub(crate) async fn remove_member(
    State(sh): St,
    h: HeaderMap,
    Path((_ws, user)): Path<(String, String)>,
) -> Response {
    auth!(h);
    let mut st = sh.state.lock().unwrap();
    let Some(n) = (900..=903).find(|n| user == id(*n)) else {
        return err(StatusCode::NOT_FOUND, "not_found", "member not found");
    };
    if n != ME && !allowed(&st.settings, Need::Owner) {
        return forbidden();
    }
    let owners = st
        .settings
        .members
        .iter()
        .filter(|(_, r)| r == "owner")
        .count();
    let is_owner = st
        .settings
        .members
        .iter()
        .any(|(m, r)| *m == n && r == "owner");
    if is_owner && owners == 1 {
        return err(
            StatusCode::CONFLICT,
            "conflict",
            "the workspace needs one owner",
        );
    }
    let before = st.settings.members.len();
    st.settings.members.retain(|(m, _)| *m != n);
    if st.settings.members.len() == before {
        return err(StatusCode::NOT_FOUND, "not_found", "member not found");
    }
    if n == ME {
        st.settings.role = None;
        st.workspaces[0]["my_role"] = Value::Null;
    }
    axum::Json(json!({})).into_response()
}

// ---- projects ----

pub(crate) async fn create_project(
    State(sh): St,
    h: HeaderMap,
    Path(ws): Path<String>,
    axum::Json(req): axum::Json<Value>,
) -> Response {
    auth!(h);
    let mut st = sh.state.lock().unwrap();
    if !allowed(&st.settings, Need::Content) {
        return forbidden();
    }
    if archived(&st) {
        return err(
            StatusCode::CONFLICT,
            "conflict",
            "the workspace is archived",
        );
    }
    let slug = req["slug"].as_str().unwrap_or("");
    let valid = !slug.is_empty()
        && slug
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
    if !valid {
        return bad("slug must use lower case letters, digits and hyphens");
    }
    if req["name"].as_str().is_none_or(|n| n.trim().is_empty()) {
        return bad("name must not be empty");
    }
    if st.projects.iter().any(|p| p["slug"] == slug) {
        return err(
            StatusCode::CONFLICT,
            "conflict",
            "a project with this slug exists",
        );
    }
    if req["git_url"]
        .as_str()
        .is_some_and(|u| u.contains("unreachable"))
    {
        return err(
            StatusCode::BAD_GATEWAY,
            "runner_error",
            "git clone failed: repository not found",
        );
    }
    st.next += 1;
    let project = json!({"id": id(st.next), "workspace_id": ws, "slug": slug, "name": req["name"],
        "git_url": req["git_url"], "default_branch": req["default_branch"].as_str().unwrap_or("main"),
        "path": format!("/ws/projects/{slug}"), "created_at": T0, "archived_at": null});
    st.projects.push(project.clone());
    (StatusCode::CREATED, axum::Json(project)).into_response()
}

pub(crate) async fn update_project(
    State(sh): St,
    h: HeaderMap,
    Path(p): Path<String>,
    axum::Json(req): axum::Json<Value>,
) -> Response {
    auth!(h);
    let mut st = sh.state.lock().unwrap();
    if !allowed(&st.settings, Need::Content) {
        return forbidden();
    }
    let Some(project) = st.projects.iter_mut().find(|x| x["id"] == p.as_str()) else {
        return err(StatusCode::NOT_FOUND, "not_found", "project not found");
    };
    if let Some(name) = req["name"].as_str() {
        if name.trim().is_empty() {
            return bad("name must not be empty");
        }
        project["name"] = json!(name);
    }
    if let Some(branch) = req["default_branch"].as_str() {
        project["default_branch"] = json!(branch);
    }
    axum::Json(project.clone()).into_response()
}

pub(crate) async fn archive_project(
    State(sh): St,
    h: HeaderMap,
    Path(p): Path<String>,
) -> Response {
    auth!(h);
    let mut st = sh.state.lock().unwrap();
    if !allowed(&st.settings, Need::Content) {
        return forbidden();
    }
    let Some(project) = st.projects.iter_mut().find(|x| x["id"] == p.as_str()) else {
        return err(StatusCode::NOT_FOUND, "not_found", "project not found");
    };
    project["archived_at"] = json!(T0);
    axum::Json(json!({})).into_response()
}

// ---- schedules ----

fn check_schedule(req: &Value, create: bool) -> Option<Response> {
    if create && req["project_id"].is_null() {
        return Some(bad("a schedule needs a project"));
    }
    for key in ["name", "prompt"] {
        if (create || !req[key].is_null()) && req[key].as_str().is_none_or(|v| v.trim().is_empty())
        {
            return Some(bad("name and prompt must not be empty"));
        }
    }
    if let Some(cron) = req["cron"].as_str()
        && cron.split_whitespace().count() != 5
    {
        return Some(bad("cron needs five fields"));
    }
    if let Some(zone) = req["timezone"].as_str()
        && !zone.contains('/')
        && zone != "UTC"
    {
        return Some(bad("unknown time zone"));
    }
    if req["worktree_mode"] == "fixed_branch" && req["branch"].as_str().is_none_or(str::is_empty) {
        return Some(bad("fixed_branch needs a branch"));
    }
    None
}

pub(crate) async fn list_schedules(
    State(sh): St,
    h: HeaderMap,
    Path(_ws): Path<String>,
) -> Response {
    auth!(h);
    let items = sh.state.lock().unwrap().settings.schedules.clone();
    axum::Json(json!({ "items": items })).into_response()
}

pub(crate) async fn create_schedule(
    State(sh): St,
    h: HeaderMap,
    Path(ws): Path<String>,
    axum::Json(req): axum::Json<Value>,
) -> Response {
    auth!(h);
    let mut st = sh.state.lock().unwrap();
    if !allowed(&st.settings, Need::Content) {
        return forbidden();
    }
    if let Some(e) = check_schedule(&req, true) {
        return e;
    }
    st.next += 1;
    let mut s = req.clone();
    s["id"] = json!(id(st.next));
    s["workspace_id"] = json!(ws);
    s["next_run_at"] = json!("2026-03-06T03:00:00Z");
    s["created_by"] = json!(id(ME));
    s["created_at"] = json!(T0);
    s["revision"] = json!(1);
    s["enabled"] = json!(req["enabled"].as_bool().unwrap_or(true));
    for key in ["model", "branch"] {
        if s[key].is_null() {
            s[key] = Value::Null;
        }
    }
    st.settings.schedules.push(s.clone());
    (StatusCode::CREATED, axum::Json(s)).into_response()
}

pub(crate) async fn update_schedule(
    State(sh): St,
    h: HeaderMap,
    Path(id): Path<String>,
    axum::Json(req): axum::Json<Value>,
) -> Response {
    auth!(h);
    let mut st = sh.state.lock().unwrap();
    if !allowed(&st.settings, Need::Content) {
        return forbidden();
    }
    if let Some(e) = check_schedule(&req, false) {
        return e;
    }
    let if_match = match header_revision(&h) {
        Ok(v) => v,
        Err(m) => return bad(m),
    };
    let Some(s) = st
        .settings
        .schedules
        .iter_mut()
        .find(|x| x["id"] == id.as_str())
    else {
        return err(StatusCode::NOT_FOUND, "not_found", "schedule not found");
    };
    if if_match.is_some_and(|r| s["revision"] != r) {
        return changed_by_someone_else();
    }
    // A field that is present replaces the value, also with `null`.
    if let Some(map) = req.as_object() {
        for (k, v) in map {
            s[k] = v.clone();
        }
    }
    s["revision"] = json!(s["revision"].as_u64().unwrap_or(0) + 1);
    axum::Json(s.clone()).into_response()
}

pub(crate) async fn delete_schedule(
    State(sh): St,
    h: HeaderMap,
    Path(sid): Path<String>,
) -> Response {
    auth!(h);
    let mut st = sh.state.lock().unwrap();
    if !allowed(&st.settings, Need::Content) {
        return forbidden();
    }
    let before = st.settings.schedules.len();
    st.settings.schedules.retain(|x| x["id"] != sid.as_str());
    if st.settings.schedules.len() == before {
        return err(StatusCode::NOT_FOUND, "not_found", "schedule not found");
    }
    st.settings
        .runs
        .retain(|r| r["schedule_id"] != sid.as_str());
    axum::Json(json!({})).into_response()
}

pub(crate) async fn list_runs(State(sh): St, h: HeaderMap, Path(sid): Path<String>) -> Response {
    auth!(h);
    let st = sh.state.lock().unwrap();
    // Newest first, like the server.
    let mut items: Vec<Value> = st
        .settings
        .runs
        .iter()
        .filter(|r| r["schedule_id"] == sid.as_str())
        .cloned()
        .collect();
    items.reverse();
    axum::Json(json!({ "items": items })).into_response()
}

pub(crate) async fn run_now(State(sh): St, h: HeaderMap, Path(sid): Path<String>) -> Response {
    auth!(h);
    let mut st = sh.state.lock().unwrap();
    if !allowed(&st.settings, Need::Content) {
        return forbidden();
    }
    let Some(s) = st
        .settings
        .schedules
        .iter()
        .find(|x| x["id"] == sid.as_str())
    else {
        return err(StatusCode::NOT_FOUND, "not_found", "schedule not found");
    };
    let overlap = s["overlap"].clone();
    let open = st
        .settings
        .runs
        .iter()
        .any(|r| r["schedule_id"] == sid.as_str() && r["outcome"].is_null());
    if open && overlap != "parallel" {
        return err(
            StatusCode::CONFLICT,
            "conflict",
            "a run of this schedule is open",
        );
    }
    st.next += 1;
    let run = json!({"id": id(st.next), "schedule_id": sid, "session_id": null,
        "planned_at": "2026-03-05T12:00:00Z", "started_at": "2026-03-05T12:00:01Z",
        "finished_at": null, "outcome": null});
    st.settings.runs.push(run.clone());
    if let Ok(parsed) = serde_json::from_value(run.clone()) {
        let _ = sh
            .tx
            .send(perry_protocol::client_ws::ServerMsg::ScheduleRun { run: parsed });
    }
    axum::Json(json!({ "run": run })).into_response()
}

// ---- config layers ----

fn layer_path_error(path: &str) -> Option<&'static str> {
    if path.is_empty()
        || path.starts_with('/')
        || path.contains('\\')
        || path
            .split('/')
            .any(|p| p.is_empty() || p == "." || p == "..")
    {
        return Some("the path is not valid");
    }
    if path == "auth.json" {
        return Some("auth.json is reserved");
    }
    None
}

fn file_json(scope: &str, path: &str, content: &str, revision: u64) -> Value {
    json!({"scope": scope, "workspace_id": if scope == "workspace" { json!(id(1)) } else { Value::Null },
           "path": path, "content": content, "updated_by": id(ME), "updated_at": T0,
           "revision": revision})
}

fn layer_allowed(s: &Settings, scope: &str) -> bool {
    if scope == "global" {
        s.is_admin
    } else {
        allowed(s, Need::Content)
    }
}

fn list_layer(sh: &super::Shared, scope: &str) -> Response {
    let st = sh.state.lock().unwrap();
    // Reading the global layer needs an admin. Every member reads the workspace layer.
    if scope == "global" && !st.settings.is_admin {
        return forbidden();
    }
    let items: Vec<Value> = st
        .settings
        .files
        .iter()
        .filter(|(s, _, _, _)| s == scope)
        .map(|(s, p, c, r)| file_json(s, p, c, *r))
        .collect();
    axum::Json(json!({ "items": items })).into_response()
}

fn put_layer(
    sh: &super::Shared,
    scope: &str,
    path: &str,
    req: &Value,
    headers: &HeaderMap,
) -> Response {
    let mut st = sh.state.lock().unwrap();
    if !layer_allowed(&st.settings, scope) {
        return forbidden();
    }
    if scope == "workspace" && archived(&st) {
        return err(
            StatusCode::CONFLICT,
            "conflict",
            "the workspace is archived",
        );
    }
    if let Some(m) = layer_path_error(path) {
        return bad(m);
    }
    let Some(content) = req["content"].as_str() else {
        return bad("content is missing");
    };
    // The real server builds the whole layer first. A bad settings.json fails the request.
    if path == "settings.json" && serde_json::from_str::<Value>(content).is_err() {
        return bad("settings.json is not valid JSON");
    }
    let pending = st.settings.sync_pending;
    // The rules of the real server: `If-Match` needs the current revision, and
    // `If-None-Match: *` needs a new file.
    let if_match = match header_revision(headers) {
        Ok(v) => v,
        Err(m) => return bad(m),
    };
    let create_only = headers
        .get("if-none-match")
        .is_some_and(|v| v.as_bytes() == b"*");
    let files = &mut st.settings.files;
    let current = files
        .iter_mut()
        .find(|(s, p, _, _)| s == scope && p == path);
    if create_only && current.is_some()
        || if_match.is_some_and(|r| current.as_ref().is_none_or(|f| f.3 != r))
    {
        return changed_by_someone_else();
    }
    let revision = match current {
        Some(f) => {
            f.2 = content.to_owned();
            f.3 += 1;
            f.3
        }
        None => {
            files.push((scope.to_owned(), path.to_owned(), content.to_owned(), 1));
            1
        }
    };
    with_sync(
        pending,
        axum::Json(file_json(scope, path, content, revision)).into_response(),
    )
}

fn delete_layer(sh: &super::Shared, scope: &str, path: &str) -> Response {
    let mut st = sh.state.lock().unwrap();
    if !layer_allowed(&st.settings, scope) {
        return forbidden();
    }
    let pending = st.settings.sync_pending;
    let before = st.settings.files.len();
    st.settings
        .files
        .retain(|(s, p, _, _)| !(s == scope && p == path));
    if st.settings.files.len() == before {
        return err(StatusCode::NOT_FOUND, "not_found", "config file");
    }
    with_sync(pending, StatusCode::NO_CONTENT.into_response())
}

pub(crate) async fn list_workspace_files(
    State(sh): St,
    h: HeaderMap,
    Path(_ws): Path<String>,
) -> Response {
    auth!(h);
    list_layer(&sh, "workspace")
}

pub(crate) async fn put_workspace_file(
    State(sh): St,
    h: HeaderMap,
    Path((_ws, path)): Path<(String, String)>,
    axum::Json(req): axum::Json<Value>,
) -> Response {
    auth!(h);
    put_layer(&sh, "workspace", &path, &req, &h)
}

pub(crate) async fn delete_workspace_file(
    State(sh): St,
    h: HeaderMap,
    Path((_ws, path)): Path<(String, String)>,
) -> Response {
    auth!(h);
    delete_layer(&sh, "workspace", &path)
}

pub(crate) async fn list_global_files(State(sh): St, h: HeaderMap) -> Response {
    auth!(h);
    list_layer(&sh, "global")
}

pub(crate) async fn put_global_file(
    State(sh): St,
    h: HeaderMap,
    Path(path): Path<String>,
    axum::Json(req): axum::Json<Value>,
) -> Response {
    auth!(h);
    put_layer(&sh, "global", &path, &req, &h)
}

pub(crate) async fn delete_global_file(
    State(sh): St,
    h: HeaderMap,
    Path(path): Path<String>,
) -> Response {
    auth!(h);
    delete_layer(&sh, "global", &path)
}

// ---- secrets ----

fn secret_json(name: &str) -> Value {
    json!({"scope": "workspace", "name": name, "updated_at": T0})
}

fn secret_name_error(name: &str) -> Option<&'static str> {
    if name.starts_with("perry.") {
        return Some("names that start with perry. are reserved");
    }
    let valid = |rest: &str| {
        !rest.is_empty()
            && rest
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '.')
    };
    match (name.strip_prefix("provider."), name.strip_prefix("git.")) {
        (Some(rest), _) | (_, Some(rest)) if valid(rest) => None,
        _ => Some("a secret name is provider.<name> or git.<host>"),
    }
}

pub(crate) async fn list_secrets(State(sh): St, h: HeaderMap, Path(_ws): Path<String>) -> Response {
    auth!(h);
    let st = sh.state.lock().unwrap();
    if !allowed(&st.settings, Need::Owner) {
        return forbidden();
    }
    let items: Vec<Value> = st
        .settings
        .secrets
        .iter()
        .filter(|(n, _)| !n.starts_with("perry."))
        .map(|(n, _)| secret_json(n))
        .collect();
    axum::Json(json!({ "items": items })).into_response()
}

pub(crate) async fn put_secret(
    State(sh): St,
    h: HeaderMap,
    Path((_ws, name)): Path<(String, String)>,
    axum::Json(req): axum::Json<Value>,
) -> Response {
    auth!(h);
    let mut st = sh.state.lock().unwrap();
    if !allowed(&st.settings, Need::Owner) {
        return forbidden();
    }
    if let Some(m) = secret_name_error(&name) {
        return bad(m);
    }
    let value = req["value"].as_str().unwrap_or("");
    if value.is_empty() {
        return bad("the value must not be empty");
    }
    let pending = st.settings.sync_pending;
    match st.settings.secrets.iter_mut().find(|(n, _)| *n == name) {
        Some(s) => s.1 = value.to_owned(),
        None => st.settings.secrets.push((name.clone(), value.to_owned())),
    }
    with_sync(pending, axum::Json(secret_json(&name)).into_response())
}

pub(crate) async fn delete_secret(
    State(sh): St,
    h: HeaderMap,
    Path((_ws, name)): Path<(String, String)>,
) -> Response {
    auth!(h);
    let mut st = sh.state.lock().unwrap();
    if !allowed(&st.settings, Need::Owner) {
        return forbidden();
    }
    if name.starts_with("perry.") {
        return bad("names that start with perry. are reserved");
    }
    let pending = st.settings.sync_pending;
    let before = st.settings.secrets.len();
    st.settings.secrets.retain(|(n, _)| *n != name);
    if st.settings.secrets.len() == before {
        return err(StatusCode::NOT_FOUND, "not_found", "secret");
    }
    with_sync(pending, StatusCode::NO_CONTENT.into_response())
}

// ---- global secrets and provider models (WI-139) ----

pub(crate) async fn list_global_secrets(State(sh): St, h: HeaderMap) -> Response {
    auth!(h);
    let st = sh.state.lock().unwrap();
    if !st.settings.is_admin {
        return forbidden();
    }
    let items: Vec<Value> = st
        .settings
        .global_secrets
        .iter()
        .map(|(n, _)| json!({"scope": "global", "name": n, "updated_at": T0}))
        .collect();
    axum::Json(json!({ "items": items })).into_response()
}

pub(crate) async fn put_global_secret(
    State(sh): St,
    h: HeaderMap,
    Path(name): Path<String>,
    axum::Json(req): axum::Json<Value>,
) -> Response {
    auth!(h);
    let mut st = sh.state.lock().unwrap();
    if !st.settings.is_admin {
        return forbidden();
    }
    if let Some(m) = secret_name_error(&name) {
        return bad(m);
    }
    let value = req["value"].as_str().unwrap_or("");
    if value.is_empty() {
        return bad("the value must not be empty");
    }
    let pending = st.settings.sync_pending;
    match st
        .settings
        .global_secrets
        .iter_mut()
        .find(|(n, _)| *n == name)
    {
        Some(s) => s.1 = value.to_owned(),
        None => st
            .settings
            .global_secrets
            .push((name.clone(), value.to_owned())),
    }
    with_sync(
        pending,
        axum::Json(json!({"scope": "global", "name": name, "updated_at": T0})).into_response(),
    )
}

pub(crate) async fn delete_global_secret(
    State(sh): St,
    h: HeaderMap,
    Path(name): Path<String>,
) -> Response {
    auth!(h);
    let mut st = sh.state.lock().unwrap();
    if !st.settings.is_admin {
        return forbidden();
    }
    let pending = st.settings.sync_pending;
    let before = st.settings.global_secrets.len();
    st.settings.global_secrets.retain(|(n, _)| *n != name);
    if st.settings.global_secrets.len() == before {
        return err(StatusCode::NOT_FOUND, "not_found", "secret");
    }
    with_sync(pending, StatusCode::NO_CONTENT.into_response())
}

/// `POST /workspaces/{ws}/pi/provider-models`: the fixture records the call and answers the
/// ids that the test set, or a 502 with the error text that the test set.
pub(crate) async fn provider_models(
    State(sh): St,
    h: HeaderMap,
    Path(_ws): Path<String>,
    axum::Json(req): axum::Json<Value>,
) -> Response {
    auth!(h);
    let mut st = sh.state.lock().unwrap();
    if !allowed(&st.settings, Need::Content) {
        return forbidden();
    }
    let call = (
        req["base_url"].as_str().unwrap_or("").to_owned(),
        req["api_key"].as_str().map(str::to_owned),
    );
    st.settings.provider_model_calls.push(call);
    if let Some(message) = st.settings.provider_models_error.take() {
        return err(StatusCode::BAD_GATEWAY, "provider_models_failed", &message);
    }
    axum::Json(json!({"model_ids": st.settings.provider_models})).into_response()
}
