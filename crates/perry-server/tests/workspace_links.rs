//! Tests of workspace links (WI-143): the routes and the rights, the two runner requests, each
//! check of the delivery in its order, the rate limit and the delivery to an idle, a running and
//! a stopped target. They use the fake runner.

use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::extract::Request;
use axum::http::{Method, StatusCode};
use axum::middleware::{Next, from_fn};
use axum::response::Response;
use http_body_util::BodyExt;
use perry_protocol::WorkspaceId;
use perry_protocol::runner::{MessageMode, RunnerRequest, RunnerResponse};
use perry_server::api::fake::{Call, FakeRunner};
use perry_server::api::{ApiConfig, AppState, RunnerRequestHandler, router};
use perry_server::db::{Db, OidcLogin, SecretsKey, SessionStatus, UpdateSession};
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
    runner: Arc<FakeRunner>,
    state: AppState,
    app: Router,
    /// Owner of both workspaces.
    owner: String,
    /// Editor in A only.
    ann: String,
    /// Editor in B only.
    bob: String,
    /// A member of neither workspace.
    stranger: String,
    /// A viewer in A.
    viewer: String,
    a: String,
    b: String,
    project_a: String,
    project_b: String,
}

async fn user(db: &Db, name: &str) -> String {
    make_user(db, name, false).await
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
    async fn new() -> Self {
        let db = Db::open_memory(SecretsKey::from_slice(&[7u8; 32]).unwrap())
            .await
            .unwrap();
        db.migrate().await.unwrap();
        let runner = Arc::new(FakeRunner::new());
        let state = AppState::new(db.clone(), runner.clone(), &ApiConfig::default());
        let app = router(state.clone()).layer(from_fn(test_auth));
        let owner = user(&db, "owner").await;
        let ann = user(&db, "ann").await;
        let bob = user(&db, "bob").await;
        let stranger = user(&db, "stranger").await;
        let viewer = user(&db, "viewer").await;
        let mut h = Self {
            db,
            runner,
            state,
            app,
            owner: owner.clone(),
            ann: ann.clone(),
            bob: bob.clone(),
            stranger,
            viewer: viewer.clone(),
            a: String::new(),
            b: String::new(),
            project_a: String::new(),
            project_b: String::new(),
        };
        for (slug, name) in [("perry", "Perry"), ("fabrum", "Fabrum")] {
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
            if slug == "perry" {
                h.a = id;
            } else {
                h.b = id;
            }
        }
        for (ws, who, role) in [
            (h.a.clone(), &ann, "editor"),
            (h.a.clone(), &viewer, "viewer"),
            (h.b.clone(), &bob, "editor"),
        ] {
            let (st, v) = h
                .call(
                    &owner,
                    Method::POST,
                    &format!("/workspaces/{ws}/members"),
                    Some(json!({"user_id": who, "role": role})),
                )
                .await;
            assert_eq!(st, StatusCode::CREATED, "{v}");
        }
        for ws in [h.a.clone(), h.b.clone()] {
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
        self.request(who, false, method, path, body).await
    }

    fn wid(&self, ws: &str) -> WorkspaceId {
        ws.parse().unwrap()
    }

    /// Link A and B as the owner.
    async fn link(&self) -> String {
        let (st, v) = self
            .call(
                &self.owner,
                Method::POST,
                &format!("/workspaces/{}/links", self.a),
                Some(json!({"workspace_id": self.b})),
            )
            .await;
        assert_eq!(st, StatusCode::CREATED, "{v}");
        v["id"].as_str().unwrap().to_owned()
    }

    /// A session of a project (through the API), made by `who`.
    async fn session(&self, who: &str, project: &str) -> String {
        let (st, v) = self
            .call(
                who,
                Method::POST,
                &format!("/projects/{project}/sessions"),
                Some(json!({"mode": "checkout", "model": "m0", "title": "Work"})),
            )
            .await;
        assert_eq!(st, StatusCode::CREATED, "{v}");
        v["id"].as_str().unwrap().to_owned()
    }

    async fn chat(&self, who: &str, ws: &str) -> String {
        let (st, v) = self
            .call(
                who,
                Method::POST,
                &format!("/workspaces/{ws}/sessions"),
                Some(json!({})),
            )
            .await;
        assert_eq!(st, StatusCode::CREATED, "{v}");
        v["id"].as_str().unwrap().to_owned()
    }

    async fn set_status(&self, session: &str, status: SessionStatus) {
        self.db
            .update_session(
                session,
                UpdateSession {
                    status: Some(status),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
    }

    /// The sender asks the server to send a message to the target. The runner of the workspace
    /// of the sender asks.
    async fn message(
        &self,
        sender_ws: &str,
        sender: &str,
        target: &str,
        text: &str,
        mode: MessageMode,
    ) -> RunnerResponse {
        self.state
            .handle(
                self.wid(sender_ws),
                RunnerRequest::MessageSession {
                    session_id: sender.parse().unwrap(),
                    target_session_id: Some(target.parse().unwrap()),
                    text: text.to_owned(),
                    mode,
                    project: None,
                    workspace: None,
                    title: None,
                },
            )
            .await
    }

    /// The sender asks the server to start a new session in a project (WI-155).
    async fn start(
        &self,
        sender_ws: &str,
        sender: &str,
        project: &str,
        workspace: Option<&str>,
        title: Option<&str>,
        text: &str,
    ) -> RunnerResponse {
        self.state
            .handle(
                self.wid(sender_ws),
                RunnerRequest::MessageSession {
                    session_id: sender.parse().unwrap(),
                    target_session_id: None,
                    text: text.to_owned(),
                    mode: MessageMode::Auto,
                    project: Some(project.to_owned()),
                    workspace: workspace.map(str::to_owned),
                    title: title.map(str::to_owned),
                },
            )
            .await
    }

    /// How many sessions that are not archived the workspace has.
    async fn session_count(&self, ws: &str) -> usize {
        self.db
            .list_linked_sessions(ws, 100, None)
            .await
            .unwrap()
            .len()
    }

    async fn linked(
        &self,
        ws: &str,
        sender: &str,
        workspace: Option<&str>,
        limit: Option<u32>,
    ) -> RunnerResponse {
        self.state
            .handle(
                self.wid(ws),
                RunnerRequest::LinkedSessions {
                    session_id: sender.parse().unwrap(),
                    workspace: workspace.map(str::to_owned),
                    limit,
                },
            )
            .await
    }

    fn prompt_commands(&self, session: &str) -> Vec<Value> {
        self.runner
            .calls()
            .into_iter()
            .filter_map(|c| match c {
                Call::Rpc {
                    session: s,
                    command,
                    ..
                } if s.to_string() == session && command["type"] == "prompt" => Some(command),
                _ => None,
            })
            .collect()
    }

    fn starts(&self, session: &str) -> usize {
        self.runner
            .calls()
            .iter()
            .filter(|c| matches!(c, Call::StartSession { request, .. } if request.session_id.to_string() == session))
            .count()
    }
}

fn error_of(response: RunnerResponse) -> (String, String) {
    match response {
        RunnerResponse::Error { code, message } => (code, message),
        other => panic!("expected an error, got {other:?}"),
    }
}

fn delivered_status(response: RunnerResponse) -> String {
    match response {
        RunnerResponse::MessageDelivered { status, .. } => status,
        other => panic!("expected a delivery, got {other:?}"),
    }
}

// ---- routes ----

#[tokio::test]
async fn an_owner_of_both_workspaces_links_them_and_both_sides_list_the_link() {
    let h = H::new().await;
    let (st, v) = h
        .call(
            &h.owner,
            Method::POST,
            &format!("/workspaces/{}/links", h.a),
            Some(json!({"workspace_id": h.b})),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    assert_eq!(v["workspace"]["id"], json!(h.b));
    assert_eq!(v["workspace"]["name"], "Fabrum");
    assert_eq!(v["workspace"]["slug"], "fabrum");
    assert_eq!(v["created_by"], json!(h.owner));
    assert!(v["created_at"].is_string());
    let id = v["id"].as_str().unwrap().to_owned();
    // The list of each side has the other workspace.
    let (st, a) = h
        .call(
            &h.ann,
            Method::GET,
            &format!("/workspaces/{}/links", h.a),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{a}");
    assert_eq!(a["items"].as_array().unwrap().len(), 1);
    assert_eq!(a["items"][0]["id"], json!(id));
    assert_eq!(a["items"][0]["workspace"]["slug"], "fabrum");
    let (st, b) = h
        .call(
            &h.bob,
            Method::GET,
            &format!("/workspaces/{}/links", h.b),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{b}");
    assert_eq!(b["items"][0]["workspace"]["slug"], "perry");
    // A viewer can read the list. A stranger gets 404.
    let (st, _) = h
        .call(
            &h.viewer,
            Method::GET,
            &format!("/workspaces/{}/links", h.a),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = h
        .call(
            &h.stranger,
            Method::GET,
            &format!("/workspaces/{}/links", h.a),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_link_to_itself_or_a_second_link_is_refused() {
    let h = H::new().await;
    let (st, v) = h
        .call(
            &h.owner,
            Method::POST,
            &format!("/workspaces/{}/links", h.a),
            Some(json!({"workspace_id": h.a})),
        )
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(v["code"], "self_link");
    h.link().await;
    // The same pair again, from the other side too.
    for (from, to) in [(&h.a, &h.b), (&h.b, &h.a)] {
        let (st, v) = h
            .call(
                &h.owner,
                Method::POST,
                &format!("/workspaces/{from}/links"),
                Some(json!({"workspace_id": to})),
            )
            .await;
        assert_eq!(st, StatusCode::CONFLICT, "{v}");
        assert_eq!(v["code"], "already_linked");
    }
}

#[tokio::test]
async fn only_an_owner_of_both_workspaces_or_an_admin_can_link() {
    let h = H::new().await;
    let path = format!("/workspaces/{}/links", h.a);
    // An editor of A that cannot see B: 404 for B.
    let (st, _) = h
        .call(
            &h.ann,
            Method::POST,
            &path,
            Some(json!({"workspace_id": h.b})),
        )
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    // A stranger cannot see A.
    let (st, _) = h
        .call(
            &h.stranger,
            Method::POST,
            &path,
            Some(json!({"workspace_id": h.b})),
        )
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    // An owner of A who is only a viewer in B gets 403. Make bob an owner of nothing: use the
    // owner of A, who joins B as a viewer.
    let carol = user(&h.db, "carol").await;
    for (ws, role) in [(&h.a, "owner"), (&h.b, "viewer")] {
        let (st, v) = h
            .call(
                &h.owner,
                Method::POST,
                &format!("/workspaces/{ws}/members"),
                Some(json!({"user_id": carol, "role": role})),
            )
            .await;
        assert_eq!(st, StatusCode::CREATED, "{v}");
    }
    let (st, v) = h
        .call(
            &carol,
            Method::POST,
            &path,
            Some(json!({"workspace_id": h.b})),
        )
        .await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{v}");
    // An instance admin can link workspaces that they do not own.
    let admin = make_user(&h.db, "admin", true).await;
    let (st, v) = h
        .request(
            &admin,
            true,
            Method::POST,
            &path,
            Some(json!({"workspace_id": h.b})),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
}

#[tokio::test]
async fn an_owner_of_either_workspace_or_an_admin_removes_a_link() {
    let h = H::new().await;
    let id = h.link().await;
    let path = format!("/workspaces/{}/links/{id}", h.a);
    // An editor cannot remove it. A stranger cannot see the workspace.
    let (st, _) = h.call(&h.ann, Method::DELETE, &path, None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = h.call(&h.stranger, Method::DELETE, &path, None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    // A link id of another workspace pair is 404 under this workspace.
    let c = {
        let (st, v) = h
            .call(
                &h.owner,
                Method::POST,
                "/workspaces",
                Some(json!({"slug": "c", "name": "C"})),
            )
            .await;
        assert_eq!(st, StatusCode::CREATED);
        v["id"].as_str().unwrap().to_owned()
    };
    let (st, _) = h
        .call(
            &h.owner,
            Method::DELETE,
            &format!("/workspaces/{c}/links/{id}"),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    // An owner of B only (an editor of A) can remove it through A.
    let dave = user(&h.db, "dave").await;
    for (ws, role) in [(&h.a, "viewer"), (&h.b, "owner")] {
        let (st, _) = h
            .call(
                &h.owner,
                Method::POST,
                &format!("/workspaces/{ws}/members"),
                Some(json!({"user_id": dave, "role": role})),
            )
            .await;
        assert_eq!(st, StatusCode::CREATED);
    }
    let (st, v) = h.call(&dave, Method::DELETE, &path, None).await;
    assert_eq!(st, StatusCode::NO_CONTENT, "{v}");
    let (st, v) = h.call(&dave, Method::DELETE, &path, None).await;
    assert_eq!(st, StatusCode::NOT_FOUND, "{v}");
    // An admin can remove a link too.
    let id = h.link().await;
    let admin = make_user(&h.db, "admin", true).await;
    let (st, _) = h
        .request(
            &admin,
            true,
            Method::DELETE,
            &format!("/workspaces/{}/links/{id}", h.b),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
}

// ---- the list of linked sessions ----

#[tokio::test]
async fn the_list_has_the_sessions_of_the_linked_workspaces_only() {
    let h = H::new().await;
    let sender = h.session(&h.owner, &h.project_a).await;
    // No link: no workspace.
    let RunnerResponse::LinkedSessions { workspaces } = h.linked(&h.a, &sender, None, None).await
    else {
        panic!("wrong response");
    };
    assert!(workspaces.is_empty());
    h.link().await;
    let s1 = h.session(&h.bob, &h.project_b).await;
    let chat = h.chat(&h.bob, &h.b).await;
    let archived = h.session(&h.bob, &h.project_b).await;
    let (st, _) = h
        .call(
            &h.owner,
            Method::PATCH,
            &format!("/sessions/{archived}"),
            Some(json!({"archived": true})),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let RunnerResponse::LinkedSessions { workspaces } = h.linked(&h.a, &sender, None, None).await
    else {
        panic!("wrong response");
    };
    assert_eq!(workspaces.len(), 1);
    assert_eq!(workspaces[0].slug, "fabrum");
    assert_eq!(workspaces[0].name, "Fabrum");
    let ids: Vec<String> = workspaces[0]
        .sessions
        .iter()
        .map(|s| s.id.to_string())
        .collect();
    assert!(ids.contains(&s1) && ids.contains(&chat));
    assert!(
        !ids.contains(&archived),
        "an archived session is not listed"
    );
    assert!(!ids.contains(&sender), "the own workspace is not listed");
    let by_id = |id: &str| {
        workspaces[0]
            .sessions
            .iter()
            .find(|s| s.id.to_string() == id)
            .unwrap()
    };
    assert_eq!(by_id(&s1).kind, "session");
    assert_eq!(by_id(&s1).project.as_deref(), Some("Project"));
    assert_eq!(by_id(&chat).kind, "chat");
    assert_eq!(by_id(&chat).project, None);
    assert!(!by_id(&s1).last_activity_at.is_empty());
    // The other direction works too, and the filter and the limit apply.
    let RunnerResponse::LinkedSessions { workspaces } =
        h.linked(&h.b, &s1, Some("PERRY"), Some(1)).await
    else {
        panic!("wrong response");
    };
    assert_eq!(workspaces.len(), 1);
    assert_eq!(workspaces[0].sessions.len(), 1);
    // A filter that matches no linked workspace is an error.
    let (code, _) = error_of(h.linked(&h.b, &s1, Some("nothing"), None).await);
    assert_eq!(code, "not_found");
    // The sender must belong to the workspace of the runner.
    let (code, _) = error_of(h.linked(&h.b, &sender, None, None).await);
    assert_eq!(code, "not_found");
}

#[tokio::test]
async fn an_archived_workspace_is_not_listed_and_a_removed_link_hides_the_workspace() {
    let h = H::new().await;
    let sender = h.session(&h.owner, &h.project_a).await;
    let _ = h.session(&h.bob, &h.project_b).await;
    let id = h.link().await;
    let (st, _) = h
        .call(
            &h.owner,
            Method::PATCH,
            &format!("/workspaces/{}", h.b),
            Some(json!({"archived": true})),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let RunnerResponse::LinkedSessions { workspaces } = h.linked(&h.a, &sender, None, None).await
    else {
        panic!("wrong response");
    };
    assert!(
        workspaces.is_empty(),
        "an archived workspace keeps its link but is hidden"
    );
    // The link is still there.
    let (_, v) = h
        .call(
            &h.owner,
            Method::GET,
            &format!("/workspaces/{}/links", h.a),
            None,
        )
        .await;
    assert_eq!(v["items"][0]["id"], json!(id));
}

// ---- the delivery: the checks in order ----

#[tokio::test]
async fn the_checks_run_in_order() {
    let h = H::new().await;
    let sender = h.session(&h.owner, &h.project_a).await;
    let target = h.session(&h.bob, &h.project_b).await;
    // 1. A target that does not exist.
    let missing = uuid_like();
    let (code, _) = error_of(
        h.message(&h.a, &sender, &missing, "hi", MessageMode::Auto)
            .await,
    );
    assert_eq!(code, "not_found");
    // A sender of another workspace: the runner cannot act for it.
    let (code, _) = error_of(
        h.message(&h.b, &sender, &target, "hi", MessageMode::Auto)
            .await,
    );
    assert_eq!(code, "not_found");
    // Empty text.
    let (code, _) = error_of(
        h.message(&h.a, &sender, &target, "  ", MessageMode::Auto)
            .await,
    );
    assert_eq!(code, "invalid_request");
    // 2. No link yet.
    let (code, message) = error_of(
        h.message(&h.a, &sender, &target, "hi", MessageMode::Auto)
            .await,
    );
    assert_eq!(code, "forbidden");
    assert!(message.contains("not linked"), "{message}");
    // The same workspace is refused.
    let same = h.chat(&h.owner, &h.a).await;
    let (code, _) = error_of(
        h.message(&h.a, &sender, &same, "hi", MessageMode::Auto)
            .await,
    );
    assert_eq!(code, "invalid_request");
    // 1 again: an archived target is a conflict, before the link check.
    let archived = h.session(&h.bob, &h.project_b).await;
    let (st, _) = h
        .call(
            &h.owner,
            Method::PATCH,
            &format!("/sessions/{archived}"),
            Some(json!({"archived": true})),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let (code, _) = error_of(
        h.message(&h.a, &sender, &archived, "hi", MessageMode::Auto)
            .await,
    );
    assert_eq!(code, "conflict");
    // Nothing was sent and nothing was counted.
    assert!(h.prompt_commands(&target).is_empty());
    assert_eq!(h.db.count_workspace_messages(&sender).await.unwrap(), 0);
}

fn uuid_like() -> String {
    "01900000-0000-7000-8000-0000000000ff".to_owned()
}

#[tokio::test]
async fn the_user_must_use_sessions_in_the_target_workspace() {
    let h = H::new().await;
    h.link().await;
    let target = h.session(&h.bob, &h.project_b).await;
    // A sender that ann made (no prompt yet): ann is no member of B.
    let sender = h.session(&h.ann, &h.project_a).await;
    let (code, message) = error_of(
        h.message(&h.a, &sender, &target, "hi", MessageMode::Auto)
            .await,
    );
    assert_eq!(code, "forbidden");
    assert_eq!(message, "user ann cannot use sessions in workspace Fabrum");
    assert!(h.prompt_commands(&target).is_empty());
    assert_eq!(h.db.count_workspace_messages(&sender).await.unwrap(), 0);
    // A sender of the owner, with a prompt of ann: the last prompt decides.
    let sender2 = h.session(&h.owner, &h.project_a).await;
    let (st, v) = h
        .call(
            &h.ann,
            Method::POST,
            &format!("/sessions/{sender2}/prompt"),
            Some(json!({"text": "go", "behavior": "prompt"})),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let (code, message) = error_of(
        h.message(&h.a, &sender2, &target, "hi", MessageMode::Auto)
            .await,
    );
    assert_eq!(code, "forbidden");
    assert!(message.starts_with("user ann cannot"), "{message}");
    // A viewer of B has no UseSessions right either. Make a sender of the viewer's prompt.
    let carol = user(&h.db, "carol").await;
    for (ws, role) in [(&h.a, "editor"), (&h.b, "viewer")] {
        let (st, _) = h
            .call(
                &h.owner,
                Method::POST,
                &format!("/workspaces/{ws}/members"),
                Some(json!({"user_id": carol, "role": role})),
            )
            .await;
        assert_eq!(st, StatusCode::CREATED);
    }
    let sender3 = h.session(&carol, &h.project_a).await;
    let (code, message) = error_of(
        h.message(&h.a, &sender3, &target, "hi", MessageMode::Auto)
            .await,
    );
    assert_eq!(code, "forbidden");
    assert!(message.contains("carol"), "{message}");
}

// ---- the delivery ----

#[tokio::test]
async fn a_message_to_an_idle_target_is_a_prompt_with_the_message_and_the_user() {
    let h = H::new().await;
    h.link().await;
    let sender = h.session(&h.owner, &h.project_a).await;
    let target = h.session(&h.bob, &h.project_b).await;
    h.set_status(&target, SessionStatus::Idle).await;
    let starts = h.starts(&target);
    let status = delivered_status(
        h.message(
            &h.a,
            &sender,
            &target,
            "Please fix the button.",
            MessageMode::Auto,
        )
        .await,
    );
    assert_eq!(status, "idle");
    let prompts = h.prompt_commands(&target);
    assert_eq!(prompts.len(), 1);
    let command = &prompts[0];
    let ctx = &command["perry_workspace_message"];
    let delivery_id = ctx["delivery_id"].as_str().unwrap();
    assert_eq!(
        command["message"],
        json!(format!("/perry-workspace-message {delivery_id}"))
    );
    assert!(command.get("streamingBehavior").is_none(), "{command}");
    let expected = format!(
        "Message from session \"Work\" ({sender}) in workspace \"Perry\", sent for owner:\n\nPlease fix the button.\n\nTo answer, call message_session with session=\"{sender}\"."
    );
    assert_eq!(ctx["content"], json!(expected));
    assert!(ctx.get("deliver_as").is_none(), "{ctx}");
    assert_eq!(ctx["details"]["from_workspace_id"], json!(h.a));
    assert_eq!(ctx["details"]["from_workspace_name"], "Perry");
    assert_eq!(ctx["details"]["from_session_id"], json!(sender));
    assert_eq!(ctx["details"]["from_title"], "Work");
    assert_eq!(
        ctx["details"]["sent_by"],
        json!({"id": h.owner, "name": "owner"})
    );
    // The prompt record names the user of the message, and the message is counted.
    let rows = h.db.list_session_prompts(&target).await.unwrap();
    let last = rows.last().unwrap();
    assert_eq!(last.user_id, h.owner);
    assert_eq!(last.text, expected);
    assert_eq!(h.db.count_workspace_messages(&sender).await.unwrap(), 1);
    assert_eq!(
        h.starts(&target),
        starts,
        "an idle target is not started again"
    );
}

#[tokio::test]
async fn a_message_to_a_running_target_is_a_follow_up_or_a_steer() {
    let h = H::new().await;
    h.link().await;
    let sender = h.session(&h.owner, &h.project_a).await;
    let target = h.session(&h.bob, &h.project_b).await;
    h.set_status(&target, SessionStatus::Running).await;
    let status = delivered_status(
        h.message(&h.a, &sender, &target, "one", MessageMode::Auto)
            .await,
    );
    assert_eq!(status, "running");
    delivered_status(
        h.message(&h.a, &sender, &target, "two", MessageMode::FollowUp)
            .await,
    );
    delivered_status(
        h.message(&h.a, &sender, &target, "three", MessageMode::Steer)
            .await,
    );
    let prompts = h.prompt_commands(&target);
    assert_eq!(prompts.len(), 3);
    let behavior = |i: usize| {
        (
            prompts[i]["streamingBehavior"].clone(),
            prompts[i]["perry_workspace_message"]["deliver_as"].clone(),
        )
    };
    assert_eq!(behavior(0), (json!("followUp"), json!("follow_up")));
    assert_eq!(behavior(1), (json!("followUp"), json!("follow_up")));
    assert_eq!(behavior(2), (json!("steer"), json!("steer")));
    // An idle target gets a steer as a normal prompt.
    h.set_status(&target, SessionStatus::Idle).await;
    delivered_status(
        h.message(&h.a, &sender, &target, "four", MessageMode::Steer)
            .await,
    );
    let last = h.prompt_commands(&target).pop().unwrap();
    assert!(last.get("streamingBehavior").is_none());
    assert!(last["perry_workspace_message"].get("deliver_as").is_none());
}

#[tokio::test]
async fn a_message_to_a_stopped_target_starts_it_first() {
    let h = H::new().await;
    h.link().await;
    let sender = h.session(&h.owner, &h.project_a).await;
    let target = h.session(&h.bob, &h.project_b).await;
    h.set_status(&target, SessionStatus::Stopped).await;
    let before = h.starts(&target);
    let status = delivered_status(
        h.message(&h.a, &sender, &target, "wake up", MessageMode::Auto)
            .await,
    );
    assert_eq!(status, "stopped");
    assert_eq!(h.starts(&target), before + 1);
    assert_eq!(h.prompt_commands(&target).len(), 1);
    let row = h.db.get_session(&target).await.unwrap().unwrap();
    assert_eq!(row.status, SessionStatus::Idle);
}

#[tokio::test]
async fn a_refused_prompt_is_not_counted_and_a_removed_link_stops_the_messages() {
    let h = H::new().await;
    let link = h.link().await;
    let sender = h.session(&h.owner, &h.project_a).await;
    let target = h.session(&h.bob, &h.project_b).await;
    h.set_status(&target, SessionStatus::Idle).await;
    h.runner
        .fail_next_rpc(perry_server::api::runner::RunnerError::Unavailable(
            "down".into(),
        ));
    let (code, _) = error_of(
        h.message(&h.a, &sender, &target, "hi", MessageMode::Auto)
            .await,
    );
    assert_ne!(code, "");
    assert_eq!(h.db.count_workspace_messages(&sender).await.unwrap(), 0);
    delivered_status(
        h.message(&h.a, &sender, &target, "hi again", MessageMode::Auto)
            .await,
    );
    assert_eq!(h.db.count_workspace_messages(&sender).await.unwrap(), 1);
    // Remove the link: no message goes in either direction. The record stays.
    let (st, _) = h
        .call(
            &h.owner,
            Method::DELETE,
            &format!("/workspaces/{}/links/{link}", h.a),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    assert_eq!(h.db.count_workspace_messages(&sender).await.unwrap(), 1);
    for (ws, from, to) in [(&h.a, &sender, &target), (&h.b, &target, &sender)] {
        let (code, _) = error_of(h.message(ws, from, to, "x", MessageMode::Auto).await);
        assert_eq!(code, "forbidden");
    }
}

#[tokio::test]
async fn a_message_to_or_from_an_archived_workspace_is_refused() {
    let h = H::new().await;
    h.link().await;
    let sender = h.session(&h.owner, &h.project_a).await;
    let target = h.session(&h.bob, &h.project_b).await;
    let (st, _) = h
        .call(
            &h.owner,
            Method::PATCH,
            &format!("/workspaces/{}", h.b),
            Some(json!({"archived": true})),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let (code, _) = error_of(
        h.message(&h.a, &sender, &target, "x", MessageMode::Auto)
            .await,
    );
    assert_eq!(code, "conflict");
    let (code, _) = error_of(
        h.message(&h.b, &target, &sender, "x", MessageMode::Auto)
            .await,
    );
    assert_eq!(code, "conflict");
    assert!(h.prompt_commands(&target).is_empty());
}

// ---- the rate limit ----

#[tokio::test]
async fn one_session_can_send_twenty_messages_in_ten_minutes() {
    let h = H::new().await;
    h.link().await;
    let sender = h.session(&h.owner, &h.project_a).await;
    let target = h.session(&h.bob, &h.project_b).await;
    h.set_status(&target, SessionStatus::Idle).await;
    for i in 0..20 {
        delivered_status(
            h.message(&h.a, &sender, &target, &format!("m{i}"), MessageMode::Auto)
                .await,
        );
    }
    let (code, message) = error_of(
        h.message(&h.a, &sender, &target, "m20", MessageMode::Auto)
            .await,
    );
    assert_eq!(code, "rate_limited");
    assert!(message.contains("20"), "{message}");
    assert_eq!(h.prompt_commands(&target).len(), 20);
    // Another sender is not affected.
    let other = h.session(&h.owner, &h.project_a).await;
    delivered_status(
        h.message(&h.a, &other, &target, "hello", MessageMode::Auto)
            .await,
    );
    // The answer of the target goes the other way with its own count.
    delivered_status(
        h.message(&h.b, &target, &sender, "answer", MessageMode::Auto)
            .await,
    );
}

#[tokio::test]
async fn one_link_carries_sixty_messages_in_ten_minutes() {
    let h = H::new().await;
    h.link().await;
    let target = h.session(&h.bob, &h.project_b).await;
    h.set_status(&target, SessionStatus::Idle).await;
    let mut senders = Vec::new();
    for _ in 0..4 {
        senders.push(h.session(&h.owner, &h.project_a).await);
    }
    for i in 0..60 {
        delivered_status(
            h.message(&h.a, &senders[i / 20], &target, "m", MessageMode::Auto)
                .await,
        );
    }
    let (code, message) = error_of(
        h.message(&h.a, &senders[3], &target, "one more", MessageMode::Auto)
            .await,
    );
    assert_eq!(code, "rate_limited");
    assert!(message.contains("60"), "{message}");
}

// ---- new sessions (WI-155) ----

/// The new session of a start.
fn started(response: RunnerResponse) -> (String, String) {
    match response {
        RunnerResponse::MessageDelivered {
            status,
            session: Some(session),
        } => (status, session.to_string()),
        other => panic!("expected a start, got {other:?}"),
    }
}

#[tokio::test]
async fn a_start_in_a_linked_workspace_makes_a_session_with_a_worktree_and_the_sender_note() {
    let h = H::new().await;
    h.link().await;
    let sender = h.session(&h.owner, &h.project_a).await;
    let (status, new) = started(
        h.start(
            &h.a,
            &sender,
            &h.project_b,
            None,
            Some("  Fix   the\nbutton "),
            "Please fix the button.",
        )
        .await,
    );
    assert!(!status.is_empty());
    let row = h.db.get_session(&new).await.unwrap().unwrap();
    assert_eq!(row.workspace_id, h.b);
    assert_eq!(row.project_id.as_deref(), Some(h.project_b.as_str()));
    assert_eq!(row.title.as_deref(), Some("Fix the button"));
    assert_eq!(row.created_by, h.owner);
    assert!(row.worktree_id.is_some(), "the app makes a worktree");
    assert!(row.archived_at.is_none());
    assert_eq!(h.starts(&new), 1);
    // The first prompt is the message with the sender note, for the user of the sender.
    let prompts = h.prompt_commands(&new);
    assert_eq!(prompts.len(), 1);
    let expected = format!(
        "Message from session \"Work\" ({sender}) in workspace \"Perry\", sent for owner:\n\nPlease fix the button.\n\nTo answer, call message_session with session=\"{sender}\"."
    );
    assert_eq!(
        prompts[0]["perry_workspace_message"]["content"],
        json!(expected)
    );
    assert_eq!(
        prompts[0]["perry_workspace_message"]["details"]["from_session_id"],
        json!(sender)
    );
    let rows = h.db.list_session_prompts(&new).await.unwrap();
    assert_eq!(rows.last().unwrap().user_id, h.owner);
    assert_eq!(rows.last().unwrap().text, expected);
    // The start is recorded: the new session is the target.
    assert_eq!(h.db.count_workspace_messages(&sender).await.unwrap(), 1);
    let to: String = sqlx_target(&h, &sender).await;
    assert_eq!(to, new);
    // The sender can message the new session after that.
    h.set_status(&new, SessionStatus::Idle).await;
    let status = delivered_status(
        h.message(&h.a, &sender, &new, "One more thing.", MessageMode::Auto)
            .await,
    );
    assert_eq!(status, "idle");
    assert_eq!(h.prompt_commands(&new).len(), 2);
}

async fn sqlx_target(h: &H, sender: &str) -> String {
    h.db.workspace_message_targets(sender)
        .await
        .unwrap()
        .remove(0)
}

#[tokio::test]
async fn a_start_without_a_title_has_no_title_and_the_normal_rules_apply() {
    let h = H::new().await;
    h.link().await;
    let sender = h.session(&h.owner, &h.project_a).await;
    let (_, new) = started(h.start(&h.a, &sender, &h.project_b, None, None, "hi").await);
    let row = h.db.get_session(&new).await.unwrap().unwrap();
    assert_eq!(row.title, None);
    let (_, new) = started(
        h.start(&h.a, &sender, &h.project_b, None, Some("   "), "hi")
            .await,
    );
    assert_eq!(h.db.get_session(&new).await.unwrap().unwrap().title, None);
}

#[tokio::test]
async fn a_start_in_the_own_workspace_needs_no_link_and_has_no_link_limit() {
    let h = H::new().await;
    let sender = h.session(&h.owner, &h.project_a).await;
    let (_, new) = started(
        h.start(&h.a, &sender, "Project", Some("perry"), None, "hi")
            .await,
    );
    let row = h.db.get_session(&new).await.unwrap().unwrap();
    assert_eq!(row.workspace_id, h.a);
    assert_eq!(row.project_id.as_deref(), Some(h.project_a.as_str()));
    assert!(row.worktree_id.is_some());
    assert_eq!(h.prompt_commands(&new).len(), 1);
    assert_eq!(h.db.count_workspace_messages(&sender).await.unwrap(), 1);
}

#[tokio::test]
async fn a_project_is_found_by_id_name_slug_and_a_workspace_name_resolves_an_ambiguous_name() {
    let h = H::new().await;
    h.link().await;
    let sender = h.session(&h.owner, &h.project_a).await;
    // By name: "Project" is in both workspaces, so it is ambiguous without a workspace.
    let (code, message) = error_of(h.start(&h.a, &sender, "project", None, None, "hi").await);
    assert_eq!(code, "conflict");
    assert!(message.contains("more than one"), "{message}");
    assert_eq!(h.session_count(&h.b).await, 0);
    // The workspace by slug, by name and by id.
    for workspace in ["fabrum", "Fabrum", h.b.as_str()] {
        let (_, new) = started(
            h.start(&h.a, &sender, "Project", Some(workspace), None, "hi")
                .await,
        );
        assert_eq!(
            h.db.get_session(&new).await.unwrap().unwrap().workspace_id,
            h.b
        );
    }
    // By slug of the project, and by id.
    let (_, new) = started(
        h.start(&h.a, &sender, "p", Some("fabrum"), None, "hi")
            .await,
    );
    assert_eq!(
        h.db.get_session(&new).await.unwrap().unwrap().workspace_id,
        h.b
    );
    let (_, new) = started(h.start(&h.a, &sender, &h.project_b, None, None, "hi").await);
    assert_eq!(
        h.db.get_session(&new).await.unwrap().unwrap().workspace_id,
        h.b
    );
    // An id with a workspace filter that does not match is refused.
    let (code, _) = error_of(
        h.start(&h.a, &sender, &h.project_b, Some("perry"), None, "hi")
            .await,
    );
    assert_eq!(code, "not_found");
    // Unknown names.
    let (code, _) = error_of(
        h.start(&h.a, &sender, "nope", Some("fabrum"), None, "hi")
            .await,
    );
    assert_eq!(code, "not_found");
    let (code, _) = error_of(
        h.start(&h.a, &sender, "Project", Some("nowhere"), None, "hi")
            .await,
    );
    assert_eq!(code, "not_found");
}

#[tokio::test]
async fn a_start_without_a_link_is_refused_and_makes_nothing() {
    let h = H::new().await;
    let sender = h.session(&h.owner, &h.project_a).await;
    let (code, message) = error_of(h.start(&h.a, &sender, &h.project_b, None, None, "hi").await);
    assert_eq!(code, "not_found");
    // An unknown id gives the same answer, so a caller cannot test ids.
    let (code2, message2) = error_of(
        h.start(
            &h.a,
            &sender,
            "01900000-0000-7000-8000-0000000000aa",
            None,
            None,
            "hi",
        )
        .await,
    );
    assert_eq!(code2, code);
    assert!(message2.starts_with("project \""), "{message2}");
    assert!(message.starts_with("project \""), "{message}");
    // A name in a workspace that is not linked is not found.
    let (code, _) = error_of(
        h.start(&h.a, &sender, "Project", Some("fabrum"), None, "hi")
            .await,
    );
    assert_eq!(code, "not_found");
    assert_eq!(h.session_count(&h.b).await, 0);
    assert_eq!(h.db.count_workspace_messages(&sender).await.unwrap(), 0);
}

#[tokio::test]
async fn a_start_in_an_archived_workspace_or_project_is_refused() {
    let h = H::new().await;
    h.link().await;
    let sender = h.session(&h.owner, &h.project_a).await;
    let (st, v) = h
        .call(
            &h.owner,
            Method::PATCH,
            &format!("/projects/{}", h.project_b),
            Some(json!({"archived": true})),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let (code, _) = error_of(h.start(&h.a, &sender, &h.project_b, None, None, "hi").await);
    assert_eq!(code, "conflict");
    let (st, _) = h
        .call(
            &h.owner,
            Method::PATCH,
            &format!("/workspaces/{}", h.b),
            Some(json!({"archived": true})),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let (code, _) = error_of(h.start(&h.a, &sender, &h.project_b, None, None, "hi").await);
    assert_eq!(code, "conflict");
    assert_eq!(h.session_count(&h.b).await, 0);
    assert_eq!(h.db.count_workspace_messages(&sender).await.unwrap(), 0);
}

#[tokio::test]
async fn a_start_needs_the_right_of_the_user_of_the_last_prompt() {
    let h = H::new().await;
    h.link().await;
    // Ann is no member of B.
    let sender = h.session(&h.ann, &h.project_a).await;
    let (code, message) = error_of(h.start(&h.a, &sender, &h.project_b, None, None, "hi").await);
    assert_eq!(code, "forbidden");
    assert_eq!(message, "user ann cannot use sessions in workspace Fabrum");
    assert_eq!(h.session_count(&h.b).await, 0);
    assert_eq!(h.db.count_workspace_messages(&sender).await.unwrap(), 0);
}

#[tokio::test]
async fn one_session_can_start_five_sessions_in_one_hour() {
    let h = H::new().await;
    h.link().await;
    let sender = h.session(&h.owner, &h.project_a).await;
    for _ in 0..5 {
        started(h.start(&h.a, &sender, &h.project_b, None, None, "hi").await);
    }
    let (code, message) = error_of(h.start(&h.a, &sender, &h.project_b, None, None, "hi").await);
    assert_eq!(code, "rate_limited");
    assert!(message.contains("5"), "{message}");
    assert_eq!(h.session_count(&h.b).await, 5);
    // Messages still go until their own limit. Another sender can start.
    let other = h.session(&h.owner, &h.project_a).await;
    started(h.start(&h.a, &other, &h.project_b, None, None, "hi").await);
    // The starts count as messages: 5 starts and 15 messages make the 20.
    let target = h.session(&h.bob, &h.project_b).await;
    h.set_status(&target, SessionStatus::Idle).await;
    for i in 0..15 {
        delivered_status(
            h.message(&h.a, &sender, &target, &format!("m{i}"), MessageMode::Auto)
                .await,
        );
    }
    let (code, message) = error_of(
        h.message(&h.a, &sender, &target, "m15", MessageMode::Auto)
            .await,
    );
    assert_eq!(code, "rate_limited");
    assert!(message.contains("20"), "{message}");
}

#[tokio::test]
async fn a_failed_creation_is_not_counted_and_a_failed_first_prompt_keeps_the_session() {
    let h = H::new().await;
    h.link().await;
    let sender = h.session(&h.owner, &h.project_a).await;
    h.runner
        .fail_next_git(perry_server::api::runner::RunnerError::Unavailable(
            "down".into(),
        ));
    let (code, _) = error_of(h.start(&h.a, &sender, &h.project_b, None, None, "hi").await);
    assert_ne!(code, "");
    assert_eq!(h.session_count(&h.b).await, 0);
    assert_eq!(h.db.count_workspace_messages(&sender).await.unwrap(), 0);
    // The first prompt fails: the session stays, the record stays, and the error names the id.
    h.runner
        .fail_next_rpc(perry_server::api::runner::RunnerError::Unavailable(
            "down".into(),
        ));
    let (_, message) = error_of(h.start(&h.a, &sender, &h.project_b, None, None, "hi").await);
    assert!(message.contains("first prompt failed"), "{message}");
    assert_eq!(h.session_count(&h.b).await, 1);
    assert_eq!(h.db.count_workspace_messages(&sender).await.unwrap(), 1);
    let kept =
        h.db.list_linked_sessions(&h.b, 10, None)
            .await
            .unwrap()
            .remove(0);
    assert!(message.contains(&kept.session.id), "{message}");
    assert_eq!(kept.session.status, SessionStatus::Error);
}

#[tokio::test]
async fn a_request_with_a_session_and_a_project_or_with_neither_is_refused() {
    let h = H::new().await;
    h.link().await;
    let sender = h.session(&h.owner, &h.project_a).await;
    let target = h.session(&h.bob, &h.project_b).await;
    let response = h
        .state
        .handle(
            h.wid(&h.a),
            RunnerRequest::MessageSession {
                session_id: sender.parse().unwrap(),
                target_session_id: Some(target.parse().unwrap()),
                text: "x".into(),
                mode: MessageMode::Auto,
                project: Some(h.project_b.clone()),
                workspace: None,
                title: None,
            },
        )
        .await;
    assert_eq!(error_of(response).0, "invalid_request");
    let response = h
        .state
        .handle(
            h.wid(&h.a),
            RunnerRequest::MessageSession {
                session_id: sender.parse().unwrap(),
                target_session_id: None,
                text: "x".into(),
                mode: MessageMode::Auto,
                project: None,
                workspace: None,
                title: None,
            },
        )
        .await;
    assert_eq!(error_of(response).0, "invalid_request");
    let (code, _) = error_of(h.start(&h.a, &sender, &h.project_b, None, None, "  ").await);
    assert_eq!(code, "invalid_request");
}
