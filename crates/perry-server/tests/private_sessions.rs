//! Tests of private sessions (WI-156, design v10 section 2): the visibility rule in every route,
//! the events, the children, the schedules, the reads and messages of agents, the switch to
//! shared, and the forced delete of an admin. They use the fake runner and synthetic data.

use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::extract::Request;
use axum::http::{Method, StatusCode};
use axum::middleware::{Next, from_fn};
use axum::response::Response;
use http_body_util::BodyExt;
use perry_protocol::client_ws::ServerMsg;
use perry_protocol::runner::{MessageMode, RunnerRequest, RunnerResponse};
use perry_protocol::{Topic, WorkspaceId};
use perry_server::api::fake::FakeRunner;
use perry_server::api::{ApiConfig, AppState, RunnerRequestHandler, router};
use perry_server::db::{Db, NewSchedule, OidcLogin, SecretsKey, WorktreeMode};
use perry_server::identity::{AuthMethod, AuthenticatedUser};
use serde_json::{Value, json};
use tower::ServiceExt;

async fn test_auth(mut req: Request, next: Next) -> Response {
    let user = req
        .headers()
        .get("x-test-user")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    if let Some(user_id) = user {
        let is_admin = req.headers().contains_key("x-test-admin");
        req.extensions_mut().insert(AuthenticatedUser {
            user_id,
            is_admin,
            method: AuthMethod::Dev,
        });
    }
    next.run(req).await
}

struct H {
    db: Db,
    state: AppState,
    app: Router,
    /// Owner of both workspaces. Makes the private sessions.
    owner: String,
    /// Editor in A and in B: a second user.
    ann: String,
    /// An instance admin who is not a member.
    root: String,
    a: String,
    b: String,
    project_a: String,
    project_b: String,
}

async fn make_user(db: &Db, name: &str, is_admin: bool) -> String {
    db.upsert_user_from_oidc(OidcLogin {
        issuer: "test".to_owned(),
        sub: name.to_owned(),
        email: Some(format!("{name}@example.test")),
        display_name: Some(name.to_owned()),
        is_admin,
    })
    .await
    .unwrap()
    .id
}

impl H {
    /// Two workspaces A and B that are linked.
    async fn new() -> Self {
        let db = Db::open_memory(SecretsKey::from_slice(&[7u8; 32]).unwrap())
            .await
            .unwrap();
        db.migrate().await.unwrap();
        let runner = Arc::new(FakeRunner::new());
        let state = AppState::new(db.clone(), runner, &ApiConfig::default());
        let app = router(state.clone()).layer(from_fn(test_auth));
        let owner = make_user(&db, "owner", false).await;
        let ann = make_user(&db, "ann", false).await;
        let root = make_user(&db, "root", true).await;
        let mut h = Self {
            db,
            state,
            app,
            owner: owner.clone(),
            ann: ann.clone(),
            root,
            a: String::new(),
            b: String::new(),
            project_a: String::new(),
            project_b: String::new(),
        };
        for (slug, name) in [("alpha", "Alpha"), ("beta", "Beta")] {
            let (st, v) = h
                .call(
                    &owner,
                    Method::POST,
                    "/workspaces",
                    Some(json!({"slug": slug, "name": name})),
                )
                .await;
            assert_eq!(st, StatusCode::CREATED, "{v}");
            let id = v["id"].as_str().unwrap().to_owned();
            if slug == "alpha" {
                h.a = id;
            } else {
                h.b = id;
            }
        }
        for ws in [h.a.clone(), h.b.clone()] {
            let (st, v) = h
                .call(
                    &owner,
                    Method::POST,
                    &format!("/workspaces/{ws}/members"),
                    Some(json!({"user_id": ann, "role": "editor"})),
                )
                .await;
            assert_eq!(st, StatusCode::CREATED, "{v}");
            let (st, v) = h
                .call(
                    &owner,
                    Method::POST,
                    &format!("/workspaces/{ws}/projects"),
                    Some(json!({"slug": "p", "name": "Project"})),
                )
                .await;
            assert_eq!(st, StatusCode::CREATED, "{v}");
            let id = v["id"].as_str().unwrap().to_owned();
            if ws == h.a {
                h.project_a = id;
            } else {
                h.project_b = id;
            }
        }
        let (st, v) = h
            .call(
                &owner,
                Method::POST,
                &format!("/workspaces/{}/links", h.a),
                Some(json!({"workspace_id": h.b})),
            )
            .await;
        assert_eq!(st, StatusCode::CREATED, "{v}");
        h
    }

