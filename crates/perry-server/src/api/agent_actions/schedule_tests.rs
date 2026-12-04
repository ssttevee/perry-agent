//! Tests of the `perry_schedule` tool (WI-161). They call `AppState::handle` with
//! `RunnerRequest::AgentAction`, as the runner does. They use the fake runner and synthetic
//! data only.

use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::extract::Request;
use axum::http::{Method, StatusCode};
use axum::middleware::{Next, from_fn};
use axum::response::Response;
use http_body_util::BodyExt;
use perry_protocol::WorkspaceId;
use perry_protocol::runner::{RunnerRequest, RunnerResponse};
use serde_json::{Value, json};
use tower::ServiceExt;

use crate::api::fake::FakeRunner;
use crate::api::{ApiConfig, AppState, RunnerRequestHandler, router};
use crate::db::{Db, OidcLogin, SecretsKey};
use crate::identity::{AuthMethod, AuthenticatedUser};

const TOOL: &str = "perry_schedule";

async fn test_auth(mut req: Request, next: Next) -> Response {
    let user = req
        .headers()
        .get("x-test-user")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    if let Some(user_id) = user {
        req.extensions_mut().insert(AuthenticatedUser {
            user_id,
            is_admin: false,
            method: AuthMethod::Dev,
        });
    }
    next.run(req).await
}

struct H {
    db: Db,
    state: AppState,
    app: Router,
    owner: String,
    ann: String,
    bob: String,
    viewer: String,
    ws: String,
    project: String,
}

async fn make_user(db: &Db, name: &str) -> String {
    db.upsert_user_from_oidc(OidcLogin {
        issuer: "test".to_owned(),
        sub: name.to_owned(),
        email: Some(format!("{name}@example.test")),
        display_name: Some(name.to_owned()),
        is_admin: false,
    })
    .await
    .unwrap()
    .id
}

impl H {
    async fn new() -> Self {
        let db = Db::open_memory(SecretsKey::from_slice(&[7u8; 32]).unwrap())
            .await
            .unwrap();
        db.migrate().await.unwrap();
        let runner = Arc::new(FakeRunner::new());
        let state = AppState::new(db.clone(), runner, &ApiConfig::default());
        let app = router(state.clone()).layer(from_fn(test_auth));
        let owner = make_user(&db, "owner").await;
        let ann = make_user(&db, "ann").await;
        let bob = make_user(&db, "bob").await;
        let viewer = make_user(&db, "viewer").await;
        let mut h = Self {
            db,
            state,
            app,
            owner: owner.clone(),
            ann: ann.clone(),
            bob: bob.clone(),
            viewer: viewer.clone(),
            ws: String::new(),
            project: String::new(),
        };
        h.ws = h.workspace(&owner, "perry").await;
        for (who, role) in [(&ann, "editor"), (&bob, "editor"), (&viewer, "viewer")] {
            let (st, v) = h
                .call(
                    &owner,
                    Method::POST,
                    &format!("/workspaces/{}/members", h.ws),
                    Some(json!({"user_id": who, "role": role})),
                )
                .await;
            assert_eq!(st, StatusCode::CREATED, "{v}");
        }
        h.project = h.project_of(&owner, &h.ws.clone(), "p").await;
        h
    }

    async fn workspace(&self, who: &str, slug: &str) -> String {
        let (st, v) = self
            .call(
                who,
                Method::POST,
                "/workspaces",
                Some(json!({"slug": slug, "name": slug})),
            )
            .await;
        assert_eq!(st, StatusCode::CREATED, "{v}");
        v["id"].as_str().unwrap().to_owned()
    }

    async fn project_of(&self, who: &str, ws: &str, slug: &str) -> String {
        let (st, v) = self
            .call(
                who,
                Method::POST,
                &format!("/workspaces/{ws}/projects"),
                Some(json!({"slug": slug, "name": slug})),
            )
            .await;
        assert_eq!(st, StatusCode::CREATED, "{v}");
        v["id"].as_str().unwrap().to_owned()
    }

