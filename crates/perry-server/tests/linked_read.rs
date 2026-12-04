//! Tests of the read and the search across linked workspaces (WI-146): the checks of a read in
//! order, the rights, the rate limit, a slow and an old runner, the scope and the notes of a
//! search. They use the fake runner.

use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::Request;
use axum::http::{Method, StatusCode};
use axum::middleware::{Next, from_fn};
use axum::response::Response;
use http_body_util::BodyExt;
use perry_protocol::WorkspaceId;
use perry_protocol::runner::{RunnerRequest, RunnerResponse, ThreadFileHit};
use perry_server::api::RunnerError;
use perry_server::api::fake::{Call, FakeRunner};
use perry_server::api::{ApiConfig, AppState, RunnerRequestHandler, router};
use perry_server::db::{Db, OidcLogin, SecretsKey, UpdateSession};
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
        let viewer = user(&db, "viewer").await;
        let mut h = Self {
            db,
            runner,
            state,
            app,
            owner: owner.clone(),
            ann: ann.clone(),
            bob: bob.clone(),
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

    /// Give a session a session file, so that a read or a search can name it.
    async fn file(&self, session: &str, name: &str) -> String {
        let path = format!("/ws/sessions/{name}.jsonl");
        self.db
            .update_session(
                session,
                UpdateSession {
                    pi_session_file: Some(Some(path.clone())),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        path
    }

    /// Remove the session file of a session (the fake runner gives each started session one).
    async fn no_file(&self, session: &str) {
        self.db
            .update_session(
                session,
                UpdateSession {
                    pi_session_file: Some(None),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
    }

    fn starts(&self, session: &str) -> usize {
        self.runner
            .calls()
            .iter()
            .filter(|c| matches!(c, Call::StartSession { request, .. } if request.session_id.to_string() == session))
            .count()
    }

    /// The user links `target` for the prompt of `session`: the target joins the readable set of
    /// the session. `who` becomes the user of the last prompt.
    async fn link_thread(&self, who: &str, session: &str, target: &str) {
        let (st, v) = self
            .call(
                who,
                Method::POST,
                &format!("/sessions/{session}/prompt"),
                Some(json!({"text": "see", "behavior": "prompt", "links": [target]})),
            )
            .await;
        assert_eq!(st, StatusCode::OK, "{v}");
    }

    async fn archive(&self, who: &str, session: &str) {
        let (st, v) = self
            .call(
                who,
                Method::PATCH,
                &format!("/sessions/{session}"),
                Some(json!({"archived": true})),
            )
            .await;
        assert_eq!(st, StatusCode::OK, "{v}");
    }

    async fn read(&self, ws: &str, sender: &str, thread: &str) -> RunnerResponse {
        self.state
            .handle(
                self.wid(ws),
                RunnerRequest::ReadLinkedThread {
                    session_id: sender.parse().unwrap(),
                    thread_id: thread.parse().unwrap(),
                    before: Some(7),
                    limit: Some(3),
                    max_chars_per_item: None,
                },
            )
            .await
    }

    async fn search(
        &self,
        ws: &str,
        sender: &str,
        query: &str,
        workspace: Option<&str>,
        thread: Option<&str>,
        limit: Option<u32>,
    ) -> RunnerResponse {
        self.state
            .handle(
                self.wid(ws),
                RunnerRequest::SearchThreads {
                    session_id: sender.parse().unwrap(),
                    query: query.to_owned(),
                    workspace: workspace.map(str::to_owned),
                    thread: thread.map(str::to_owned),
                    limit,
                },
            )
            .await
    }

    fn read_calls(&self) -> Vec<(WorkspaceId, String)> {
        self.runner
            .calls()
            .into_iter()
            .filter_map(|c| match c {
                Call::ReadThreadFile {
                    workspace, file, ..
                } => Some((workspace, file)),
                _ => None,
            })
            .collect()
    }

    fn search_calls(&self) -> Vec<(WorkspaceId, Vec<String>)> {
        self.runner
            .calls()
            .into_iter()
            .filter_map(|c| match c {
                Call::SearchThreadFiles {
                    workspace, files, ..
                } => Some((workspace, files.into_iter().map(|f| f.file).collect())),
                _ => None,
            })
            .collect()
    }
}

fn error_of(response: RunnerResponse) -> (String, String) {
    match response {
        RunnerResponse::Error { code, message } => (code, message),
        other => panic!("expected an error, got {other:?}"),
    }
}

fn page_of(response: RunnerResponse) -> Value {
    match response {
        RunnerResponse::LinkedThreadPage { page } => page,
        other => panic!("expected a page, got {other:?}"),
    }
}

fn found(response: RunnerResponse) -> (Vec<Value>, Vec<Value>) {
    match response {
        RunnerResponse::ThreadSearch { hits, notes } => (
            hits.iter()
                .map(|h| serde_json::to_value(h).unwrap())
                .collect(),
            notes
                .iter()
                .map(|n| serde_json::to_value(n).unwrap())
                .collect(),
        ),
        other => panic!("expected hits, got {other:?}"),
    }
}

fn hit(thread: &str, position: usize, timestamp: &str, snippet: &str) -> ThreadFileHit {
    ThreadFileHit {
        thread_id: thread.parse().unwrap(),
        title: Some("Work".into()),
        position,
        role: "user".into(),
        timestamp: Some(timestamp.to_owned()),
        snippet: snippet.to_owned(),
    }
}

fn unsupported() -> RunnerError {
    RunnerError::Rejected {
        code: "unsupported".into(),
        message: "unknown request".into(),
    }
}

// ---- the read ----

#[tokio::test]
async fn a_linked_thread_is_read_from_the_runner_of_its_workspace() {
    let h = H::new().await;
    h.link().await;
    let sender = h.session(&h.owner, &h.project_a).await;
    let target = h.session(&h.bob, &h.project_b).await;
    let file = h.file(&target, "target").await;
    let starts = h.starts(&target);
    h.runner.set_thread_file_page(
        h.wid(&h.b),
        json!({"status": "idle", "live": false, "total": 1, "items": [{"position": 0, "role": "user", "text": "hi"}],
            "next_before": null, "no_transcript": false}),
    );
    let page = page_of(h.read(&h.a, &sender, &target).await);
    assert_eq!(page["items"][0]["text"], "hi");
    assert_eq!(page["thread"]["id"], json!(target));
    assert_eq!(page["thread"]["relation"], "linked_workspace");
    assert_eq!(page["thread"]["workspace"]["slug"], "fabrum");
    assert_eq!(page["thread"]["workspace"]["id"], json!(h.b));
    assert!(
        page["thread"]["session_file"].is_null(),
        "the path stays in the server"
    );
    // The runner of B read the file that the server named. The runner of A was not asked.
    assert_eq!(h.read_calls(), vec![(h.wid(&h.b), file)]);
    let call = h
        .runner
        .calls()
        .into_iter()
        .find_map(|c| match c {
            Call::ReadThreadFile {
                before,
                limit,
                status,
                ..
            } => Some((before, limit, status)),
            _ => None,
        })
        .unwrap();
    assert_eq!(call, (Some(7), Some(3), "idle".to_owned()));
    // The pi process of the target was not started.
    assert_eq!(h.starts(&target), starts);
}

#[tokio::test]
async fn a_thread_without_a_file_has_no_transcript_and_a_missing_file_too() {
    let h = H::new().await;
    h.link().await;
    let sender = h.session(&h.owner, &h.project_a).await;
    let target = h.session(&h.bob, &h.project_b).await;
    h.no_file(&target).await;
    let page = page_of(h.read(&h.a, &sender, &target).await);
    assert_eq!(page["no_transcript"], true);
    assert_eq!(page["total"], 0);
    assert!(h.read_calls().is_empty());
    // The server has a path, the runner has no file: the fake answers `not_found`.
    h.file(&target, "target").await;
    let page = page_of(h.read(&h.a, &sender, &target).await);
    assert_eq!(page["no_transcript"], true);
}

#[tokio::test]
async fn the_checks_of_a_read_run_in_order() {
    let h = H::new().await;
    let sender = h.session(&h.owner, &h.project_a).await;
    let target = h.session(&h.bob, &h.project_b).await;
    let own_other = h.session(&h.owner, &h.project_a).await;
    h.file(&target, "target").await;
    // No such thread.
    let missing = "018f6b2e-7c3c-7000-8000-0000000000aa";
    assert_eq!(
        error_of(h.read(&h.a, &sender, missing).await).0,
        "not_found"
    );
    // A thread of the same workspace needs no link (WI-151): it has no file here.
    h.no_file(&own_other).await;
    assert_eq!(
        page_of(h.read(&h.a, &sender, &own_other).await)["thread"]["relation"],
        "workspace"
    );
    // No link.
    let (code, message) = error_of(h.read(&h.a, &sender, &target).await);
    assert_eq!(code, "forbidden");
    assert!(message.contains("not linked"), "{message}");
    // A session of another workspace cannot ask for the runner of A.
    let link = h.link().await;
    assert_eq!(
        error_of(h.read(&h.b, &sender, &target).await).0,
        "not_found"
    );
    // An archived target.
    h.archive(&h.owner, &target).await;
    let (code, message) = error_of(h.read(&h.a, &sender, &target).await);
    assert_eq!(code, "conflict");
    assert!(message.contains("archived"), "{message}");
    assert!(h.read_calls().is_empty());
    // A removed link.
    let target2 = h.session(&h.bob, &h.project_b).await;
    h.file(&target2, "target2").await;
    let (st, _) = h
        .call(
            &h.owner,
            Method::DELETE,
            &format!("/workspaces/{}/links/{link}", h.a),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    assert_eq!(
        error_of(h.read(&h.a, &sender, &target2).await).0,
        "forbidden"
    );
    assert!(h.read_calls().is_empty());
}

#[tokio::test]
async fn an_archived_workspace_cannot_be_read_from_or_into() {
    let h = H::new().await;
    h.link().await;
    let sender = h.session(&h.owner, &h.project_a).await;
    let target = h.session(&h.bob, &h.project_b).await;
    h.file(&target, "target").await;
    let (st, _) = h
        .call(
            &h.owner,
            Method::PATCH,
            &format!("/workspaces/{}", h.b),
            Some(json!({"archived": true})),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(error_of(h.read(&h.a, &sender, &target).await).0, "conflict");
    let (hits, _) = found(h.search(&h.a, &sender, "x", None, None, None).await);
    assert!(hits.is_empty());
    // The archived workspace is not searched. An explicit name does not find it.
    assert!(h.search_calls().iter().all(|(ws, _)| *ws != h.wid(&h.b)));
    assert_eq!(
        error_of(
            h.search(&h.a, &sender, "x", Some("fabrum"), None, None)
                .await
        )
        .0,
        "not_found"
    );
}

#[tokio::test]
async fn the_user_of_the_asking_session_needs_the_view_right() {
    let h = H::new().await;
    h.link().await;
    let target = h.session(&h.bob, &h.project_b).await;
    h.file(&target, "target").await;
    // A session that ann made (no prompt yet): ann is no member of B.
    let sender = h.session(&h.ann, &h.project_a).await;
    let (code, message) = error_of(h.read(&h.a, &sender, &target).await);
    assert_eq!(code, "forbidden");
    assert_eq!(message, "user ann cannot view workspace Fabrum");
    assert!(h.read_calls().is_empty());
    // The last prompt decides: a session of the owner with a prompt of ann.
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
    assert_eq!(
        error_of(h.read(&h.a, &sender2, &target).await).0,
        "forbidden"
    );
    // A viewer of B can read (the right is View, not UseSessions).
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
    h.runner.set_thread_file_page(
        h.wid(&h.b),
        json!({"status": "idle", "total": 0, "items": []}),
    );
    let sender3 = h.session(&carol, &h.project_a).await;
    let page = page_of(h.read(&h.a, &sender3, &target).await);
    assert_eq!(page["thread"]["id"], json!(target));
}

#[tokio::test]
async fn a_running_target_shows_the_running_status() {
    let h = H::new().await;
    h.link().await;
    let sender = h.session(&h.owner, &h.project_a).await;
    let target = h.session(&h.bob, &h.project_b).await;
    h.file(&target, "target").await;
    h.db.update_session(
        &target,
        UpdateSession {
            status: Some(perry_server::db::SessionStatus::Running),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    h.runner.set_thread_file_page(
        h.wid(&h.b),
        json!({"status": "running", "total": 0, "items": []}),
    );
    let _ = page_of(h.read(&h.a, &sender, &target).await);
    let status = h
        .runner
        .calls()
        .into_iter()
        .find_map(|c| match c {
            Call::ReadThreadFile { status, .. } => Some(status),
            _ => None,
        })
        .unwrap();
    assert_eq!(status, "running");
}

#[tokio::test]
async fn an_old_runner_and_a_slow_runner_give_clear_errors_for_a_read() {
    let h = H::new().await;
    h.link().await;
    let sender = h.session(&h.owner, &h.project_a).await;
    let target = h.session(&h.bob, &h.project_b).await;
    h.file(&target, "target").await;
    h.runner.fail_thread_files(h.wid(&h.b), unsupported());
    let (code, message) = error_of(h.read(&h.a, &sender, &target).await);
    assert_eq!(code, "unsupported");
    assert!(
        message.contains("Fabrum") && message.contains("update"),
        "{message}"
    );
    // A slow runner.
    h.runner
        .fail_thread_files(h.wid(&h.b), RunnerError::Timeout);
    let (code, message) = error_of(h.read(&h.a, &sender, &target).await);
    assert_eq!(code, "unavailable");
    assert!(message.contains("Fabrum"), "{message}");
    let h2 = H::new().await;
    h2.link().await;
    let sender = h2.session(&h2.owner, &h2.project_a).await;
    let target = h2.session(&h2.bob, &h2.project_b).await;
    h2.file(&target, "target").await;
    h2.state.linked_read.set_timeout(Duration::from_millis(100));
    h2.runner
        .delay_thread_files(h2.wid(&h2.b), Duration::from_secs(30));
    let started = std::time::Instant::now();
    let (code, _) = error_of(h2.read(&h2.a, &sender, &target).await);
    assert_eq!(code, "unavailable");
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[tokio::test]
async fn one_session_can_read_and_search_thirty_times_in_a_minute() {
    let h = H::new().await;
    h.link().await;
    let sender = h.session(&h.owner, &h.project_a).await;
    let other = h.session(&h.owner, &h.project_a).await;
    let target = h.session(&h.bob, &h.project_b).await;
    h.file(&target, "target").await;
    h.runner.set_thread_file_page(
        h.wid(&h.b),
        json!({"status": "idle", "total": 0, "items": []}),
    );
    // A mix of reads and searches counts together. Failed checks do not count.
    for i in 0..30 {
        let answer = if i % 2 == 0 {
            h.read(&h.a, &sender, &target).await
        } else {
            h.search(&h.a, &sender, "x", None, None, None).await
        };
        assert!(
            !matches!(answer, RunnerResponse::Error { .. }),
            "call {i}: {answer:?}"
        );
    }
    let (code, message) = error_of(h.read(&h.a, &sender, &target).await);
    assert_eq!(code, "rate_limited");
    assert!(message.contains("30"), "{message}");
    assert_eq!(
        error_of(h.search(&h.a, &sender, "x", None, None, None).await).0,
        "rate_limited"
    );
    // The limit is for each asking session.
    assert!(!matches!(
        h.search(&h.a, &other, "x", None, None, None).await,
        RunnerResponse::Error { .. }
    ));
}

// ---- the search ----

#[tokio::test]
async fn a_search_joins_the_hits_of_both_workspaces_newest_first() {
    let h = H::new().await;
    h.link().await;
    let sender = h.session(&h.owner, &h.project_a).await;
    let own = h.session(&h.owner, &h.project_a).await;
    h.link_thread(&h.owner, &sender, &own).await;
    let theirs = h.session(&h.bob, &h.project_b).await;
    let sender_file = h.file(&sender, "sender").await;
    let own_file = h.file(&own, "own").await;
    let their_file = h.file(&theirs, "theirs").await;
    // A session without a file is not named.
    let no_file = h.session(&h.bob, &h.project_b).await;
    h.no_file(&no_file).await;
    h.runner.set_thread_file_hits(
        h.wid(&h.a),
        vec![hit(&own, 4, "2026-12-01T10:00:00Z", "own old")],
        false,
    );
    h.runner.set_thread_file_hits(
        h.wid(&h.b),
        vec![
            hit(&theirs, 2, "2026-12-03T10:00:00Z", "their new"),
            hit(&theirs, 1, "2026-12-02T10:00:00Z", "their mid"),
        ],
        false,
    );
    let (hits, notes) = found(h.search(&h.a, &sender, "word", None, None, None).await);
    assert!(notes.is_empty(), "{notes:?}");
    let snippets: Vec<&str> = hits
        .iter()
        .map(|x| x["snippet"].as_str().unwrap())
        .collect();
    assert_eq!(snippets, ["their new", "their mid", "own old"]);
    assert_eq!(hits[0]["workspace"]["slug"], "fabrum");
    assert_eq!(hits[0]["workspace"]["name"], "Fabrum");
    assert_eq!(hits[0]["thread"]["id"], json!(theirs));
    assert_eq!(hits[0]["thread"]["title"], "Work");
    assert_eq!(hits[0]["position"], 2);
    assert_eq!(hits[2]["workspace"]["slug"], "perry");
    // The request has the files from the database, for the runner of each workspace. The asking
    // session is not searched.
    let calls = h.search_calls();
    assert_eq!(calls.len(), 2);
    let a_files = &calls.iter().find(|(ws, _)| *ws == h.wid(&h.a)).unwrap().1;
    assert_eq!(a_files, &vec![own_file]);
    assert!(!a_files.contains(&sender_file));
    let b_files = &calls.iter().find(|(ws, _)| *ws == h.wid(&h.b)).unwrap().1;
    assert_eq!(b_files, &vec![their_file]);
    let _ = no_file;
    // The limit applies to the joined list.
    let (hits, _) = found(h.search(&h.a, &sender, "word", None, None, Some(2)).await);
    assert_eq!(hits.len(), 2);
    assert_eq!(hits[1]["snippet"], "their mid");
}

#[tokio::test]
async fn the_scope_is_all_workspaces_one_workspace_or_one_thread() {
    let h = H::new().await;
    h.link().await;
    let sender = h.session(&h.owner, &h.project_a).await;
    let own = h.session(&h.owner, &h.project_a).await;
    h.link_thread(&h.owner, &sender, &own).await;
    let theirs = h.session(&h.bob, &h.project_b).await;
    h.file(&own, "own").await;
    h.file(&theirs, "theirs").await;
    h.runner.set_thread_file_hits(
        h.wid(&h.a),
        vec![hit(&own, 0, "2026-12-01T10:00:00Z", "a")],
        false,
    );
    h.runner.set_thread_file_hits(
        h.wid(&h.b),
        vec![hit(&theirs, 0, "2026-12-02T10:00:00Z", "b")],
        false,
    );
    let only =
        |calls: Vec<(WorkspaceId, Vec<String>)>| calls.into_iter().map(|c| c.0).collect::<Vec<_>>();
    // "own", a slug, an id and a name.
    for (name, expected) in [
        ("own", vec![h.wid(&h.a)]),
        ("OWN", vec![h.wid(&h.a)]),
        ("perry", vec![h.wid(&h.a)]),
        ("fabrum", vec![h.wid(&h.b)]),
        ("Fabrum", vec![h.wid(&h.b)]),
        (h.b.as_str(), vec![h.wid(&h.b)]),
        (h.a.as_str(), vec![h.wid(&h.a)]),
    ] {
        let before = h.search_calls().len();
        let (hits, _) = found(h.search(&h.a, &sender, "x", Some(name), None, None).await);
        assert_eq!(hits.len(), 1, "{name}");
        let calls = h.search_calls();
        assert_eq!(only(calls[before..].to_vec()), expected, "{name}");
    }
    // A name that no workspace in scope has.
    assert_eq!(
        error_of(
            h.search(&h.a, &sender, "x", Some("nowhere"), None, None)
                .await
        )
        .0,
        "not_found"
    );
    // One thread, in a linked workspace and in the own one.
    let before = h.search_calls().len();
    let (hits, _) = found(
        h.search(&h.a, &sender, "x", None, Some(&theirs), None)
            .await,
    );
    assert_eq!(hits[0]["snippet"], "b");
    let calls = h.search_calls();
    assert_eq!(calls.len(), before + 1);
    assert_eq!(calls[before].0, h.wid(&h.b));
    assert_eq!(calls[before].1.len(), 1);
    let (hits, _) = found(h.search(&h.a, &sender, "x", None, Some(&own), None).await);
    assert_eq!(hits[0]["snippet"], "a");
    // The thread must be in the workspace that is named.
    assert_eq!(
        error_of(
            h.search(&h.a, &sender, "x", Some("own"), Some(&theirs), None)
                .await
        )
        .0,
        "invalid_request"
    );
    assert!(!matches!(
        h.search(&h.a, &sender, "x", Some("fabrum"), Some(&theirs), None)
            .await,
        RunnerResponse::Error { .. }
    ));
    // A thread that does not exist, or is not an id.
    assert_eq!(
        error_of(
            h.search(
                &h.a,
                &sender,
                "x",
                None,
                Some("018f6b2e-7c3c-7000-8000-0000000000aa"),
                None
            )
            .await
        )
        .0,
        "not_found"
    );
    assert_eq!(
        error_of(
            h.search(&h.a, &sender, "x", None, Some("nonsense"), None)
                .await
        )
        .0,
        "invalid_request"
    );
    // No parent.
    assert_eq!(
        error_of(
            h.search(&h.a, &sender, "x", None, Some("parent"), None)
                .await
        )
        .0,
        "forbidden"
    );
}

#[tokio::test]
async fn archived_sessions_and_unlinked_workspaces_are_not_searched() {
    let h = H::new().await;
    let sender = h.session(&h.owner, &h.project_a).await;
    let theirs = h.session(&h.bob, &h.project_b).await;
    let archived = h.session(&h.bob, &h.project_b).await;
    let their_file = h.file(&theirs, "theirs").await;
    h.file(&archived, "archived").await;
    h.archive(&h.owner, &archived).await;
    // No link: nothing of B is searched.
    let _ = found(h.search(&h.a, &sender, "x", None, None, None).await);
    assert!(h.search_calls().iter().all(|(ws, _)| *ws != h.wid(&h.b)));
    // A thread of an unlinked workspace cannot be named.
    assert_eq!(
        error_of(
            h.search(&h.a, &sender, "x", None, Some(&theirs), None)
                .await
        )
        .0,
        "forbidden"
    );
    h.link().await;
    let _ = found(h.search(&h.a, &sender, "x", None, None, None).await);
    let b_files = h
        .search_calls()
        .into_iter()
        .find(|(ws, _)| *ws == h.wid(&h.b))
        .unwrap()
        .1;
    assert_eq!(
        b_files,
        vec![their_file],
        "the archived session is not searched"
    );
    // An archived thread of the linked workspace cannot be named.
    assert_eq!(
        error_of(
            h.search(&h.a, &sender, "x", None, Some(&archived), None)
                .await
        )
        .0,
        "conflict"
    );
}

#[tokio::test]
async fn the_own_search_covers_all_sessions_that_are_not_archived() {
    let h = H::new().await;
    let sender = h.session(&h.owner, &h.project_a).await;
    let plain = h.session(&h.owner, &h.project_a).await;
    let linked = h.session(&h.owner, &h.project_a).await;
    let archived_plain = h.session(&h.owner, &h.project_a).await;
    h.file(&sender, "sender").await;
    let plain_file = h.file(&plain, "plain").await;
    let linked_file = h.file(&linked, "linked").await;
    let archived_file = h.file(&archived_plain, "archived-plain").await;
    h.link_thread(&h.owner, &sender, &linked).await;
    h.archive(&h.owner, &archived_plain).await;
    let _ = found(h.search(&h.a, &sender, "x", None, None, None).await);
    let calls = h.search_calls();
    assert_eq!(calls.len(), 1);
    let mut files = calls[0].1.clone();
    files.sort();
    let mut expected = vec![plain_file.clone(), linked_file];
    expected.sort();
    assert_eq!(
        files, expected,
        "a session with no relation is searched; the asking and the archived sessions are not"
    );
    // A named thread: any session of the workspace, an archived one too.
    for name in [&plain, &archived_plain, &sender] {
        let answer = h.search(&h.a, &sender, "x", None, Some(name), None).await;
        assert!(!matches!(answer, RunnerResponse::Error { .. }), "{name}");
    }
    assert!(
        h.search_calls()
            .iter()
            .any(|(_, f)| *f == vec![archived_file.clone()])
    );
}

#[tokio::test]
async fn an_unrelated_session_of_the_own_workspace_can_be_read_also_when_archived() {
    let h = H::new().await;
    let sender = h.session(&h.owner, &h.project_a).await;
    let plain = h.session(&h.owner, &h.project_a).await;
    let archived = h.session(&h.owner, &h.project_a).await;
    let plain_file = h.file(&plain, "plain").await;
    h.file(&archived, "archived").await;
    h.archive(&h.owner, &archived).await;
    h.runner.set_thread_file_page(
        h.wid(&h.a),
        json!({"status": "idle", "live": false, "total": 1,
            "items": [{"position": 0, "role": "user", "text": "hi"}], "next_before": null}),
    );
    let page = page_of(h.read(&h.a, &sender, &plain).await);
    assert_eq!(page["items"][0]["text"], "hi");
    assert_eq!(page["thread"]["relation"], "workspace");
    assert!(page["thread"]["workspace"]["id"] == json!(h.a));
    assert_eq!(h.read_calls()[0], (h.wid(&h.a), plain_file));
    let page = page_of(h.read(&h.a, &sender, &archived).await);
    assert_eq!(page["thread"]["archived"], true);
}

#[tokio::test]
async fn a_user_without_view_cannot_read_or_search_the_own_workspace() {
    let h = H::new().await;
    let target = h.session(&h.owner, &h.project_a).await;
    h.file(&target, "target").await;
    let sender = h.session(&h.ann, &h.project_a).await;
    h.file(&sender, "sender").await;
    assert!(!matches!(
        h.read(&h.a, &sender, &target).await,
        RunnerResponse::Error { .. }
    ));
    // The owner removes ann from the workspace.
    let (st, _) = h
        .call(
            &h.owner,
            Method::DELETE,
            &format!("/workspaces/{}/members/{}", h.a, h.ann),
            None,
        )
        .await;
    assert!(st.is_success(), "{st}");
    let before = h.read_calls().len();
    assert_eq!(
        error_of(h.read(&h.a, &sender, &target).await).0,
        "forbidden"
    );
    assert_eq!(h.read_calls().len(), before, "the runner was not asked");
    assert_eq!(
        error_of(
            h.search(&h.a, &sender, "x", None, Some(&target), None)
                .await
        )
        .0,
        "forbidden"
    );
    let (hits, notes) = found(h.search(&h.a, &sender, "x", None, None, None).await);
    assert!(hits.is_empty());
    assert_eq!(notes[0]["code"], "forbidden");
    assert!(h.search_calls().is_empty());
}

#[tokio::test]
async fn a_workspace_without_the_view_right_is_skipped_with_a_note() {
    let h = H::new().await;
    h.link().await;
    // A session that ann made: ann can view A, not B.
    let sender = h.session(&h.ann, &h.project_a).await;
    let own = h.session(&h.owner, &h.project_a).await;
    h.link_thread(&h.ann, &sender, &own).await;
    let theirs = h.session(&h.bob, &h.project_b).await;
    h.file(&own, "own").await;
    h.file(&theirs, "theirs").await;
    h.runner.set_thread_file_hits(
        h.wid(&h.a),
        vec![hit(&own, 0, "2026-12-01T10:00:00Z", "own hit")],
        false,
    );
    h.runner.set_thread_file_hits(
        h.wid(&h.b),
        vec![hit(&theirs, 0, "2026-12-02T10:00:00Z", "secret")],
        false,
    );
    let (hits, notes) = found(h.search(&h.a, &sender, "x", None, None, None).await);
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0]["snippet"], "own hit");
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0]["code"], "forbidden");
    assert_eq!(notes[0]["workspace"]["slug"], "fabrum");
    assert!(notes[0]["message"].as_str().unwrap().contains("ann"));
    // The runner of B was not asked.
    assert!(h.search_calls().iter().all(|(ws, _)| *ws != h.wid(&h.b)));
    // A thread of B cannot be named either.
    assert_eq!(
        error_of(
            h.search(&h.a, &sender, "x", None, Some(&theirs), None)
                .await
        )
        .0,
        "forbidden"
    );
}

#[tokio::test]
async fn a_slow_or_old_runner_gives_a_note_and_the_other_hits_stay() {
    let h = H::new().await;
    h.link().await;
    let sender = h.session(&h.owner, &h.project_a).await;
    let own = h.session(&h.owner, &h.project_a).await;
    h.link_thread(&h.owner, &sender, &own).await;
    let theirs = h.session(&h.bob, &h.project_b).await;
    h.file(&own, "own").await;
    h.file(&theirs, "theirs").await;
    h.runner.set_thread_file_hits(
        h.wid(&h.a),
        vec![hit(&own, 0, "2026-12-01T10:00:00Z", "own hit")],
        false,
    );
    // An old runner of B.
    h.runner.fail_thread_files(h.wid(&h.b), unsupported());
    let (hits, notes) = found(h.search(&h.a, &sender, "x", None, None, None).await);
    assert_eq!(hits.len(), 1);
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0]["code"], "unsupported");
    assert_eq!(notes[0]["workspace"]["slug"], "fabrum");
    assert!(
        notes[0]["message"]
            .as_str()
            .unwrap()
            .contains("must update")
    );
    // A runner that does not answer in time.
    let h = H::new().await;
    h.link().await;
    h.state.linked_read.set_timeout(Duration::from_millis(100));
    let sender = h.session(&h.owner, &h.project_a).await;
    let own = h.session(&h.owner, &h.project_a).await;
    h.link_thread(&h.owner, &sender, &own).await;
    let theirs = h.session(&h.bob, &h.project_b).await;
    h.file(&own, "own").await;
    h.file(&theirs, "theirs").await;
    h.runner.set_thread_file_hits(
        h.wid(&h.a),
        vec![hit(&own, 0, "2026-12-01T10:00:00Z", "own hit")],
        false,
    );
    h.runner
        .delay_thread_files(h.wid(&h.b), Duration::from_secs(30));
    let started = std::time::Instant::now();
    let (hits, notes) = found(h.search(&h.a, &sender, "x", None, None, None).await);
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "the search waited for the slow runner"
    );
    assert_eq!(hits.len(), 1);
    assert_eq!(notes[0]["code"], "timeout");
    // The runners are asked at the same time: two slow workspaces take one wait, not two.
    h.runner
        .delay_thread_files(h.wid(&h.a), Duration::from_secs(30));
    let started = std::time::Instant::now();
    let (hits, notes) = found(h.search(&h.a, &sender, "x", None, None, None).await);
    assert!(
        started.elapsed() < Duration::from_millis(1500),
        "{:?}",
        started.elapsed()
    );
    assert!(hits.is_empty());
    assert_eq!(notes.len(), 2);
}

#[tokio::test]
async fn an_early_stop_of_the_runner_is_a_note() {
    let h = H::new().await;
    h.link().await;
    let sender = h.session(&h.owner, &h.project_a).await;
    let theirs = h.session(&h.bob, &h.project_b).await;
    h.file(&theirs, "theirs").await;
    h.runner.set_thread_file_hits(
        h.wid(&h.b),
        vec![hit(&theirs, 0, "2026-12-02T10:00:00Z", "b")],
        true,
    );
    let (hits, notes) = found(
        h.search(&h.a, &sender, "x", Some("fabrum"), None, None)
            .await,
    );
    assert_eq!(hits.len(), 1);
    assert_eq!(notes[0]["code"], "incomplete");
    assert!(
        notes[0]["message"]
            .as_str()
            .unwrap()
            .contains("not complete")
    );
}

#[tokio::test]
async fn a_bad_query_is_refused() {
    let h = H::new().await;
    h.link().await;
    let sender = h.session(&h.owner, &h.project_a).await;
    assert_eq!(
        error_of(h.search(&h.a, &sender, "   ", None, None, None).await).0,
        "invalid_request"
    );
    let long = "a".repeat(501);
    assert_eq!(
        error_of(h.search(&h.a, &sender, &long, None, None, None).await).0,
        "invalid_request"
    );
    // The server uses the parser of the runner: an open quote fails, also when no file is searched
    // (the linked workspace has no session).
    let (code, message) = error_of(
        h.search(&h.a, &sender, "\"open", Some("fabrum"), None, None)
            .await,
    );
    assert_eq!(code, "invalid_request");
    assert!(message.contains("double quote"), "{message}");
    assert_eq!(
        error_of(h.search(&h.a, &sender, "\"\"", None, None, None).await).0,
        "invalid_request"
    );
    assert!(h.search_calls().is_empty());
    // A runner that refuses a query that the server accepts: the model sees the reason.
    let own = h.session(&h.owner, &h.project_a).await;
    h.file(&own, "own").await;
    h.link_thread(&h.owner, &sender, &own).await;
    h.runner.fail_thread_files(
        h.wid(&h.a),
        RunnerError::Rejected {
            code: "invalid_input".into(),
            message: "the runner does not like it".into(),
        },
    );
    let (code, message) = error_of(
        h.search(&h.a, &sender, "word", Some("own"), None, None)
            .await,
    );
    assert_eq!(code, "invalid_request");
    assert!(message.contains("does not like"), "{message}");
}

// ---- thread links across workspaces (WI-147) ----

impl H {
    /// The prompt of `who` for `session` with `links`. Returns the status and the body.
    async fn prompt_links(&self, who: &str, session: &str, links: Value) -> (StatusCode, Value) {
        self.call(
            who,
            Method::POST,
            &format!("/sessions/{session}/prompt"),
            Some(json!({"text": "see", "behavior": "prompt", "links": links})),
        )
        .await
    }

    /// The `perry_thread_links` value of the newest prompt command of a session.
    fn links_context(&self, session: &str) -> Option<Value> {
        self.runner
            .calls()
            .into_iter()
            .rev()
            .find_map(|c| match c {
                Call::Rpc {
                    session: s,
                    command,
                    ..
                } if s.to_string() == session && command["type"] == "prompt" => Some(command),
                _ => None,
            })
            .and_then(|c| c.get("perry_thread_links").cloned())
    }

    async fn links_view(&self, session: &str) -> Vec<Value> {
        let (st, v) = self
            .call(
                &self.owner,
                Method::GET,
                &format!("/sessions/{session}"),
                None,
            )
            .await;
        assert_eq!(st, StatusCode::OK, "{v}");
        v["links"].as_array().cloned().unwrap_or_default()
    }

    async fn archive_workspace(&self, ws: &str) {
        let (st, v) = self
            .call(
                &self.owner,
                Method::PATCH,
                &format!("/workspaces/{ws}"),
                Some(json!({"archived": true})),
            )
            .await;
        assert_eq!(st, StatusCode::OK, "{v}");
    }
}

fn page_for_read() -> Value {
    json!({"status": "idle", "live": false, "total": 1,
        "items": [{"position": 0, "role": "user", "text": "hi"}],
        "next_before": null, "no_transcript": false})
}

#[tokio::test]
async fn a_prompt_links_a_thread_of_a_linked_workspace_and_the_agent_reads_it() {
    let h = H::new().await;
    h.link().await;
    let sender = h.session(&h.owner, &h.project_a).await;
    let same = h.session(&h.owner, &h.project_a).await;
    let target = h.session(&h.bob, &h.project_b).await;
    h.file(&target, "target").await;
    h.runner.set_thread_file_page(h.wid(&h.b), page_for_read());
    let (st, v) = h
        .prompt_links(&h.owner, &sender, json!([target, same]))
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    // The context of the prompt names the workspace for the target in the other workspace only.
    let ctx = h.links_context(&sender).expect("the prompt carries links");
    let by_id = |id: &str| {
        ctx["links"]
            .as_array()
            .unwrap()
            .iter()
            .find(|l| l["id"] == id)
            .cloned()
            .unwrap()
    };
    assert_eq!(by_id(&target)["workspace_id"], json!(h.b));
    assert_eq!(by_id(&target)["workspace_name"], "Fabrum");
    assert!(by_id(&same).get("workspace_id").is_none());
    assert!(by_id(&same).get("workspace_name").is_none());
    // Session.links has the same fields.
    let view = h.links_view(&sender).await;
    let other = view.iter().find(|l| l["id"] == json!(target)).unwrap();
    assert_eq!(other["workspace_id"], json!(h.b));
    assert_eq!(other["workspace_name"], "Fabrum");
    let own = view.iter().find(|l| l["id"] == json!(same)).unwrap();
    assert!(own.get("workspace_id").is_none() && own.get("workspace_name").is_none());
    // The agent reads the target through the runner of the other workspace.
    let page = page_of(h.read(&h.a, &sender, &target).await);
    assert_eq!(page["items"][0]["text"], "hi");
    assert_eq!(page["thread"]["relation"], "linked_workspace");
    assert_eq!(page["thread"]["workspace"]["name"], "Fabrum");
}

#[tokio::test]
async fn the_other_routes_take_a_link_to_a_linked_workspace_too() {
    let h = H::new().await;
    h.link().await;
    let target = h.session(&h.bob, &h.project_b).await;
    // A new chat.
    let (st, v) = h
        .call(
            &h.owner,
            Method::POST,
            &format!("/workspaces/{}/sessions", h.a),
            Some(json!({"prompt": "see", "links": [target]})),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    let chat = v["id"].as_str().unwrap().to_owned();
    assert_eq!(
        h.links_context(&chat).unwrap()["links"][0]["workspace_name"],
        "Fabrum"
    );
    // A new session of a project.
    let (st, v) = h
        .call(
            &h.owner,
            Method::POST,
            &format!("/projects/{}/sessions", h.project_a),
            Some(json!({"mode": "checkout", "model": "m0", "prompt": "see", "links": [target]})),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    let session = v["id"].as_str().unwrap().to_owned();
    assert_eq!(h.links_view(&session).await[0]["workspace_id"], json!(h.b));
}

#[tokio::test]
async fn workspaces_without_a_link_refuse_the_thread_link_with_not_linked() {
    let h = H::new().await;
    let sender = h.session(&h.owner, &h.project_a).await;
    let target = h.session(&h.bob, &h.project_b).await;
    let (st, v) = h.prompt_links(&h.owner, &sender, json!([target])).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{v}");
    assert_eq!(v["code"], "not_linked");
    // The new chat and the new session refuse it in the same way, and create nothing.
    let (st, v) = h
        .call(
            &h.owner,
            Method::POST,
            &format!("/workspaces/{}/sessions", h.a),
            Some(json!({"prompt": "see", "links": [target]})),
        )
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{v}");
    assert_eq!(v["code"], "not_linked");
    let (st, v) = h
        .call(
            &h.owner,
            Method::POST,
            &format!("/projects/{}/sessions", h.project_a),
            Some(json!({"mode": "checkout", "model": "m0", "prompt": "see", "links": [target]})),
        )
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{v}");
    assert_eq!(v["code"], "not_linked");
    assert!(h.db.list_links(&sender).await.unwrap().is_empty());
}

#[tokio::test]
async fn the_view_right_in_the_other_workspace_comes_first() {
    let h = H::new().await;
    // No workspace link, and ann has no right in B: 404, not 400.
    let sender = h.session(&h.ann, &h.project_a).await;
    let target = h.session(&h.bob, &h.project_b).await;
    let (st, _) = h.prompt_links(&h.ann, &sender, json!([target])).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    // With the link, ann still has no right in B.
    h.link().await;
    let (st, _) = h.prompt_links(&h.ann, &sender, json!([target])).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    assert!(h.db.list_links(&sender).await.unwrap().is_empty());
}

#[tokio::test]
async fn a_removed_workspace_link_makes_the_target_unreadable_and_keeps_the_row() {
    let h = H::new().await;
    let link_id = h.link().await;
    let sender = h.session(&h.owner, &h.project_a).await;
    let target = h.session(&h.bob, &h.project_b).await;
    h.file(&target, "target").await;
    h.runner.set_thread_file_page(h.wid(&h.b), page_for_read());
    h.link_thread(&h.owner, &sender, &target).await;
    assert!(matches!(
        h.read(&h.a, &sender, &target).await,
        RunnerResponse::LinkedThreadPage { .. }
    ));
    let (st, v) = h
        .call(
            &h.owner,
            Method::DELETE,
            &format!("/workspaces/{}/links/{link_id}", h.a),
            None,
        )
        .await;
    assert!(st.is_success(), "{v}");
    assert_eq!(
        error_of(h.read(&h.a, &sender, &target).await).0,
        "forbidden"
    );
    // The row stays, and the view still shows it.
    assert_eq!(h.db.list_links(&sender).await.unwrap().len(), 1);
    assert_eq!(h.links_view(&sender).await.len(), 1);
    // A new link to the same target is refused now.
    let (st, v) = h.prompt_links(&h.owner, &sender, json!([target])).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{v}");
    assert_eq!(v["code"], "not_linked");
}

#[tokio::test]
async fn an_archived_workspace_refuses_new_links_and_stops_the_read() {
    let h = H::new().await;
    h.link().await;
    let sender = h.session(&h.owner, &h.project_a).await;
    let target = h.session(&h.bob, &h.project_b).await;
    h.file(&target, "target").await;
    h.runner.set_thread_file_page(h.wid(&h.b), page_for_read());
    let other = h.session(&h.bob, &h.project_b).await;
    h.link_thread(&h.owner, &sender, &target).await;
    h.archive_workspace(&h.b).await;
    // The row stays, the read fails and a new link is refused.
    assert_eq!(h.db.list_links(&sender).await.unwrap().len(), 1);
    assert_eq!(error_of(h.read(&h.a, &sender, &target).await).0, "conflict");
    let (st, v) = h.prompt_links(&h.owner, &sender, json!([other])).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{v}");
    assert_eq!(v["code"], "not_linked");
}

#[tokio::test]
async fn an_archived_target_can_be_linked_but_not_read() {
    let h = H::new().await;
    h.link().await;
    let sender = h.session(&h.owner, &h.project_a).await;
    let target = h.session(&h.bob, &h.project_b).await;
    h.file(&target, "target").await;
    h.archive(&h.owner, &target).await;
    h.link_thread(&h.owner, &sender, &target).await;
    assert_eq!(h.links_view(&sender).await[0]["archived"], true);
    assert_eq!(error_of(h.read(&h.a, &sender, &target).await).0, "conflict");
}

#[tokio::test]
async fn the_view_right_of_the_user_of_the_last_prompt_decides_the_read_of_a_link() {
    let h = H::new().await;
    h.link().await;
    let sender = h.session(&h.owner, &h.project_a).await;
    let target = h.session(&h.bob, &h.project_b).await;
    h.file(&target, "target").await;
    h.runner.set_thread_file_page(h.wid(&h.b), page_for_read());
    h.link_thread(&h.owner, &sender, &target).await;
    // A later prompt of ann, who has no right in B, makes the read fail.
    let (st, v) = h
        .call(
            &h.ann,
            Method::POST,
            &format!("/sessions/{sender}/prompt"),
            Some(json!({"text": "go", "behavior": "prompt"})),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(
        error_of(h.read(&h.a, &sender, &target).await).0,
        "forbidden"
    );
}

// ---- the files (WI-154) ----

/// A call of `read_workspace_files`: workspace, root, path, query and limit.
type FileCall = (WorkspaceId, String, String, Option<String>, Option<usize>);

struct Files<'a> {
    thread: Option<&'a str>,
    project: Option<&'a str>,
    workspace: Option<&'a str>,
    path: &'a str,
    query: Option<&'a str>,
    offset: Option<usize>,
}

impl<'a> Files<'a> {
    fn thread(thread: &'a str, path: &'a str) -> Self {
        Self {
            thread: Some(thread),
            project: None,
            workspace: None,
            path,
            query: None,
            offset: None,
        }
    }

    fn project(project: &'a str, path: &'a str) -> Self {
        Self {
            thread: None,
            project: Some(project),
            ..Self::thread("", path)
        }
    }
}

impl H {
    async fn files(&self, ws: &str, sender: &str, f: Files<'_>) -> RunnerResponse {
        self.state
            .handle(
                self.wid(ws),
                RunnerRequest::ReadWorkspaceFiles {
                    session_id: sender.parse().unwrap(),
                    thread: f.thread.map(str::to_owned),
                    project: f.project.map(str::to_owned),
                    workspace: f.workspace.map(str::to_owned),
                    path: f.path.to_owned(),
                    query: f.query.map(str::to_owned),
                    offset: f.offset,
                    limit: Some(7),
                },
            )
            .await
    }

    /// A session with a worktree.
    async fn worktree_session(&self, who: &str, project: &str) -> String {
        let (st, v) = self
            .call(
                who,
                Method::POST,
                &format!("/projects/{project}/sessions"),
                Some(json!({"mode": "worktree", "model": "m0", "title": "Tree"})),
            )
            .await;
        assert_eq!(st, StatusCode::CREATED, "{v}");
        v["id"].as_str().unwrap().to_owned()
    }

    async fn worktree_path(&self, session: &str) -> String {
        let row = self.db.get_session(session).await.unwrap().unwrap();
        self.db
            .get_worktree(row.worktree_id.as_deref().expect("a worktree"))
            .await
            .unwrap()
            .unwrap()
            .path
    }

    async fn project_path(&self, project: &str) -> String {
        self.db.get_project(project).await.unwrap().unwrap().path
    }

    fn file_calls(&self) -> Vec<FileCall> {
        self.runner
            .calls()
            .into_iter()
            .filter_map(|c| match c {
                Call::ReadWorkspaceFiles {
                    workspace,
                    root,
                    path,
                    query,
                    limit,
                    ..
                } => Some((workspace, root, path, query, limit)),
                _ => None,
            })
            .collect()
    }
}

fn files_of(response: RunnerResponse) -> Value {
    match response {
        RunnerResponse::WorkspaceFiles { result } => result,
        other => panic!("expected files, got {other:?}"),
    }
}

fn dir_result() -> Value {
    json!({"kind": "dir", "path": "", "entries": [{"name": "a.txt", "kind": "file", "size": 3}],
        "total_entries": 1, "truncated": false})
}

#[tokio::test]
async fn a_worktree_is_read_with_the_root_from_the_database() {
    let h = H::new().await;
    h.link().await;
    let sender = h.session(&h.owner, &h.project_a).await;
    let target = h.worktree_session(&h.bob, &h.project_b).await;
    let root = h.worktree_path(&target).await;
    h.runner.set_workspace_files(h.wid(&h.b), dir_result());
    let result = files_of(h.files(&h.a, &sender, Files::thread(&target, "src")).await);
    assert_eq!(result["kind"], "dir");
    assert_eq!(result["workspace"]["slug"], "fabrum");
    assert_eq!(result["own"], false);
    assert_eq!(result["source"]["kind"], "worktree");
    assert_eq!(result["source"]["thread"]["id"], json!(target));
    // The runner of B got the root of the database and the path of the model. The root is not
    // in the answer.
    assert_eq!(
        h.file_calls(),
        vec![(h.wid(&h.b), root.clone(), "src".to_owned(), None, Some(7))]
    );
    assert!(!result.to_string().contains(&root));
    // The own workspace goes through the runner of the own workspace.
    let own = h.worktree_session(&h.owner, &h.project_a).await;
    h.runner.set_workspace_files(h.wid(&h.a), dir_result());
    let result = files_of(h.files(&h.a, &sender, Files::thread(&own, "")).await);
    assert_eq!(result["own"], true);
    assert_eq!(h.file_calls()[1].0, h.wid(&h.a));
    // A search passes the query and the path.
    let mut search = Files::thread(&target, "");
    search.query = Some("\"two words\" x");
    h.runner
        .set_workspace_files(h.wid(&h.b), json!({"kind": "search", "hits": []}));
    files_of(h.files(&h.a, &sender, search).await);
    let calls = h.file_calls();
    assert_eq!(calls[2].3.as_deref(), Some("\"two words\" x"));
}

#[tokio::test]
async fn a_delegate_and_a_side_chat_read_the_worktree_of_the_parent() {
    let h = H::new().await;
    let sender = h.session(&h.owner, &h.project_a).await;
    let parent = h.worktree_session(&h.owner, &h.project_a).await;
    let root = h.worktree_path(&parent).await;
    let (st, side) = h
        .call(
            &h.owner,
            Method::POST,
            &format!("/sessions/{parent}/side-chats"),
            Some(json!({})),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "{side}");
    let side = side["id"].as_str().unwrap().to_owned();
    h.runner.set_workspace_files(h.wid(&h.a), dir_result());
    let result = files_of(h.files(&h.a, &sender, Files::thread(&side, "")).await);
    assert_eq!(result["source"]["thread"]["id"], json!(side));
    assert_eq!(result["source"]["worktree_of"], json!(parent));
    assert_eq!(h.file_calls()[0].1, root);
}

#[tokio::test]
async fn a_thread_without_a_worktree_gives_no_worktree() {
    let h = H::new().await;
    let sender = h.session(&h.owner, &h.project_a).await;
    // A session in the checkout has no worktree.
    let checkout = h.session(&h.owner, &h.project_a).await;
    let (code, message) = error_of(h.files(&h.a, &sender, Files::thread(&checkout, "")).await);
    assert_eq!(code, "conflict");
    assert!(message.starts_with("no_worktree"), "{message}");
    // A chat has no worktree.
    let (st, chat) = h
        .call(
            &h.owner,
            Method::POST,
            &format!("/workspaces/{}/sessions", h.a),
            Some(json!({"model": "m0"})),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "{chat}");
    let chat = chat["id"].as_str().unwrap().to_owned();
    let (code, message) = error_of(h.files(&h.a, &sender, Files::thread(&chat, "")).await);
    assert_eq!(code, "conflict");
    assert!(message.starts_with("no_worktree"), "{message}");
    assert!(h.file_calls().is_empty());
}

#[tokio::test]
async fn a_project_is_read_by_id_and_by_name() {
    let h = H::new().await;
    h.link().await;
    let sender = h.session(&h.owner, &h.project_a).await;
    h.runner.set_workspace_files(h.wid(&h.b), dir_result());
    h.runner.set_workspace_files(h.wid(&h.a), dir_result());
    let root_b = h.project_path(&h.project_b).await;
    // By id.
    let result = files_of(
        h.files(&h.a, &sender, Files::project(&h.project_b, "docs"))
            .await,
    );
    assert_eq!(result["source"]["kind"], "checkout");
    assert_eq!(result["source"]["project"]["id"], json!(h.project_b));
    assert_eq!(result["workspace"]["slug"], "fabrum");
    assert_eq!(h.file_calls()[0].1, root_b);
    // A name that both workspaces have is ambiguous.
    let (code, message) = error_of(h.files(&h.a, &sender, Files::project("project", "")).await);
    assert_eq!(code, "conflict");
    assert!(message.contains("2 projects"), "{message}");
    // The workspace picks one (a name, a slug or an id; no case).
    for name in ["Fabrum", "fabrum", &h.b, "FABRUM"] {
        let mut f = Files::project("PROJECT", "");
        f.workspace = Some(name);
        files_of(h.files(&h.a, &sender, f).await);
    }
    let mut f = Files::project("project", "");
    f.workspace = Some("own");
    files_of(h.files(&h.a, &sender, f).await);
    assert_eq!(h.file_calls().last().unwrap().0, h.wid(&h.a));
    // An id with the wrong workspace, and an unknown name.
    let mut f = Files::project(&h.project_b, "");
    f.workspace = Some("own");
    assert_eq!(
        error_of(h.files(&h.a, &sender, f).await).0,
        "invalid_request"
    );
    assert_eq!(
        error_of(h.files(&h.a, &sender, Files::project("nothing", "")).await).0,
        "not_found"
    );
}

#[tokio::test]
async fn the_checks_of_a_file_read_run_in_order() {
    let h = H::new().await;
    let sender = h.session(&h.owner, &h.project_a).await;
    let target = h.worktree_session(&h.bob, &h.project_b).await;
    h.runner.set_workspace_files(h.wid(&h.b), dir_result());
    // The parameters.
    let mut both = Files::thread(&target, "");
    both.project = Some(&h.project_b);
    assert_eq!(
        error_of(h.files(&h.a, &sender, both).await).0,
        "invalid_request"
    );
    let none = Files {
        thread: None,
        ..Files::thread("", "")
    };
    assert_eq!(
        error_of(h.files(&h.a, &sender, none).await).0,
        "invalid_request"
    );
    for bad in ["../x", "/etc/passwd", "a/../../b", "a\0b"] {
        let (code, _) = error_of(h.files(&h.a, &sender, Files::thread(&target, bad)).await);
        assert_eq!(code, "invalid_request", "{bad:?}");
    }
    for bad in ["", "\"open"] {
        let mut f = Files::thread(&target, "");
        f.query = Some(bad);
        assert_eq!(
            error_of(h.files(&h.a, &sender, f).await).0,
            "invalid_request"
        );
    }
    let mut f = Files::thread(&target, "");
    f.query = Some("x");
    f.offset = Some(3);
    assert_eq!(
        error_of(h.files(&h.a, &sender, f).await).0,
        "invalid_request"
    );
    // No link.
    let (code, message) = error_of(h.files(&h.a, &sender, Files::thread(&target, "")).await);
    assert_eq!(code, "forbidden");
    assert!(message.contains("not linked"), "{message}");
    let (code, _) = error_of(
        h.files(&h.a, &sender, Files::project(&h.project_b, ""))
            .await,
    );
    assert_eq!(code, "forbidden");
    // Not found.
    let missing = "018f6b2e-7c3c-7000-8000-0000000000aa";
    assert_eq!(
        error_of(h.files(&h.a, &sender, Files::thread(missing, "")).await).0,
        "not_found"
    );
    // An archived target.
    h.link().await;
    h.archive(&h.owner, &target).await;
    assert_eq!(
        error_of(h.files(&h.a, &sender, Files::thread(&target, "")).await).0,
        "conflict"
    );
    assert!(h.file_calls().is_empty());
}

#[tokio::test]
async fn a_user_without_view_cannot_read_files() {
    let h = H::new().await;
    h.link().await;
    let target = h.worktree_session(&h.bob, &h.project_b).await;
    h.runner.set_workspace_files(h.wid(&h.b), dir_result());
    // ann is no member of B.
    let sender = h.session(&h.ann, &h.project_a).await;
    let (code, message) = error_of(h.files(&h.a, &sender, Files::thread(&target, "")).await);
    assert_eq!(code, "forbidden");
    assert_eq!(message, "user ann cannot view workspace Fabrum");
    // The no_worktree answer does not come before the right: a checkout session of B.
    let checkout = h.session(&h.bob, &h.project_b).await;
    assert_eq!(
        error_of(h.files(&h.a, &sender, Files::thread(&checkout, "")).await).0,
        "forbidden"
    );
    let (code, _) = error_of(
        h.files(&h.a, &sender, Files::project(&h.project_b, ""))
            .await,
    );
    assert_eq!(code, "forbidden");
    let mut f = Files::project("project", "");
    f.workspace = Some("fabrum");
    assert_eq!(error_of(h.files(&h.a, &sender, f).await).0, "forbidden");
    assert!(h.file_calls().is_empty());
}

#[tokio::test]
async fn an_old_runner_and_a_slow_runner_give_clear_errors_for_files() {
    let h = H::new().await;
    h.link().await;
    let sender = h.session(&h.owner, &h.project_a).await;
    let target = h.worktree_session(&h.bob, &h.project_b).await;
    h.runner.fail_thread_files(h.wid(&h.b), unsupported());
    let (code, message) = error_of(h.files(&h.a, &sender, Files::thread(&target, "")).await);
    assert_eq!(code, "unsupported");
    assert!(
        message.contains("Fabrum") && message.contains("update"),
        "{message}"
    );
    // The runner refuses the path: a bad request. A missing file: not found.
    h.runner.fail_thread_files(
        h.wid(&h.b),
        RunnerError::Rejected {
            code: "invalid_input".into(),
            message: "the path leads outside the root".into(),
        },
    );
    let (code, message) = error_of(h.files(&h.a, &sender, Files::thread(&target, "link")).await);
    assert_eq!(code, "invalid_request");
    assert!(message.contains("outside"), "{message}");
    h.runner.fail_thread_files(
        h.wid(&h.b),
        RunnerError::Rejected {
            code: "not_found".into(),
            message: "no such file".into(),
        },
    );
    assert_eq!(
        error_of(h.files(&h.a, &sender, Files::thread(&target, "x")).await).0,
        "not_found"
    );
    // A slow runner.
    h.state.linked_read.set_timeout(Duration::from_millis(100));
    h.runner
        .fail_thread_files(h.wid(&h.b), RunnerError::Timeout);
    assert_eq!(
        error_of(h.files(&h.a, &sender, Files::thread(&target, "")).await).0,
        "unavailable"
    );
}

#[tokio::test]
async fn file_reads_share_the_rate_limit_with_transcript_reads() {
    let h = H::new().await;
    h.link().await;
    let sender = h.session(&h.owner, &h.project_a).await;
    let target = h.worktree_session(&h.bob, &h.project_b).await;
    h.file(&target, "target").await;
    h.runner.set_workspace_files(h.wid(&h.b), dir_result());
    h.runner.set_thread_file_page(
        h.wid(&h.b),
        json!({"status": "idle", "total": 0, "items": []}),
    );
    for i in 0..30 {
        let answer = if i % 2 == 0 {
            h.files(&h.a, &sender, Files::thread(&target, "")).await
        } else {
            h.read(&h.a, &sender, &target).await
        };
        assert!(
            !matches!(answer, RunnerResponse::Error { .. }),
            "call {i}: {answer:?}"
        );
    }
    let (code, _) = error_of(h.files(&h.a, &sender, Files::thread(&target, "")).await);
    assert_eq!(code, "rate_limited");
    assert_eq!(
        error_of(h.read(&h.a, &sender, &target).await).0,
        "rate_limited"
    );
}