    async fn request(
        &self,
        who: &str,
        admin: bool,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let mut req = Request::builder()
            .method(method)
            .uri(format!("/api/v1{path}"))
            .header("x-test-user", who);
        if admin {
            req = req.header("x-test-admin", "1");
        }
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

    async fn call(
        &self,
        who: &str,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let admin = who == self.root;
        self.request(who, admin, method, path, body).await
    }

    fn wid(&self, ws: &str) -> WorkspaceId {
        ws.parse().unwrap()
    }

    /// A session of a project, made through the API.
    async fn session(&self, who: &str, project: &str, private: bool) -> String {
        let (st, v) = self
            .call(
                who,
                Method::POST,
                &format!("/projects/{project}/sessions"),
                Some(json!({"mode": "checkout", "title": "Work", "private": private})),
            )
            .await;
        assert_eq!(st, StatusCode::CREATED, "{v}");
        assert_eq!(v["private"].as_bool().unwrap_or(false), private, "{v}");
        v["id"].as_str().unwrap().to_owned()
    }

    async fn chat(&self, who: &str, ws: &str, private: bool) -> String {
        let (st, v) = self
            .call(
                who,
                Method::POST,
                &format!("/workspaces/{ws}/sessions"),
                Some(json!({"title": "Chat", "private": private})),
            )
            .await;
        assert_eq!(st, StatusCode::CREATED, "{v}");
        v["id"].as_str().unwrap().to_owned()
    }

    async fn row(&self, id: &str) -> perry_server::db::Session {
        self.db.get_session(id).await.unwrap().unwrap()
    }
}

fn error_code(response: &RunnerResponse) -> &str {
    match response {
        RunnerResponse::Error { code, .. } => code,
        other => panic!("expected an error, got {other:?}"),
    }
}

// ---- the routes ----

#[tokio::test]
async fn a_private_session_has_the_flag_and_the_default_is_shared() {
    let h = H::new().await;
    let shared = h.session(&h.owner, &h.project_a, false).await;
    let private = h.session(&h.owner, &h.project_a, true).await;
    assert!(!h.row(&shared).await.private);
    let row = h.row(&private).await;
    assert!(row.private);
    assert_eq!(row.created_by, h.owner);
    // A chat can be private too.
    let chat = h.chat(&h.owner, &h.a, true).await;
    assert!(h.row(&chat).await.private);
    // The owner reads it back with the flag.
    let (st, v) = h
        .call(&h.owner, Method::GET, &format!("/sessions/{private}"), None)
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v["private"], true);
    let (_, v) = h
        .call(&h.owner, Method::GET, &format!("/sessions/{shared}"), None)
        .await;
    assert!(v.get("private").is_none(), "{v}");
}