    async fn call(
        &self,
        who: &str,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let mut req = Request::builder()
            .method(method)
            .uri(format!("/api/v1{path}"))
            .header("x-test-user", who);
        let body = match body {
            Some(v) => {
                req = req.header("content-type", "application/json");
                Body::from(v.to_string())
            }
            None => Body::empty(),
        };
        let resp = self
            .app
            .clone()
            .oneshot(req.body(body).unwrap())
            .await
            .unwrap();
        let status = resp.status();
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    /// A session of the project made by `who`. A shared session also gets a prompt of `who`,
    /// so that `who` is its user (design-v10 section 3).
    async fn session(&self, who: &str, private: bool) -> String {
        let (st, v) = self
            .call(
                who,
                Method::POST,
                &format!("/projects/{}/sessions", self.project),
                Some(json!({"mode": "checkout", "model": "m0", "private": private})),
            )
            .await;
        assert_eq!(st, StatusCode::CREATED, "{v}");
        let id = v["id"].as_str().unwrap().to_owned();
        self.prompt(&id, who).await;
        id
    }

    async fn prompt(&self, session: &str, user: &str) {
        sqlx::query(
            "INSERT INTO session_prompts (id, session_id, user_id, kind, text, sent_at)
             VALUES (?, ?, ?, 'prompt', 'hi', ?)",
        )
        .bind(uuid::Uuid::now_v7().to_string())
        .bind(session)
        .bind(user)
        .bind(crate::db::now())
        .execute(self.db.pool())
        .await
        .unwrap();
    }

    fn wid(&self) -> WorkspaceId {
        self.ws.parse().unwrap()
    }

    async fn act(&self, session: &str, action: &str, args: Value) -> RunnerResponse {
        let request = RunnerRequest::AgentAction {
            session_id: session.parse().unwrap(),
            tool: TOOL.to_owned(),
            action: action.to_owned(),
            args,
        };
        self.state.handle(self.wid(), request).await
    }

    /// The result of a call that must work.
    async fn ok(&self, session: &str, action: &str, args: Value) -> Value {
        match self.act(session, action, args).await {
            RunnerResponse::AgentActionResult { result } => result,
            other => panic!("expected a result, got {other:?}"),
        }
    }

    /// The error code of a call that must fail.
    async fn code(&self, session: &str, action: &str, args: Value) -> String {
        match self.act(session, action, args).await {
            RunnerResponse::Error { code, .. } => code,
            other => panic!("expected an error, got {other:?}"),
        }
    }

    /// The arguments of a create with the required keys.
    fn args(&self, name: &str) -> Value {
        json!({
            "name": name, "project": self.project, "cron": "0 3 * * *",
            "timezone": "UTC", "prompt": "check the build",
        })
    }

    async fn records(&self) -> Vec<crate::db::AgentActionRow> {
        let mut rows = self.db.list_agent_actions(&self.ws, 100).await.unwrap();
        rows.reverse();
        rows
    }

    async fn schedule_row(&self, id: &str) -> Option<crate::db::Schedule> {
        self.db.get_schedule(id).await.unwrap()
    }
}

fn ids(list: &Value) -> Vec<String> {
    list["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["id"].as_str().unwrap().to_owned())
        .collect()
}

fn id(v: &Value) -> String {
    v["id"].as_str().unwrap().to_owned()
}

#[test]
fn every_action_has_a_row() {
    for action in ["list", "get", "create", "update", "delete", "run", "runs"] {
        assert!(
            super::super::levels::find(TOOL, action).is_some(),
            "no row for {action}"
        );
    }
}

// ---- the actions ----

#[tokio::test]
async fn create_gives_the_defaults_and_get_and_list_read_it() {
    let h = H::new().await;
    let s = h.session(&h.ann, false).await;
    let made = h.ok(&s, "create", h.args("Nightly")).await;
    assert_eq!(made["name"], "Nightly");
    assert_eq!(made["worktree_mode"], "fresh_worktree");
    assert_eq!(made["overlap"], "skip");
    assert_eq!(made["catch_up"], "skip");
    assert_eq!(made["enabled"], true);
    assert!(made.get("private").is_none(), "a shared schedule: {made}");
    assert_eq!(made["created_by"], h.ann);
    let sid = id(&made);
    let got = h.ok(&s, "get", json!({"schedule": sid})).await;
    assert_eq!(got["id"], made["id"]);
    let list = h.ok(&s, "list", json!({})).await;
    assert_eq!(ids(&list), vec![sid.clone()]);
    // Reads add no record. The create adds one.
    let rows = h.records().await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].action, "create");
    assert_eq!(rows[0].result, "done");
    assert_eq!(rows[0].level, "free");
    assert_eq!(rows[0].target, h.project);
}

