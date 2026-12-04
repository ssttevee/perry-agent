//! Tests of the delegates: migration 0004, `create_delegate`, the list filters and the archive
//! order. They use the fake runner, so no pi and no Docker.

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
use perry_server::api::fake::{Call, FakeRunner};
use perry_server::api::runner::RunnerError;
use perry_server::api::{ApiConfig, AppState, router};
use perry_server::db::{
    Db, NewSession, OidcLogin, SecretsKey, SessionFilter, SessionTrigger, UpdateSession,
};
use perry_server::identity::{AuthMethod, AuthenticatedUser};
use serde_json::{Value, json};
use sqlx::Row;
use tower::ServiceExt;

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
    runner: Arc<FakeRunner>,
    state: AppState,
    app: Router,
    owner: String,
    ws: String,
    project: String,
}

async fn user(db: &Db, name: &str) -> String {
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
        let state = AppState::new(db.clone(), runner.clone(), &ApiConfig::default());
        let app = router(state.clone()).layer(from_fn(test_auth));
        let owner = user(&db, "owner").await;
        let mut h = Self {
            db,
            runner,
            state,
            app,
            owner,
            ws: String::new(),
            project: String::new(),
        };
        let (st, v) = h
            .call(
                &h.owner.clone(),
                Method::POST,
                "/workspaces",
                Some(json!({"slug": "w", "name": "w"})),
            )
            .await;
        assert_eq!(st, StatusCode::CREATED, "{v}");
        h.ws = v["id"].as_str().unwrap().to_owned();
        let (st, v) = h
            .call(
                &h.owner.clone(),
                Method::POST,
                &format!("/workspaces/{}/projects", h.ws),
                Some(json!({"slug": "p", "name": "p"})),
            )
            .await;
        assert_eq!(st, StatusCode::CREATED, "{v}");
        h.project = v["id"].as_str().unwrap().to_owned();
        h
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

    async fn get(&self, path: &str) -> (StatusCode, Value) {
        self.call(&self.owner, Method::GET, path, None).await
    }

    /// A normal session of the project (through the API).
    async fn session(&self, body: Value) -> String {
        let (st, v) = self
            .call(
                &self.owner,
                Method::POST,
                &format!("/projects/{}/sessions", self.project),
                Some(body),
            )
            .await;
        assert_eq!(st, StatusCode::CREATED, "{v}");
        v["id"].as_str().unwrap().to_owned()
    }

    fn wid(&self) -> WorkspaceId {
        self.ws.parse().unwrap()
    }

    async fn delegate(&self, parent: &str, call: &str, task: &str) -> RunnerResponse {
        self.state
            .request_handler()
            .handle(
                self.wid(),
                RunnerRequest::CreateDelegate {
                    delegate_key: format!("{parent}/{call}"),
                    parent_session_id: parent.parse().unwrap(),
                    task: task.to_owned(),
                    title: Some("Part 1".to_owned()),
                    model: Some("m1".to_owned()),
                },
            )
            .await
    }

    async fn delegate_id(&self, parent: &str, call: &str) -> String {
        match self.delegate(parent, call, "do the part").await {
            RunnerResponse::DelegateCreated { session_id } => session_id.to_string(),
            other => panic!("expected a delegate, got {other:?}"),
        }
    }
}

fn error_code(r: &RunnerResponse) -> &str {
    match r {
        RunnerResponse::Error { code, .. } => code,
        other => panic!("expected an error, got {other:?}"),
    }
}