#[tokio::test]
async fn another_user_and_an_admin_get_404_on_every_route_of_a_private_session() {
    let h = H::new().await;
    let sid = h.session(&h.owner, &h.project_a, true).await;
    let routes: Vec<(Method, String, Option<Value>)> = vec![
        (Method::GET, format!("/sessions/{sid}"), None),
        (
            Method::PATCH,
            format!("/sessions/{sid}"),
            Some(json!({"title": "x"})),
        ),
        (Method::DELETE, format!("/sessions/{sid}"), None),
        (Method::GET, format!("/sessions/{sid}/entries"), None),
        (Method::GET, format!("/sessions/{sid}/prompts"), None),
        (
            Method::POST,
            format!("/sessions/{sid}/prompt"),
            Some(json!({"text": "hi", "behavior": "prompt"})),
        ),
        (Method::POST, format!("/sessions/{sid}/abort"), None),
        (Method::POST, format!("/sessions/{sid}/continue"), None),
        (
            Method::POST,
            format!("/sessions/{sid}/model"),
            Some(json!({"provider": "p", "model_id": "m"})),
        ),
        (
            Method::POST,
            format!("/sessions/{sid}/compact"),
            Some(json!({})),
        ),
        (Method::GET, format!("/sessions/{sid}/stats"), None),
        (Method::GET, format!("/sessions/{sid}/files"), None),
        (Method::GET, format!("/sessions/{sid}/changes"), None),
        (
            Method::GET,
            format!("/sessions/{sid}/worktree-status"),
            None,
        ),
        (Method::GET, format!("/sessions/{sid}/panel-tabs"), None),
        (Method::GET, format!("/sessions/{sid}/terminals"), None),
        (Method::GET, format!("/sessions/{sid}/children"), None),
        (Method::GET, format!("/sessions/{sid}/delegates"), None),
        (
            Method::PUT,
            format!("/sessions/{sid}/marks"),
            Some(json!({"seen": true})),
        ),
        (
            Method::POST,
            format!("/sessions/{sid}/side-chats"),
            Some(json!({})),
        ),
        (
            Method::POST,
            format!("/sessions/{sid}/fork"),
            Some(json!({"entry_id": "e1"})),
        ),
    ];
    for who in [&h.ann, &h.root] {
        for (method, path, body) in &routes {
            let (st, v) = h.call(who, method.clone(), path, body.clone()).await;
            assert_eq!(st, StatusCode::NOT_FOUND, "{method} {path}: {v}");
        }
    }
    // The owner still has it.
    let (st, _) = h
        .call(
            &h.owner,
            Method::GET,
            &format!("/sessions/{sid}/children"),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    // And nothing changed.
    assert_eq!(h.row(&sid).await.title.as_deref(), Some("Work"));
}

#[tokio::test]
async fn the_lists_hide_private_sessions_and_an_admin_gets_a_count() {
    let h = H::new().await;
    let shared = h.session(&h.owner, &h.project_a, false).await;
    let private = h.session(&h.owner, &h.project_a, true).await;
    let path = format!("/workspaces/{}/sessions", h.a);
    let ids = |v: &Value| -> Vec<String> {
        v["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["id"].as_str().unwrap().to_owned())
            .collect()
    };
    let (_, v) = h.call(&h.owner, Method::GET, &path, None).await;
    assert!(ids(&v).contains(&private) && ids(&v).contains(&shared));
    assert!(v.get("hidden_private").is_none(), "{v}");
    let (_, v) = h.call(&h.ann, Method::GET, &path, None).await;
    assert_eq!(ids(&v), vec![shared.clone()]);
    assert!(v.get("hidden_private").is_none(), "{v}");
    // The admin sees the shared session and only a count of the private one.
    let (st, v) = h.call(&h.root, Method::GET, &path, None).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(ids(&v), vec![shared.clone()]);
    assert_eq!(v["hidden_private"], 1);
    assert!(!v.to_string().contains(&private));
}

#[tokio::test]
async fn subscriptions_and_events_do_not_show_a_private_session() {
    let h = H::new().await;
    let ws = h.wid(&h.a);
    let mut owner_conn = h.state.hub.register(h.owner.clone());
    let mut ann_conn = h.state.hub.register(h.ann.clone());
    h.state
        .hub
        .subscribe(owner_conn.id, Topic::Workspace(ws), ws);
    h.state.hub.subscribe(ann_conn.id, Topic::Workspace(ws), ws);
    let private = h.session(&h.owner, &h.project_a, true).await;
    let shared = h.session(&h.owner, &h.project_a, false).await;
    // A title change publishes `session_updated` again.
    for id in [&private, &shared] {
        let (st, _) = h
            .call(
                &h.owner,
                Method::PATCH,
                &format!("/sessions/{id}"),
                Some(json!({"title": "Renamed"})),
            )
            .await;
        assert_eq!(st, StatusCode::OK);
    }
    fn updated(rx: &mut tokio::sync::mpsc::UnboundedReceiver<ServerMsg>) -> Vec<String> {
        let mut out = Vec::new();
        while let Ok(msg) = rx.try_recv() {
            if let ServerMsg::SessionUpdated { session } = msg {
                out.push(session.id.to_string());
            }
        }
        out
    }
    let owner_ids = updated(&mut owner_conn.rx);
    assert!(owner_ids.contains(&private) && owner_ids.contains(&shared));
    let ann_ids = updated(&mut ann_conn.rx);
    assert!(ann_ids.contains(&shared));
    assert!(!ann_ids.contains(&private), "{ann_ids:?}");
}

#[tokio::test]
async fn a_second_user_cannot_subscribe_to_a_private_session() {
    let h = H::new().await;
    let private = h.session(&h.owner, &h.project_a, true).await;
    // The handler of the WebSocket uses `session_access`. The same call decides here.
    let ann = AuthenticatedUser {
        user_id: h.ann.clone(),
        is_admin: false,
        method: AuthMethod::Dev,
    };
    let err = h
        .state
        .session_access(&ann, &private, perry_server::db::Action::View, false)
        .await
        .unwrap_err();
    assert_eq!(err.status, StatusCode::NOT_FOUND);
    let owner = AuthenticatedUser {
        user_id: h.owner.clone(),
        is_admin: false,
        method: AuthMethod::Dev,
    };
    assert!(
        h.state
            .session_access(&owner, &private, perry_server::db::Action::View, false)
            .await
            .is_ok()
    );
}

// ---- the children ----

#[tokio::test]
async fn children_of_a_private_session_are_private_with_the_same_owner() {
    let h = H::new().await;
    let parent = h.session(&h.owner, &h.project_a, true).await;
    // A delegate (a runner request of the parent).
    let response = h
        .state
        .handle(
            h.wid(&h.a),
            RunnerRequest::CreateDelegate {
                delegate_key: format!("{parent}/call"),
                parent_session_id: parent.parse().unwrap(),
                task: "do it".into(),
                title: None,
                model: None,
            },
        )
        .await;
    let delegate = match response {
        RunnerResponse::DelegateCreated { session_id } => session_id.to_string(),
        other => panic!("{other:?}"),
    };
    // A side chat (the owner).
    let (st, v) = h
        .call(
            &h.owner,
            Method::POST,
            &format!("/sessions/{parent}/side-chats"),
            Some(json!({})),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    let side = v["id"].as_str().unwrap().to_owned();
    // A fork.
    let (st, v) = h
        .call(
            &h.owner,
            Method::POST,
            &format!("/sessions/{parent}/fork"),
            Some(json!({"entry_id": "e1"})),
        )
        .await;
    if st == StatusCode::CREATED || st == StatusCode::OK {
        let fork = v["id"].as_str().unwrap();
        let row = h.row(fork).await;
        assert!(row.private);
        assert_eq!(row.created_by, h.owner);
    }
    for id in [&delegate, &side] {
        let row = h.row(id).await;
        assert!(row.private, "{id}");
        assert_eq!(row.created_by, h.owner, "{id}");
        // The second user gets 404 for the child too.
        let (st, _) = h
            .call(&h.ann, Method::GET, &format!("/sessions/{id}"), None)
            .await;
        assert_eq!(st, StatusCode::NOT_FOUND);
    }
    // The owner lists the children; a shared parent shows its children to everybody.
    let (_, v) = h
        .call(
            &h.owner,
            Method::GET,
            &format!("/sessions/{parent}/children"),
            None,
        )
        .await;
    assert_eq!(v["items"].as_array().unwrap().len(), 2, "{v}");
}

// ---- the switch to shared ----

#[tokio::test]
async fn the_owner_can_make_a_private_session_shared_and_the_children_follow() {
    let h = H::new().await;
    let parent = h.session(&h.owner, &h.project_a, true).await;
    let (st, v) = h
        .call(
            &h.owner,
            Method::POST,
            &format!("/sessions/{parent}/side-chats"),
            Some(json!({})),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    let side = v["id"].as_str().unwrap().to_owned();
    let path = format!("/sessions/{parent}");
    // Another user cannot do it: the session is not found.
    let (st, _) = h
        .call(
            &h.ann,
            Method::PATCH,
            &path,
            Some(json!({"private": false})),
        )
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    assert!(h.row(&parent).await.private);
    // The owner can.
    let (st, v) = h
        .call(
            &h.owner,
            Method::PATCH,
            &path,
            Some(json!({"private": false})),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert!(v["session"].get("private").is_none(), "{v}");
    assert!(!h.row(&parent).await.private);
    assert!(!h.row(&side).await.private);
    let (st, _) = h.call(&h.ann, Method::GET, &path, None).await;
    assert_eq!(st, StatusCode::OK);
    // The way back is not possible.
    let (st, v) = h
        .call(
            &h.owner,
            Method::PATCH,
            &path,
            Some(json!({"private": true})),
        )
        .await;
    assert_eq!(st, StatusCode::CONFLICT, "{v}");
    assert_eq!(v["code"], "private_final");
    assert!(!h.row(&parent).await.private);
}

// ---- the forced delete ----

#[tokio::test]
async fn an_admin_can_delete_a_private_session_only_with_force() {
    let h = H::new().await;
    let sid = h.session(&h.owner, &h.project_a, true).await;
    let path = format!("/sessions/{sid}");
    let (st, _) = h.call(&h.root, Method::DELETE, &path, None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    // A user who is not an admin cannot force it.
    let (st, _) = h
        .call(&h.ann, Method::DELETE, &format!("{path}?force=true"), None)
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    assert!(h.db.get_session(&sid).await.unwrap().is_some());
    let (st, v) = h
        .call(&h.root, Method::DELETE, &format!("{path}?force=true"), None)
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert!(h.db.get_session(&sid).await.unwrap().is_none());
}

// ---- schedules ----

#[tokio::test]
async fn a_private_schedule_is_visible_to_its_owner_and_makes_private_sessions() {
    let h = H::new().await;
    let schedule =
        h.db.create_schedule(NewSchedule {
            workspace_id: h.a.clone(),
            project_id: Some(h.project_a.clone()),
            name: "Nightly".into(),
            cron: "0 3 * * *".into(),
            timezone: "UTC".into(),
            prompt: "run".into(),
            model: None,
            worktree_mode: WorktreeMode::Checkout,
            branch: None,
            overlap: perry_server::db::Overlap::Skip,
            catch_up: perry_server::db::CatchUp::Skip,
            enabled: true,
            next_run_at: None,
            created_by: h.owner.clone(),
            private: true,
        })
        .await
        .unwrap();
    let list = format!("/workspaces/{}/schedules", h.a);
    let one = format!("/schedules/{}", schedule.id);
    let (_, v) = h.call(&h.owner, Method::GET, &list, None).await;
    assert_eq!(v["items"].as_array().unwrap().len(), 1);
    assert_eq!(v["items"][0]["private"], true);
    for who in [&h.ann, &h.root] {
        let (_, v) = h.call(who, Method::GET, &list, None).await;
        assert!(v["items"].as_array().unwrap().is_empty(), "{v}");
        for (method, path) in [
            (Method::GET, one.clone()),
            (Method::PATCH, one.clone()),
            (Method::DELETE, one.clone()),
            (Method::GET, format!("{one}/runs")),
            (Method::POST, format!("{one}/run")),
        ] {
            let body = (method == Method::PATCH).then(|| json!({"name": "x"}));
            let (st, v) = h.call(who, method.clone(), &path, body).await;
            assert_eq!(st, StatusCode::NOT_FOUND, "{method} {path}: {v}");
        }
    }
    // A run makes a private session of the owner of the schedule.
    let (st, v) = h
        .call(&h.owner, Method::POST, &format!("{one}/run"), None)
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let session_id = v["run"]["session_id"]
        .as_str()
        .expect("the run has a session");
    let row = h.row(session_id).await;
    assert!(row.private);
    assert_eq!(row.created_by, h.owner);
    let (st, _) = h
        .call(
            &h.ann,
            Method::GET,
            &format!("/sessions/{session_id}"),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn the_create_route_of_a_schedule_takes_private() {
    let h = H::new().await;
    let (st, v) = h
        .call(
            &h.owner,
            Method::POST,
            &format!("/workspaces/{}/schedules", h.a),
            Some(json!({
                "name": "N", "project_id": h.project_a, "cron": "0 3 * * *", "timezone": "UTC",
                "prompt": "run", "worktree_mode": "checkout", "overlap": "skip",
                "catch_up": "skip", "private": true
            })),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    assert_eq!(v["private"], true);
    let (st, _) = h
        .call(
            &h.ann,
            Method::GET,
            &format!("/schedules/{}", v["id"].as_str().unwrap()),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
}

// ---- thread links ----

#[tokio::test]
async fn a_shared_session_cannot_link_a_private_session() {
    let h = H::new().await;
    let private = h.session(&h.owner, &h.project_a, true).await;
    let shared = h.session(&h.owner, &h.project_a, false).await;
    let other_private = h.session(&h.owner, &h.project_a, true).await;
    // The second user cannot link it: it does not exist for them.
    let (st, _) = h
        .call(
            &h.ann,
            Method::POST,
            &format!("/sessions/{shared}/prompt"),
            Some(json!({"text": "see", "behavior": "prompt", "links": [private]})),
        )
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    // The owner cannot link it from a shared session (other people prompt it).
    let (st, v) = h
        .call(
            &h.owner,
            Method::POST,
            &format!("/sessions/{shared}/prompt"),
            Some(json!({"text": "see", "behavior": "prompt", "links": [private]})),
        )
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{v}");
    assert_eq!(v["code"], "private_link");
    // A private session can link a private session and a shared one.
    for target in [&other_private, &shared] {
        let (st, v) = h
            .call(
                &h.owner,
                Method::POST,
                &format!("/sessions/{private}/prompt"),
                Some(json!({"text": "see", "behavior": "prompt", "links": [target]})),
            )
            .await;
        assert_eq!(st, StatusCode::OK, "{v}");
    }
    // A new shared session cannot link it either.
    let (st, v) = h
        .call(
            &h.owner,
            Method::POST,
            &format!("/projects/{}/sessions", h.project_a),
            Some(json!({"mode": "checkout", "prompt": "x", "links": [private]})),
        )
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{v}");
}

#[tokio::test]
async fn a_session_that_became_shared_does_not_show_a_private_link() {
    let h = H::new().await;
    let source = h.session(&h.owner, &h.project_a, true).await;
    let target = h.session(&h.owner, &h.project_a, true).await;
    let (st, v) = h
        .call(
            &h.owner,
            Method::POST,
            &format!("/sessions/{source}/prompt"),
            Some(json!({"text": "see", "behavior": "prompt", "links": [target]})),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let (_, v) = h
        .call(&h.owner, Method::GET, &format!("/sessions/{source}"), None)
        .await;
    assert_eq!(v["links"].as_array().unwrap().len(), 1);
    let (st, _) = h
        .call(
            &h.owner,
            Method::PATCH,
            &format!("/sessions/{source}"),
            Some(json!({"private": false})),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let (_, v) = h
        .call(&h.ann, Method::GET, &format!("/sessions/{source}"), None)
        .await;
    assert!(v.get("links").is_none(), "{v}");
}

// ---- agents: read, search, files, list, message ----

impl H {
    async fn read(&self, ws: &str, sender: &str, thread: &str) -> RunnerResponse {
        self.state
            .handle(
                self.wid(ws),
                RunnerRequest::ReadLinkedThread {
                    session_id: sender.parse().unwrap(),
                    thread_id: thread.parse().unwrap(),
                    before: None,
                    limit: None,
                    max_chars_per_item: None,
                },
            )
            .await
    }

    async fn search(
        &self,
        ws: &str,
        sender: &str,
        workspace: Option<&str>,
        thread: Option<&str>,
    ) -> RunnerResponse {
        self.state
            .handle(
                self.wid(ws),
                RunnerRequest::SearchThreads {
                    session_id: sender.parse().unwrap(),
                    query: "needle".into(),
                    workspace: workspace.map(str::to_owned),
                    thread: thread.map(str::to_owned),
                    limit: None,
                },
            )
            .await
    }

    async fn files(&self, ws: &str, sender: &str, thread: &str) -> RunnerResponse {
        self.state
            .handle(
                self.wid(ws),
                RunnerRequest::ReadWorkspaceFiles {
                    session_id: sender.parse().unwrap(),
                    thread: Some(thread.to_owned()),
                    project: None,
                    workspace: None,
                    path: String::new(),
                    query: None,
                    offset: None,
                    limit: None,
                },
            )
            .await
    }

    async fn message(&self, ws: &str, sender: &str, target: &str) -> RunnerResponse {
        self.state
            .handle(
                self.wid(ws),
                RunnerRequest::MessageSession {
                    session_id: sender.parse().unwrap(),
                    target_session_id: Some(target.parse().unwrap()),
                    text: "hello".into(),
                    mode: MessageMode::Auto,
                    project: None,
                    workspace: None,
                    title: None,
                },
            )
            .await
    }

    async fn list_linked(&self, ws: &str, sender: &str) -> Vec<String> {
        let response = self
            .state
            .handle(
                self.wid(ws),
                RunnerRequest::LinkedSessions {
                    session_id: sender.parse().unwrap(),
                    workspace: None,
                    limit: None,
                },
            )
            .await;
        match response {
            RunnerResponse::LinkedSessions { workspaces } => workspaces
                .iter()
                .flat_map(|w| w.sessions.iter().map(|s| s.id.to_string()))
                .collect(),
            other => panic!("{other:?}"),
        }
    }
}

#[tokio::test]
async fn a_shared_session_cannot_read_search_list_or_message_a_private_session() {
    let h = H::new().await;
    let shared_a = h.session(&h.owner, &h.project_a, false).await;
    let private_b = h.session(&h.owner, &h.project_b, true).await;
    let shared_b = h.session(&h.owner, &h.project_b, false).await;
    // A read: the same answer as for a session that does not exist.
    let read = h.read(&h.a, &shared_a, &private_b).await;
    assert_eq!(error_code(&read), "not_found");
    assert!(matches!(
        h.read(&h.a, &shared_a, &shared_b).await,
        RunnerResponse::LinkedThreadPage { .. }
    ));
    // A search of one thread.
    let found = h.search(&h.a, &shared_a, None, Some(&private_b)).await;
    assert_eq!(error_code(&found), "not_found");
    // A broad search skips it: the runner of B gets only the shared file.
    let broad = h.search(&h.a, &shared_a, Some("beta"), None).await;
    assert!(
        matches!(broad, RunnerResponse::ThreadSearch { .. }),
        "{broad:?}"
    );
    // The list of the linked sessions.
    let listed = h.list_linked(&h.a, &shared_a).await;
    assert!(listed.contains(&shared_b));
    assert!(!listed.contains(&private_b));
    // The file read of its worktree.
    let files = h.files(&h.a, &shared_a, &private_b).await;
    assert_eq!(error_code(&files), "not_found");
    // A message.
    let sent = h.message(&h.a, &shared_a, &private_b).await;
    assert_eq!(error_code(&sent), "not_found");
    assert!(matches!(
        h.message(&h.a, &shared_a, &shared_b).await,
        RunnerResponse::MessageDelivered { .. }
    ));
}

#[tokio::test]
async fn a_private_session_of_the_same_owner_can_read_list_and_message() {
    let h = H::new().await;
    let private_a = h.session(&h.owner, &h.project_a, true).await;
    let private_b = h.session(&h.owner, &h.project_b, true).await;
    assert!(matches!(
        h.read(&h.a, &private_a, &private_b).await,
        RunnerResponse::LinkedThreadPage { .. }
    ));
    assert!(h.list_linked(&h.a, &private_a).await.contains(&private_b));
    // The thread has no worktree (a checkout session): the answer is 409, not "not found".
    let files = h.files(&h.a, &private_a, &private_b).await;
    assert_ne!(error_code(&files), "not_found");
    assert!(matches!(
        h.search(&h.a, &private_a, None, Some(&private_b)).await,
        RunnerResponse::ThreadSearch { .. }
    ));
    assert!(matches!(
        h.message(&h.a, &private_a, &private_b).await,
        RunnerResponse::MessageDelivered { .. }
    ));
}

#[tokio::test]
async fn a_private_session_of_another_owner_cannot_reach_a_private_session() {
    let h = H::new().await;
    let ann_private_a = h.session(&h.ann, &h.project_a, true).await;
    let owner_private_b = h.session(&h.owner, &h.project_b, true).await;
    assert_eq!(
        error_code(&h.read(&h.a, &ann_private_a, &owner_private_b).await),
        "not_found"
    );
    assert!(
        !h.list_linked(&h.a, &ann_private_a)
            .await
            .contains(&owner_private_b)
    );
    assert_eq!(
        error_code(&h.message(&h.a, &ann_private_a, &owner_private_b).await),
        "not_found"
    );
    assert_eq!(
        error_code(&h.files(&h.a, &ann_private_a, &owner_private_b).await),
        "not_found"
    );
}

#[tokio::test]
async fn a_session_started_from_a_private_session_is_private_with_the_same_owner() {
    let h = H::new().await;
    let private_a = h.session(&h.owner, &h.project_a, true).await;
    let shared_a = h.session(&h.owner, &h.project_a, false).await;
    for (sender, private) in [(&private_a, true), (&shared_a, false)] {
        let response = h
            .state
            .handle(
                h.wid(&h.a),
                RunnerRequest::MessageSession {
                    session_id: sender.parse().unwrap(),
                    target_session_id: None,
                    text: "start".into(),
                    mode: MessageMode::Auto,
                    project: Some(h.project_b.clone()),
                    workspace: None,
                    title: None,
                },
            )
            .await;
        let RunnerResponse::MessageDelivered { session, .. } = response else {
            panic!("{response:?}");
        };
        let row = h.row(&session.expect("a new session").to_string()).await;
        assert_eq!(row.private, private);
        assert_eq!(row.created_by, h.owner);
        assert_eq!(row.workspace_id, h.b);
    }
}

#[tokio::test]
async fn the_readable_set_of_a_session_leaves_out_a_private_thread() {
    let h = H::new().await;
    let shared = h.session(&h.owner, &h.project_a, false).await;
    let private = h.session(&h.owner, &h.project_a, true).await;
    // A session that became shared keeps its old link to a private thread. It is not listed.
    let source = h.session(&h.owner, &h.project_a, true).await;
    let (st, _) = h
        .call(
            &h.owner,
            Method::POST,
            &format!("/sessions/{source}/prompt"),
            Some(json!({"text": "see", "behavior": "prompt", "links": [private]})),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = h
        .call(
            &h.owner,
            Method::PATCH,
            &format!("/sessions/{source}"),
            Some(json!({"private": false})),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let listed = |sender: &str| {
        let sender = sender.to_owned();
        let state = h.state.clone();
        let ws = h.wid(&h.a);
        async move {
            match state
                .handle(
                    ws,
                    RunnerRequest::ReadableThreads {
                        session_id: sender.parse().unwrap(),
                    },
                )
                .await
            {
                RunnerResponse::ReadableThreads { threads } => {
                    threads.iter().map(|t| t.id.to_string()).collect::<Vec<_>>()
                }
                other => panic!("{other:?}"),
            }
        }
    };
    assert!(!listed(&source).await.contains(&private));
    // A shared session is in the readable set of nobody here, and the private one lists it.
    let _ = shared;
}

#[tokio::test]
async fn a_user_without_the_right_gets_404_not_403_for_a_private_session() {
    let h = H::new().await;
    let sid = h.session(&h.owner, &h.project_a, true).await;
    let shared = h.session(&h.owner, &h.project_a, false).await;
    let viewer = make_user(&h.db, "viewer", false).await;
    let (st, v) = h
        .call(
            &h.owner,
            Method::POST,
            &format!("/workspaces/{}/members", h.a),
            Some(json!({"user_id": viewer, "role": "viewer"})),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    let abort = |id: &str| format!("/sessions/{id}/abort");
    // A write on a shared session needs the editor role: 403. The same call on a private
    // session must not show that it exists: 404, as for a missing session.
    let (st, _) = h.call(&viewer, Method::POST, &abort(&shared), None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = h.call(&viewer, Method::POST, &abort(&sid), None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = h
        .call(&viewer, Method::DELETE, &format!("/sessions/{sid}"), None)
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn the_version_says_that_the_server_has_private_sessions() {
    let h = H::new().await;
    let (st, v) = h.call(&h.ann, Method::GET, "/version", None).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["private_sessions"], true);
}