#[tokio::test]
async fn create_takes_all_the_fields() {
    let h = H::new().await;
    let s = h.session(&h.ann, false).await;
    let mut args = h.args("Weekly");
    args["model"] = json!("m1");
    args["worktree_mode"] = json!("fixed_branch");
    args["branch"] = json!("release/1");
    args["overlap"] = json!("queue");
    args["catch_up"] = json!("run_once");
    args["enabled"] = json!(false);
    let made = h.ok(&s, "create", args).await;
    assert_eq!(made["model"], "m1");
    assert_eq!(made["worktree_mode"], "fixed_branch");
    assert_eq!(made["branch"], "release/1");
    assert_eq!(made["overlap"], "queue");
    assert_eq!(made["catch_up"], "run_once");
    assert_eq!(made["enabled"], false);
}

#[tokio::test]
async fn update_changes_fields_and_null_clears_model_and_branch() {
    let h = H::new().await;
    let s = h.session(&h.ann, false).await;
    let mut args = h.args("Nightly");
    args["model"] = json!("m1");
    args["worktree_mode"] = json!("fixed_branch");
    args["branch"] = json!("main");
    let sid = id(&h.ok(&s, "create", args).await);
    let before = h.schedule_row(&sid).await.unwrap().edit_revision;
    let out = h
        .ok(
            &s,
            "update",
            json!({"schedule": sid, "name": "Renamed", "cron": "30 4 * * *", "enabled": false,
                "model": null, "worktree_mode": "checkout", "branch": null}),
        )
        .await;
    assert_eq!(out["name"], "Renamed");
    assert_eq!(out["cron"], "30 4 * * *");
    assert_eq!(out["enabled"], false);
    assert!(out["model"].is_null());
    assert!(out["branch"].is_null());
    assert_eq!(out["worktree_mode"], "checkout");
    assert_eq!(out["revision"].as_i64(), Some(before + 1));
    let row = h.schedule_row(&sid).await.unwrap();
    assert_eq!(row.name, "Renamed");
    assert!(row.model.is_none());
}

#[tokio::test]
async fn update_refuses_a_bad_change() {
    let h = H::new().await;
    let s = h.session(&h.ann, false).await;
    let sid = id(&h.ok(&s, "create", h.args("Nightly")).await);
    let before = h.schedule_row(&sid).await.unwrap().edit_revision;
    for args in [
        json!({"schedule": sid}),
        json!({"schedule": sid, "name": null}),
        json!({"schedule": sid, "project": null}),
        json!({"schedule": sid, "cron": "not a rule"}),
        json!({"schedule": sid, "timezone": "Nowhere/Land"}),
        json!({"schedule": sid, "overlap": "sometimes"}),
        json!({"schedule": sid, "enabled": "yes"}),
        json!({"schedule": sid, "worktree_mode": "fixed_branch"}),
        json!({"schedule": sid, "private": true}),
        json!({"schedule": sid, "name": "  "}),
        json!({"name": "x"}),
    ] {
        assert_eq!(
            h.code(&s, "update", args.clone()).await,
            "invalid_input",
            "{args}"
        );
    }
    let row = h.schedule_row(&sid).await.unwrap();
    assert_eq!(row.name, "Nightly");
    assert_eq!(row.edit_revision, before);
}

#[tokio::test]
async fn delete_removes_the_schedule() {
    let h = H::new().await;
    let s = h.session(&h.ann, false).await;
    let sid = id(&h.ok(&s, "create", h.args("Nightly")).await);
    let out = h.ok(&s, "delete", json!({"schedule": sid})).await;
    assert_eq!(out["deleted"], sid);
    assert!(h.schedule_row(&sid).await.is_none());
    assert_eq!(
        h.code(&s, "get", json!({"schedule": sid})).await,
        "not_found"
    );
    assert_eq!(
        h.code(&s, "delete", json!({"schedule": sid})).await,
        "not_found"
    );
}