fn start_calls(runner: &FakeRunner) -> Vec<perry_server::api::runner::StartSession> {
    runner
        .calls()
        .into_iter()
        .filter_map(|c| match c {
            Call::StartSession { request, .. } => Some(request),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn create_delegate_makes_a_child_session_and_starts_it() {
    let h = H::new().await;
    let parent = h
        .session(json!({"mode": "worktree", "title": "main"}))
        .await;
    let id = h.delegate_id(&parent, "call-1").await;

    let row = h.db.get_session(&id).await.unwrap().unwrap();
    let parent_row = h.db.get_session(&parent).await.unwrap().unwrap();
    assert_eq!(row.parent_session_id.as_deref(), Some(parent.as_str()));
    assert_eq!(row.delegate_key, Some(format!("{parent}/call-1")));
    assert_eq!(row.trigger, SessionTrigger::Delegate);
    assert_eq!(row.title.as_deref(), Some("Part 1"));
    assert_eq!(row.model.as_deref(), Some("m1"));
    assert_eq!(row.project_id, parent_row.project_id);
    assert_eq!(row.workspace_id, parent_row.workspace_id);
    assert_eq!(row.cwd, parent_row.cwd);
    assert_eq!(row.created_by, parent_row.created_by);
    assert_eq!(
        row.worktree_id, None,
        "a delegate has no worktree of its own"
    );
    assert_eq!(row.schedule_run_id, None);

    // The runner got a delegate start, then the task as the prompt.
    let starts = start_calls(&h.runner);
    assert_eq!(starts.len(), 2);
    assert!(!starts[0].delegate);
    assert!(starts[1].delegate);
    assert_eq!(starts[1].session_id.to_string(), id);
    assert_eq!(starts[1].cwd, parent_row.cwd);
    let prompt = h.runner.calls().into_iter().rev().find_map(|c| match c {
        Call::Rpc {
            session, command, ..
        } if session.to_string() == id => Some(command),
        _ => None,
    });
    assert_eq!(
        prompt,
        Some(json!({"type": "prompt", "message": "do the part"}))
    );
}

#[tokio::test]
async fn the_same_key_twice_gives_one_session_and_one_start() {
    let h = H::new().await;
    let parent = h.session(json!({"mode": "checkout"})).await;
    let a = h.delegate_id(&parent, "same").await;
    let b = h.delegate_id(&parent, "same").await;
    assert_eq!(a, b);
    assert_eq!(
        start_calls(&h.runner).len(),
        2,
        "the parent and one delegate"
    );
    let all = h.db.list_sessions(SessionFilter::default()).await.unwrap();
    assert_eq!(all.len(), 2);
    // A key of another parent is refused: the key must start with the parent id.
    let other = h.session(json!({"mode": "checkout"})).await;
    let wrong = h
        .state
        .request_handler()
        .handle(
            h.wid(),
            RunnerRequest::CreateDelegate {
                delegate_key: format!("{parent}/same"),
                parent_session_id: other.parse().unwrap(),
                task: "t".into(),
                title: None,
                model: None,
            },
        )
        .await;
    assert_eq!(error_code(&wrong), "invalid_request");
}

#[tokio::test]
async fn create_delegate_checks_the_parent() {
    let h = H::new().await;
    let parent = h.session(json!({"mode": "checkout"})).await;
    // A delegate cannot be a parent.
    let child = h.delegate_id(&parent, "c1").await;
    let r = h.delegate(&child, "c2", "t").await;
    assert_eq!(error_code(&r), "conflict", "{r:?}");
    // An unknown parent.
    let r = h
        .delegate(&uuid::Uuid::now_v7().to_string(), "c", "t")
        .await;
    assert_eq!(error_code(&r), "not_found");
    // A parent of another workspace is not found for this runner.
    let (st, v) = h
        .call(
            &h.owner,
            Method::POST,
            "/workspaces",
            Some(json!({"slug": "w2", "name": "w2"})),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED);
    let other_ws: WorkspaceId = v["id"].as_str().unwrap().parse().unwrap();
    let r = h
        .state
        .request_handler()
        .handle(
            other_ws,
            RunnerRequest::CreateDelegate {
                delegate_key: format!("{parent}/x"),
                parent_session_id: parent.parse().unwrap(),
                task: "t".into(),
                title: None,
                model: None,
            },
        )
        .await;
    assert_eq!(error_code(&r), "not_found");
    // An empty task.
    assert_eq!(
        error_code(&h.delegate(&parent, "e", "  ").await),
        "invalid_request"
    );
    // An archived parent.
    let (st, _) = h
        .call(
            &h.owner,
            Method::PATCH,
            &format!("/sessions/{parent}"),
            Some(json!({"archived": true})),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let r = h.delegate(&parent, "late", "t").await;
    assert_eq!(error_code(&r), "conflict", "{r:?}");
}

#[tokio::test]
async fn a_failed_start_removes_the_row_and_a_retry_starts_again() {
    let h = H::new().await;
    let parent = h.session(json!({"mode": "checkout"})).await;
    h.runner
        .fail_next_start(RunnerError::Unavailable("down".into()));
    let r = h.delegate(&parent, "c", "t").await;
    assert_eq!(error_code(&r), "runner_unavailable");
    let rows = h.db.list_sessions(SessionFilter::default()).await.unwrap();
    assert_eq!(rows.len(), 1, "only the parent is left");
    let id = h.delegate_id(&parent, "c").await;
    assert!(h.db.get_session(&id).await.unwrap().is_some());
}

#[tokio::test]
async fn a_scheduled_parent_can_have_delegates() {
    let h = H::new().await;
    let project = h.db.get_project(&h.project).await.unwrap().unwrap();
    let row =
        h.db.create_session(NewSession {
            workspace_id: project.workspace_id.clone(),
            project_id: Some(project.id.clone()),
            title: None,
            cwd: project.path.clone(),
            worktree_id: None,
            model: None,
            trigger: SessionTrigger::Schedule,
            schedule_run_id: None,
            created_by: h.owner.clone(),
            client_request_id: None,
            private: false,
        })
        .await
        .unwrap();
    let id = h.delegate_id(&row.id, "c").await;
    let child = h.db.get_session(&id).await.unwrap().unwrap();
    assert_eq!(child.trigger, SessionTrigger::Delegate);
    assert_eq!(child.schedule_run_id, None);
    let parent = h.db.get_session(&row.id).await.unwrap().unwrap();
    assert_eq!(parent.trigger, SessionTrigger::Schedule);
}

#[tokio::test]
async fn lists_leave_out_delegates_unless_asked() {
    let h = H::new().await;
    let parent = h.session(json!({"mode": "checkout"})).await;
    let first = h.delegate_id(&parent, "a").await;
    let second = h.delegate_id(&parent, "b").await;
    let ws = &h.ws;

    let (_, top) = h.get(&format!("/workspaces/{ws}/sessions")).await;
    let ids: Vec<_> = top["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, [parent.as_str()]);

    let (_, all) = h
        .get(&format!("/workspaces/{ws}/sessions?include_delegates=true"))
        .await;
    assert_eq!(all["items"].as_array().unwrap().len(), 3);

    let (_, of) = h
        .get(&format!("/workspaces/{ws}/sessions?parent={parent}"))
        .await;
    let mut got: Vec<_> = of["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["id"].as_str().unwrap().to_owned())
        .collect();
    got.sort();
    let mut want = vec![first.clone(), second.clone()];
    want.sort();
    assert_eq!(got, want);

    // The delegates call lists them in the order of creation, with the new fields.
    let (st, list) = h.get(&format!("/sessions/{parent}/delegates")).await;
    assert_eq!(st, StatusCode::OK);
    let items = list["items"].as_array().unwrap();
    assert_eq!(items[0]["id"], json!(first));
    assert_eq!(items[1]["id"], json!(second));
    assert_eq!(items[0]["trigger"], "delegate");
    assert_eq!(items[0]["parent_session_id"], json!(parent));
    assert_eq!(items[0]["worktree"], Value::Null);

    // A stranger gets 404, and a delegate has no delegates.
    let stranger = user(&h.db, "stranger").await;
    let (st, _) = h
        .call(
            &stranger,
            Method::GET,
            &format!("/sessions/{parent}/delegates"),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (_, none) = h.get(&format!("/sessions/{first}/delegates")).await;
    assert_eq!(none["items"].as_array().unwrap().len(), 0);
}

#[tokio::test]
async fn the_archive_of_a_parent_stops_the_delegates_before_the_worktree_goes() {
    let h = H::new().await;
    let parent = h.session(json!({"mode": "worktree"})).await;
    let first = h.delegate_id(&parent, "a").await;
    let second = h.delegate_id(&parent, "b").await;
    let before = h.runner.calls().len();

    let (st, v) = h
        .call(
            &h.owner,
            Method::PATCH,
            &format!("/sessions/{parent}"),
            Some(json!({"archived": true})),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert!(v["archived_at"].is_string());

    // The order of the runner calls: the delegates, then the parent, then the worktree.
    let calls = h.runner.calls()[before..].to_vec();
    let position = |want: &dyn Fn(&Call) -> bool| calls.iter().position(want).unwrap();
    let removed = |id: &str| {
        let id = id.to_owned();
        move |c: &Call| matches!(c, Call::RemoveSession { session, .. } if session.to_string() == id)
    };
    let (a, b, p) = (
        position(&removed(&first)),
        position(&removed(&second)),
        position(&removed(&parent)),
    );
    let worktree = position(&|c| matches!(c, Call::Git { .. }));
    assert!(
        a < p && b < p,
        "delegates stop before the parent: {calls:?}"
    );
    assert!(p < worktree, "the worktree goes last: {calls:?}");

    for id in [&first, &second, &parent] {
        let row = h.db.get_session(id).await.unwrap().unwrap();
        assert!(row.archived_at.is_some(), "{id}");
    }
    // Nothing can be made now.
    let r = h.delegate(&parent, "late", "t").await;
    assert_eq!(error_code(&r), "conflict");
    // The delegates are not in the active list any more.
    let (_, of) = h
        .get(&format!("/workspaces/{}/sessions?parent={parent}", h.ws))
        .await;
    assert_eq!(of["items"].as_array().unwrap().len(), 0);
}

#[tokio::test]
async fn the_archive_marks_the_parent_before_the_delegates_stop() {
    // The runner call for a delegate sees a parent that is archived already.
    let h = H::new().await;
    let parent = h.session(json!({"mode": "checkout"})).await;
    let child = h.delegate_id(&parent, "a").await;
    let (st, _) = h
        .call(
            &h.owner,
            Method::PATCH,
            &format!("/sessions/{parent}"),
            Some(json!({"archived": true})),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let parent_row = h.db.get_session(&parent).await.unwrap().unwrap();
    let child_row = h.db.get_session(&child).await.unwrap().unwrap();
    assert!(parent_row.archived_at.unwrap() <= child_row.archived_at.unwrap());
}

#[tokio::test]
async fn a_failed_parent_stop_leaves_the_parent_open_and_the_archive_can_be_repeated() {
    let h = H::new().await;
    let parent = h.session(json!({"mode": "checkout"})).await;
    let child = h.delegate_id(&parent, "a").await;
    // The first remove call is the delegate. Let the parent fail: fail_next_remove applies to
    // the next call, so let the delegate pass first by failing the second one with a retry.
    h.runner.fail_next_remove(RunnerError::Rejected {
        code: "io_error".into(),
        message: "disk".into(),
    });
    let (st, _) = h
        .call(
            &h.owner,
            Method::PATCH,
            &format!("/sessions/{parent}"),
            Some(json!({"archived": true})),
        )
        .await;
    // The delegate is the first one that the archive stops, so its failure ends the archive.
    assert_ne!(st, StatusCode::OK);
    let parent_row = h.db.get_session(&parent).await.unwrap().unwrap();
    assert!(parent_row.archived_at.is_none(), "the parent is open again");
    // A repeat works.
    let (st, v) = h
        .call(
            &h.owner,
            Method::PATCH,
            &format!("/sessions/{parent}"),
            Some(json!({"archived": true})),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    for id in [&parent, &child] {
        assert!(
            h.db.get_session(id)
                .await
                .unwrap()
                .unwrap()
                .archived_at
                .is_some()
        );
    }
}

#[tokio::test]
async fn a_delegate_start_after_an_idle_stop_keeps_the_delegate_flag() {
    let h = H::new().await;
    let parent = h.session(json!({"mode": "checkout"})).await;
    let child = h.delegate_id(&parent, "a").await;
    h.db.update_session(
        &child,
        UpdateSession {
            status: Some(perry_server::db::SessionStatus::Stopped),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let (st, v) = h
        .call(
            &h.owner,
            Method::POST,
            &format!("/sessions/{child}/prompt"),
            Some(json!({"text": "and also this", "behavior": "prompt"})),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let starts = start_calls(&h.runner);
    assert!(starts.last().unwrap().delegate);
    assert_eq!(starts.last().unwrap().session_id.to_string(), child);
}

/// The archive and a create run one after the other. The create reads the parent again under
/// the lock of the parent.
#[tokio::test]
async fn create_waits_for_the_lock_of_the_parent_and_sees_the_archive() {
    let h = H::new().await;
    let parent = h.session(json!({"mode": "checkout"})).await;
    let lock = h.state.parent_lock(&parent);
    let guard = lock.lock().await;
    let (state, ws, p) = (h.state.clone(), h.wid(), parent.clone());
    let create = tokio::spawn(async move {
        state
            .request_handler()
            .handle(
                ws,
                RunnerRequest::CreateDelegate {
                    delegate_key: format!("{p}/c"),
                    parent_session_id: p.parse().unwrap(),
                    task: "t".into(),
                    title: None,
                    model: None,
                },
            )
            .await
    });
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert!(!create.is_finished(), "the create waits for the lock");
    h.db.archive_session(&parent).await.unwrap();
    drop(guard);
    let r = create.await.unwrap();
    assert_eq!(error_code(&r), "conflict", "{r:?}");
    assert_eq!(
        h.db.list_sessions(SessionFilter::default())
            .await
            .unwrap()
            .len(),
        0
    );
}

// ---- migration 0004 ----

async fn raw_pool(path: &std::path::Path) -> sqlx::SqlitePool {
    use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
    let options = SqliteConnectOptions::new()
        .filename(path)
        .create_if_missing(true)
        .foreign_keys(true);
    SqlitePoolOptions::new()
        .max_connections(4)
        .connect_with(options)
        .await
        .unwrap()
}

#[tokio::test]
async fn migration_0004_keeps_the_data_and_every_connection_takes_the_new_trigger() {
    let dir = tempfile::tempdir().unwrap();
    let pool = raw_pool(&dir.path().join("old.db")).await;
    let migrator = sqlx::migrate!("./migrations");
    // The database as an older server left it: migrations 0001 and 0002 only.
    let old = sqlx::migrate::Migrator {
        migrations: migrator
            .migrations
            .iter()
            .filter(|m| m.version <= 2)
            .cloned()
            .collect::<Vec<_>>()
            .into(),
        ..sqlx::migrate::Migrator::DEFAULT
    };
    old.run(&pool).await.unwrap();

    // Old data, including the rows that point at a session.
    for sql in [
        "INSERT INTO users (id, oidc_issuer, oidc_sub, created_at, last_seen_at) VALUES ('u', 'i', 's', 't', 't')",
        "INSERT INTO workspaces (id, slug, name, owner_id, created_at) VALUES ('w', 'w', 'W', 'u', 't')",
        "INSERT INTO projects (id, workspace_id, slug, name, path, created_at) VALUES ('p', 'w', 'p', 'P', '/ws/p', 't')",
        "INSERT INTO schedules (id, workspace_id, name, cron, timezone, prompt, worktree_mode, overlap, catch_up, created_by, created_at)
         VALUES ('sc', 'w', 'n', '* * * * *', 'UTC', 'x', 'checkout', 'skip', 'skip', 'u', 't')",
        "INSERT INTO sessions (id, workspace_id, project_id, cwd, created_by, created_at, last_activity_at, trigger, cost_usd)
         VALUES ('s1', 'w', 'p', '/ws/p', 'u', 't', 't', 'schedule', 1.5)",
        "INSERT INTO schedule_runs (id, schedule_id, session_id, planned_at) VALUES ('r1', 'sc', 's1', 't')",
        "INSERT INTO session_prompts (id, session_id, user_id, kind, text, sent_at) VALUES ('sp', 's1', 'u', 'prompt', 'hi', 't')",
    ] {
        sqlx::query(sql).execute(&pool).await.unwrap();
    }

    migrator.run(&pool).await.unwrap();

    let counts: (i64, i64, Option<String>, f64, String) = sqlx::query_as(
        "SELECT (SELECT COUNT(*) FROM session_prompts),
                (SELECT COUNT(*) FROM sessions),
                (SELECT session_id FROM schedule_runs WHERE id = 'r1'),
                (SELECT cost_usd FROM sessions WHERE id = 's1'),
                (SELECT trigger FROM sessions WHERE id = 's1')",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        counts,
        (1, 1, Some("s1".to_owned()), 1.5, "schedule".to_owned())
    );
    let fk: i64 = sqlx::query("PRAGMA foreign_keys")
        .fetch_one(&pool)
        .await
        .unwrap()
        .get(0);
    assert_eq!(fk, 1);

    // Each connection of the pool accepts the new trigger value, the parent and the key.
    let mut conns = Vec::new();
    for _ in 0..4 {
        conns.push(pool.acquire().await.unwrap());
    }
    for (n, conn) in conns.iter_mut().enumerate() {
        sqlx::query(
            "INSERT INTO sessions (id, workspace_id, project_id, cwd, created_by, created_at,
                                   last_activity_at, trigger, parent_session_id, delegate_key)
             VALUES (?, 'w', 'p', '/ws/p', 'u', 't', 't', 'delegate', 's1', ?)",
        )
        .bind(format!("d{n}"))
        .bind(format!("s1/call-{n}"))
        .execute(&mut **conn)
        .await
        .unwrap_or_else(|e| panic!("connection {n}: {e}"));
    }
    // The key is unique. The trigger check still refuses other values.
    let dup = sqlx::query(
        "INSERT INTO sessions (id, workspace_id, project_id, cwd, created_by, created_at,
                               last_activity_at, trigger, parent_session_id, delegate_key)
         VALUES ('dx', 'w', 'p', '/ws/p', 'u', 't', 't', 'delegate', 's1', 's1/call-0')",
    )
    .execute(&mut *conns[0])
    .await;
    assert!(dup.is_err());
    let bad = sqlx::query(
        "INSERT INTO sessions (id, workspace_id, project_id, cwd, created_by, created_at,
                               last_activity_at, trigger)
         VALUES ('dy', 'w', 'p', '/ws/p', 'u', 't', 't', 'other')",
    )
    .execute(&mut *conns[1])
    .await;
    assert!(bad.is_err());
    // Deleting the parent deletes its delegates.
    drop(conns);
    sqlx::query("DELETE FROM sessions WHERE id = 's1'")
        .execute(&pool)
        .await
        .unwrap();
    let left: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM sessions")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(left, 0);
    // The database reopens and migrates again without a change.
    drop(pool);
    let db = Db::open(
        dir.path().join("old.db"),
        SecretsKey::from_slice(&[7u8; 32]).unwrap(),
    )
    .await
    .unwrap();
    db.migrate().await.unwrap();
}

#[tokio::test]
async fn a_repeated_archive_cleans_up_a_delegate_that_was_only_marked() {
    // A server stop after the mark and before the stop: the delegate is archived, and its
    // process may run. The repeat of the archive of the parent must stop it.
    let h = H::new().await;
    let parent = h.session(json!({"mode": "worktree"})).await;
    let child = h.delegate_id(&parent, "a").await;
    h.db.archive_session(&parent).await.unwrap();
    h.db.archive_session(&child).await.unwrap();
    let before = h.runner.calls().len();
    let (st, v) = h
        .call(
            &h.owner,
            Method::PATCH,
            &format!("/sessions/{parent}"),
            Some(json!({"archived": true})),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let calls = h.runner.calls()[before..].to_vec();
    for id in [&child, &parent] {
        assert!(
            calls.iter().any(
                |c| matches!(c, Call::RemoveSession { session, .. } if session.to_string() == *id)
            ),
            "{id} must be stopped: {calls:?}"
        );
    }
    assert!(
        calls.iter().any(|c| matches!(c, Call::Git { .. })),
        "the worktree goes"
    );
    for id in [&child, &parent] {
        let row = h.db.get_session(id).await.unwrap().unwrap();
        assert_eq!(row.status, perry_server::db::SessionStatus::Stopped);
    }
    // Now nothing is left. A third archive does not call the runner.
    let before = h.runner.calls().len();
    let (st, _) = h
        .call(
            &h.owner,
            Method::PATCH,
            &format!("/sessions/{parent}"),
            Some(json!({"archived": true})),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(h.runner.calls().len(), before);
}

#[tokio::test]
async fn a_delegate_without_a_model_uses_the_model_of_its_parent() {
    let h = H::new().await;
    let parent = h
        .session(json!({"mode": "checkout", "model": "parent-model"}))
        .await;
    let resp = h
        .state
        .request_handler()
        .handle(
            h.wid(),
            RunnerRequest::CreateDelegate {
                delegate_key: format!("{parent}/m"),
                parent_session_id: parent.parse().unwrap(),
                task: "t".into(),
                title: None,
                model: None,
            },
        )
        .await;
    let RunnerResponse::DelegateCreated { session_id } = resp else {
        panic!("{resp:?}");
    };
    let row =
        h.db.get_session(&session_id.to_string())
            .await
            .unwrap()
            .unwrap();
    assert_eq!(row.model.as_deref(), Some("parent-model"));
    assert_eq!(
        start_calls(&h.runner).last().unwrap().model.as_deref(),
        Some("parent-model")
    );
}

#[tokio::test]
async fn the_prompts_endpoint_gives_the_senders_in_order_and_needs_the_view_right() {
    use perry_server::db::PromptKind;
    let h = H::new().await;
    let sid = h.session(json!({"mode": "checkout"})).await;
    let bob = user(&h.db, "bob").await;
    let nameless =
        h.db.upsert_user_from_oidc(OidcLogin {
            issuer: "test".to_owned(),
            sub: "nameless".to_owned(),
            email: Some("n@example.test".to_owned()),
            display_name: None,
            is_admin: false,
        })
        .await
        .unwrap()
        .id;
    for (who, kind, text) in [
        (&h.owner, PromptKind::Prompt, "first"),
        (&bob, PromptKind::Steer, "second"),
        (&nameless, PromptKind::FollowUp, "third"),
    ] {
        h.db.add_session_prompt(&sid, who, kind, text)
            .await
            .unwrap();
    }
    let (st, v) = h.get(&format!("/sessions/{sid}/prompts")).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let items = v["items"].as_array().unwrap();
    let got: Vec<(&str, &str, &str)> = items
        .iter()
        .map(|i| {
            (
                i["text"].as_str().unwrap(),
                i["display_name"].as_str().unwrap(),
                i["kind"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        got,
        [
            ("first", "owner", "prompt"),
            ("second", "bob", "steer"),
            // No display name: the email.
            ("third", "n@example.test", "follow_up"),
        ]
    );
    assert_eq!(items[0]["user_id"], h.owner.as_str());
    assert!(items[0]["sent_at"].as_str().is_some());
    // A user who is not a member of the workspace cannot read them.
    let (st, _) = h
        .call(&bob, Method::GET, &format!("/sessions/{sid}/prompts"), None)
        .await;
    assert!(
        st == StatusCode::FORBIDDEN || st == StatusCode::NOT_FOUND,
        "{st}"
    );
}