#[tokio::test]
async fn run_starts_a_run_and_runs_lists_it() {
    let h = H::new().await;
    let s = h.session(&h.ann, false).await;
    let mut args = h.args("Nightly");
    args["worktree_mode"] = json!("checkout");
    let sid = id(&h.ok(&s, "create", args).await);
    assert!(
        h.ok(&s, "runs", json!({"schedule": sid})).await["items"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    let out = h.ok(&s, "run", json!({"schedule": sid})).await;
    let run = &out["run"];
    assert_eq!(run["schedule_id"], sid);
    let session_id = run["session_id"].as_str().expect("the run has a session");
    let row = h.db.get_session(session_id).await.unwrap().unwrap();
    assert!(!row.private);
    assert_eq!(row.trigger.as_str(), "schedule");
    let runs = h.ok(&s, "runs", json!({"schedule": sid})).await;
    assert_eq!(ids(&runs), vec![id(run)]);
    // The run is open, and `overlap` is `skip`: a second run is a conflict.
    assert_eq!(
        h.code(&s, "run", json!({"schedule": sid})).await,
        "conflict"
    );
    let actions: Vec<String> = h.records().await.iter().map(|r| r.action.clone()).collect();
    assert!(actions.contains(&"run".to_owned()));
    assert!(!actions.contains(&"runs".to_owned()));
}

#[tokio::test]
async fn bad_arguments_are_refused() {
    let h = H::new().await;
    let s = h.session(&h.ann, false).await;
    let sid = id(&h.ok(&s, "create", h.args("Nightly")).await);
    let mut no_cron = h.args("A");
    no_cron.as_object_mut().unwrap().remove("cron");
    let mut bad_cron = h.args("A");
    bad_cron["cron"] = json!("every day");
    let mut bad_zone = h.args("A");
    bad_zone["timezone"] = json!("Nowhere/Land");
    let mut unknown_key = h.args("A");
    unknown_key["private"] = json!(true);
    let mut empty_name = h.args("  ");
    empty_name["prompt"] = json!("run");
    let mut bad_project = h.args("A");
    bad_project["project"] = json!("not-an-id");
    let mut no_project = h.args("A");
    no_project["project"] = json!("018f0000-0000-7000-8000-000000000000");
    let mut fixed = h.args("A");
    fixed["worktree_mode"] = json!("fixed_branch");
    let mut bad_type = h.args("A");
    bad_type["enabled"] = json!("yes");
    for (action, args) in [
        ("create", json!({})),
        ("create", no_cron),
        ("create", bad_cron),
        ("create", bad_zone),
        ("create", unknown_key),
        ("create", empty_name),
        ("create", bad_project),
        ("create", no_project),
        ("create", fixed),
        ("create", bad_type),
        ("list", json!({"project": "x"})),
        ("get", json!({})),
        ("get", json!({"schedule": 5})),
        ("get", json!({"schedule": "nope"})),
        ("get", json!({"schedule": sid, "extra": 1})),
        ("delete", json!({})),
        ("run", json!({})),
        ("runs", json!({"schedule": sid, "limit": 5})),
        ("run", json!("text")),
    ] {
        assert_eq!(
            h.code(&s, action, args.clone()).await,
            "invalid_input",
            "{action} {args}"
        );
    }
    assert_eq!(ids(&h.ok(&s, "list", json!({})).await), vec![sid]);
    // A refused call changes nothing. Only the first create is done. A call that the route
    // refuses is in the record as `failed`.
    let done = h
        .records()
        .await
        .iter()
        .filter(|r| r.result == "done")
        .count();
    assert_eq!(done, 1);
}

#[tokio::test]
async fn the_right_of_the_user_applies() {
    let h = H::new().await;
    let s = h.session(&h.ann, false).await;
    let sid = id(&h.ok(&s, "create", h.args("Nightly")).await);
    // A viewer cannot manage schedules, but can read them. The viewer is the user of a shared
    // session that has a prompt of the viewer.
    let v = h.session(&h.ann, false).await;
    h.prompt(&v, &h.viewer).await;
    assert_eq!(ids(&h.ok(&v, "list", json!({})).await), vec![sid.clone()]);
    assert_eq!(h.ok(&v, "get", json!({"schedule": sid})).await["id"], sid);
    for (action, args) in [
        ("create", h.args("B")),
        ("update", json!({"schedule": sid, "name": "x"})),
        ("delete", json!({"schedule": sid})),
        ("run", json!({"schedule": sid})),
    ] {
        assert_eq!(h.code(&v, action, args).await, "forbidden", "{action}");
    }
    assert!(h.schedule_row(&sid).await.is_some());
    assert_eq!(h.schedule_row(&sid).await.unwrap().name, "Nightly");
    // The refusals are in the record.
    let refused = h
        .records()
        .await
        .iter()
        .filter(|r| r.result == "refused")
        .count();
    assert_eq!(refused, 4);
}

#[tokio::test]
async fn a_schedule_of_another_workspace_is_not_reached() {
    let h = H::new().await;
    // The owner has both workspaces. The tool still works in the own workspace only.
    let other = h.workspace(&h.owner, "other").await;
    let project = h.project_of(&h.owner, &other, "q").await;
    let (st, v) = h
        .call(
            &h.owner,
            Method::POST,
            &format!("/workspaces/{other}/schedules"),
            Some(
                json!({"name": "Far", "project_id": project, "cron": "0 3 * * *",
                "timezone": "UTC", "prompt": "run", "worktree_mode": "checkout",
                "overlap": "skip", "catch_up": "skip"}),
            ),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    let far = id(&v);
    let s = h.session(&h.owner, false).await;
    for (action, args) in [
        ("get", json!({"schedule": far})),
        ("runs", json!({"schedule": far})),
        ("update", json!({"schedule": far, "name": "x"})),
        ("delete", json!({"schedule": far})),
        ("run", json!({"schedule": far})),
    ] {
        assert_eq!(h.code(&s, action, args).await, "not_found", "{action}");
    }
    // A project of another workspace is refused for a create.
    let mut args = h.args("Mixed");
    args["project"] = json!(project);
    assert_eq!(h.code(&s, "create", args).await, "invalid_input");
    assert!(h.schedule_row(&far).await.is_some());
    assert!(ids(&h.ok(&s, "list", json!({})).await).is_empty());
}

// ---- private sessions ----

#[tokio::test]
async fn a_private_session_makes_a_private_schedule() {
    let h = H::new().await;
    let s = h.session(&h.ann, true).await;
    let made = h.ok(&s, "create", h.args("Secret")).await;
    assert_eq!(made["private"], true);
    let row = h.schedule_row(&id(&made)).await.unwrap();
    assert!(row.private);
    assert_eq!(row.created_by, h.ann);
    // The model cannot choose the privacy, also not to make it shared.
    let mut args = h.args("Open");
    args["private"] = json!(false);
    assert_eq!(h.code(&s, "create", args).await, "invalid_input");
}

#[tokio::test]
async fn a_private_schedule_is_reached_only_by_a_private_session_of_its_owner() {
    let h = H::new().await;
    let open_session = h.session(&h.ann, false).await;
    let shared = id(&h.ok(&open_session, "create", h.args("Open")).await);
    let private_session = h.session(&h.ann, true).await;
    let secret = id(&h.ok(&private_session, "create", h.args("Secret")).await);

    // The owner in a private session sees both, and can use both.
    let list = h.ok(&private_session, "list", json!({})).await;
    let mut got = ids(&list);
    got.sort();
    let mut want = vec![shared.clone(), secret.clone()];
    want.sort();
    assert_eq!(got, want);
    assert_eq!(
        h.ok(&private_session, "get", json!({"schedule": secret}))
            .await["private"],
        true
    );
    h.ok(
        &private_session,
        "update",
        json!({"schedule": shared, "name": "Open2"}),
    )
    .await;

    // The same person in a shared session does not see the private schedule.
    assert_eq!(
        ids(&h.ok(&open_session, "list", json!({})).await),
        vec![shared.clone()]
    );
    for (action, args) in [
        ("get", json!({"schedule": secret})),
        ("runs", json!({"schedule": secret})),
        ("update", json!({"schedule": secret, "name": "x"})),
        ("delete", json!({"schedule": secret})),
        ("run", json!({"schedule": secret})),
    ] {
        assert_eq!(
            h.code(&open_session, action, args).await,
            "not_found",
            "{action}"
        );
    }

    // Another user, in a shared or a private session, does not see it either.
    let bob_shared = h.session(&h.bob, false).await;
    let bob_private = h.session(&h.bob, true).await;
    for session in [&bob_shared, &bob_private] {
        assert_eq!(
            ids(&h.ok(session, "list", json!({})).await),
            vec![shared.clone()]
        );
        for (action, args) in [
            ("get", json!({"schedule": secret})),
            ("update", json!({"schedule": secret, "name": "x"})),
            ("delete", json!({"schedule": secret})),
            ("run", json!({"schedule": secret})),
        ] {
            assert_eq!(h.code(session, action, args).await, "not_found", "{action}");
        }
    }
    let row = h.schedule_row(&secret).await.unwrap();
    assert_eq!(row.name, "Secret");
}

#[tokio::test]
async fn the_run_of_a_private_schedule_is_a_private_session() {
    let h = H::new().await;
    let s = h.session(&h.ann, true).await;
    let mut args = h.args("Secret");
    args["worktree_mode"] = json!("checkout");
    let sid = id(&h.ok(&s, "create", args).await);
    let out = h.ok(&s, "run", json!({"schedule": sid})).await;
    let session_id = out["run"]["session_id"].as_str().expect("a session");
    let row = h.db.get_session(session_id).await.unwrap().unwrap();
    assert!(row.private);
    assert_eq!(row.created_by, h.ann);
    // A private schedule can be deleted by the private session of its owner.
    h.ok(&s, "delete", json!({"schedule": sid})).await;
    assert!(h.schedule_row(&sid).await.is_none());
}

// ---- the checks between plan and execute ----

#[tokio::test]
async fn project_id_is_not_an_argument() {
    let h = H::new().await;
    let s = h.session(&h.ann, false).await;
    let sid = id(&h.ok(&s, "create", h.args("Nightly")).await);
    let mut args = h.args("Other");
    args.as_object_mut().unwrap().remove("project");
    args["project_id"] = json!(h.project);
    assert_eq!(h.code(&s, "create", args).await, "invalid_input");
    assert_eq!(
        h.code(
            &s,
            "update",
            json!({"schedule": sid, "project_id": h.project})
        )
        .await,
        "invalid_input"
    );
}

#[tokio::test]
async fn execute_fails_when_the_target_changed_after_the_plan() {
    let h = H::new().await;
    let s = h.session(&h.ann, false).await;
    let sid = id(&h.ok(&s, "create", h.args("Nightly")).await);
    let row = h.schedule_row(&sid).await.unwrap();
    let plan = super::plan_for(&row, "t", "m".to_owned());
    assert_eq!(plan.data["revision"].as_i64(), Some(row.edit_revision));
    super::check_identity(&plan, &row).unwrap();
    // Another owner, another privacy or another workspace is a conflict.
    let mut other = row.clone();
    other.private = true;
    assert_eq!(
        super::check_identity(&plan, &other).unwrap_err().code,
        "conflict"
    );
    let mut other = row.clone();
    other.created_by = h.bob.clone();
    assert_eq!(
        super::check_identity(&plan, &other).unwrap_err().code,
        "conflict"
    );
    let mut other = row.clone();
    other.workspace_id = "other".to_owned();
    assert_eq!(
        super::check_identity(&plan, &other).unwrap_err().code,
        "conflict"
    );
    // A change of the revision after the plan: the route refuses the stale `If-Match`.
    // The tool sends the revision of the plan, so an edit in between gives a conflict.
    h.ok(&s, "update", json!({"schedule": sid, "name": "Edited"}))
        .await;
    let newer = h.schedule_row(&sid).await.unwrap();
    assert_eq!(newer.edit_revision, row.edit_revision + 1);
    let mut headers = axum::http::HeaderMap::new();
    headers.insert(
        axum::http::header::IF_MATCH,
        row.edit_revision.to_string().parse().unwrap(),
    );
    let user = AuthenticatedUser {
        user_id: h.ann.clone(),
        is_admin: false,
        method: AuthMethod::Dev,
    };
    let req = serde_json::from_value(json!({"name": "Stale"})).unwrap();
    let err = crate::api::schedules::update(
        axum::extract::State(h.state.clone()),
        crate::api::extract::Auth(user),
        crate::api::extract::Path(sid.parse().unwrap()),
        headers,
        crate::api::extract::Body(req),
    )
    .await
    .unwrap_err();
    assert_eq!(
        h.schedule_row(&sid).await.unwrap().name,
        "Edited",
        "{err:?}"
    );
}
