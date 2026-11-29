//! Tests of the pi parity endpoints (WI-060): rights, the pi commands that the API sends,
//! the stats memory, the export download and the error mapping. They use the fake runner.

use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::extract::Request;
use axum::http::{Method, StatusCode};
use axum::middleware::{Next, from_fn};
use axum::response::Response;
use http_body_util::BodyExt;
use perry_protocol::{SessionId, WorkspaceId};
use perry_server::api::fake::{Call, FakeRunner};
use perry_server::api::runner::{RunnerError, RunnerEvent};
use perry_server::api::{ApiConfig, AppState, router};
use perry_server::db::{Db, OidcLogin, SecretsKey};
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
        req.extensions_mut().insert(AuthenticatedUser {
            user_id,
            is_admin: false,
            method: AuthMethod::Dev,
        });
    }
    next.run(req).await
}

struct H {
    runner: Arc<FakeRunner>,
    app: Router,
    owner: String,
    editor: String,
    viewer: String,
    stranger: String,
    ws: String,
    project: String,
    /// A chat session of the editor.
    session: String,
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

struct Reply {
    status: StatusCode,
    headers: axum::http::HeaderMap,
    body: Vec<u8>,
}

impl Reply {
    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or(Value::Null)
    }
}

impl H {
    async fn new() -> Self {
        let db = Db::open_memory(SecretsKey::from_slice(&[7u8; 32]).unwrap())
            .await
            .unwrap();
        db.migrate().await.unwrap();
        let runner = Arc::new(FakeRunner::new());
        let state = AppState::new(db.clone(), runner.clone(), &ApiConfig::default());
        let app = router(state).layer(from_fn(test_auth));
        let owner = user(&db, "owner").await;
        let editor = user(&db, "editor").await;
        let viewer = user(&db, "viewer").await;
        let stranger = user(&db, "stranger").await;
        let mut h = Self {
            runner,
            app,
            owner: owner.clone(),
            editor: editor.clone(),
            viewer: viewer.clone(),
            stranger,
            ws: String::new(),
            project: String::new(),
            session: String::new(),
        };
        let (st, v) = h
            .post(&owner, "/workspaces", json!({"slug": "w", "name": "w"}))
            .await;
        assert_eq!(st, StatusCode::CREATED, "{v}");
        h.ws = v["id"].as_str().unwrap().to_owned();
        for (who, role) in [(&editor, "editor"), (&viewer, "viewer")] {
            let (st, v) = h
                .post(
                    &owner,
                    &format!("/workspaces/{}/members", h.ws),
                    json!({"user_id": who, "role": role}),
                )
                .await;
            assert_eq!(st, StatusCode::CREATED, "{v}");
        }
        let (st, v) = h
            .post(
                &owner,
                &format!("/workspaces/{}/projects", h.ws),
                json!({"slug": "p", "name": "p"}),
            )
            .await;
        assert_eq!(st, StatusCode::CREATED, "{v}");
        h.project = v["id"].as_str().unwrap().to_owned();
        let (st, v) = h
            .post(
                &editor,
                &format!("/workspaces/{}/sessions", h.ws),
                json!({"title": "Notes", "model": "m1", "prompt": "hi"}),
            )
            .await;
        assert_eq!(st, StatusCode::CREATED, "{v}");
        h.session = v["id"].as_str().unwrap().to_owned();
        h
    }

    async fn raw(
        &self,
        who: Option<&str>,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> Reply {
        let mut req = Request::builder()
            .method(method)
            .uri(format!("/api/v1{path}"));
        if let Some(who) = who {
            req = req.header("x-test-user", who);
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
        let headers = resp.headers().clone();
        let body = resp
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec();
        Reply {
            status,
            headers,
            body,
        }
    }

    async fn post(&self, who: &str, path: &str, body: Value) -> (StatusCode, Value) {
        let r = self.raw(Some(who), Method::POST, path, Some(body)).await;
        (r.status, r.json())
    }

    async fn get(&self, who: &str, path: &str) -> (StatusCode, Value) {
        let r = self.raw(Some(who), Method::GET, path, None).await;
        (r.status, r.json())
    }

    fn s(&self, tail: &str) -> String {
        format!("/sessions/{}{tail}", self.session)
    }

    /// The pi commands that the API sent after the session start, by type.
    fn commands(&self, kind: &str) -> Vec<Value> {
        self.runner
            .calls()
            .into_iter()
            .filter_map(|c| match c {
                Call::Rpc { command, .. } if command["type"] == kind => Some(command),
                _ => None,
            })
            .collect()
    }

    async fn archive(&self) {
        let r = self
            .raw(
                Some(&self.owner),
                Method::PATCH,
                &self.s(""),
                Some(json!({"archived": true})),
            )
            .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.json());
    }
}

/// The mutating endpoints with their bodies.
fn mutations() -> Vec<(&'static str, Value)> {
    vec![
        ("/compact", json!({})),
        ("/bash", json!({"command": "ls"})),
        ("/bash/abort", json!({})),
        ("/queue/clear", json!({})),
        ("/retry/abort", json!({})),
        ("/export", json!({})),
        ("/reload", json!({})),
    ]
}

#[tokio::test]
async fn mutations_need_the_use_sessions_right() {
    let h = H::new().await;
    for (tail, body) in mutations() {
        let (st, _) = h.post(&h.viewer, &h.s(tail), body.clone()).await;
        assert_eq!(st, StatusCode::FORBIDDEN, "viewer {tail}");
        let (st, _) = h.post(&h.stranger, &h.s(tail), body.clone()).await;
        assert_eq!(st, StatusCode::NOT_FOUND, "stranger {tail}");
        let r = h
            .raw(None, Method::POST, &h.s(tail), Some(body.clone()))
            .await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED, "anonymous {tail}");
        let (st, v) = h.post(&h.editor, &h.s(tail), body).await;
        assert_eq!(st, StatusCode::OK, "editor {tail}: {v}");
    }
}

#[tokio::test]
async fn mutations_are_refused_for_an_archived_session() {
    let h = H::new().await;
    h.archive().await;
    for (tail, body) in mutations() {
        let (st, _) = h.post(&h.editor, &h.s(tail), body).await;
        assert_eq!(st, StatusCode::CONFLICT, "{tail}");
    }
}

#[tokio::test]
async fn reads_need_the_view_right() {
    let h = H::new().await;
    for tail in ["/stats", "/export.html"] {
        let r = h
            .raw(Some(&h.stranger), Method::GET, &h.s(tail), None)
            .await;
        assert_eq!(r.status, StatusCode::NOT_FOUND, "stranger {tail}");
        let r = h.raw(None, Method::GET, &h.s(tail), None).await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED, "anonymous {tail}");
    }
    let (st, v) = h.get(&h.viewer, &h.s("/stats")).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let path = format!("/workspaces/{}/commands", h.ws);
    let (st, _) = h.get(&h.stranger, &path).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, v) = h.get(&h.viewer, &path).await;
    assert_eq!(st, StatusCode::OK, "{v}");
}

#[tokio::test]
async fn commands_use_the_project_path_or_the_workspace_root() {
    let h = H::new().await;
    let path = format!("/workspaces/{}/commands", h.ws);
    let (_, v) = h.get(&h.viewer, &path).await;
    assert_eq!(
        v,
        json!({"items": [{"name": "review", "description": "Review the diff", "source": "prompt"}]})
    );
    let (st, _) = h
        .get(&h.viewer, &format!("{path}?project={}", h.project))
        .await;
    assert_eq!(st, StatusCode::OK);
    let cwds: Vec<_> = h
        .runner
        .calls()
        .into_iter()
        .filter_map(|c| match c {
            Call::Commands { cwd, .. } => Some(cwd),
            _ => None,
        })
        .collect();
    assert_eq!(cwds.len(), 2);
    assert_eq!(cwds[0], "/ws");
    assert!(cwds[1].starts_with("/ws/projects/"), "{cwds:?}");
    // A project that does not exist, or that is not in this workspace, is a 404.
    let missing = "018f6b2e-7c3a-7b1e-8a4d-0000000000ff";
    let (st, _) = h.get(&h.viewer, &format!("{path}?project={missing}")).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = h.get(&h.viewer, &format!("{path}?project=nope")).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn compact_sends_the_instructions() {
    let h = H::new().await;
    h.runner.set_rpc_reply(
        "compact",
        json!({"type": "response", "success": true,
            "data": {"summary": "short", "tokensBefore": 900}}),
    );
    let (st, v) = h
        .post(
            &h.editor,
            &h.s("/compact"),
            json!({"instructions": "keep code"}),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v, json!({"summary": "short", "tokens_before": 900}));
    assert_eq!(
        h.commands("compact"),
        [json!({"type": "compact", "customInstructions": "keep code"})]
    );
    h.post(&h.editor, &h.s("/compact"), json!({"instructions": "  "}))
        .await;
    assert_eq!(h.commands("compact")[1], json!({"type": "compact"}));
}

#[tokio::test]
async fn a_pi_refusal_is_a_conflict() {
    let h = H::new().await;
    h.runner.set_rpc_reply(
        "compact",
        json!({"type": "response", "success": false, "error": "Nothing to compact"}),
    );
    let (st, v) = h.post(&h.editor, &h.s("/compact"), json!({})).await;
    assert_eq!(st, StatusCode::CONFLICT, "{v}");
    assert_eq!(v["code"], "agent_rejected");
}

#[tokio::test]
async fn bash_sends_the_command_and_checks_the_input() {
    let h = H::new().await;
    h.runner.set_rpc_reply(
        "bash",
        json!({"type": "response", "success": true,
            "data": {"output": "a\n", "exitCode": 2, "cancelled": false, "truncated": true}}),
    );
    let (st, v) = h
        .post(
            &h.editor,
            &h.s("/bash"),
            json!({"command": "ls", "exclude_from_context": true}),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(
        v,
        json!({"output": "a\n", "exit_code": 2, "cancelled": false, "truncated": true})
    );
    assert_eq!(
        h.commands("bash"),
        [json!({"type": "bash", "command": "ls", "excludeFromContext": true})]
    );
    let (st, _) = h
        .post(&h.editor, &h.s("/bash"), json!({"command": "  "}))
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let long = "x".repeat(64 * 1024 + 1);
    let (st, _) = h
        .post(&h.editor, &h.s("/bash"), json!({"command": long}))
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(h.commands("bash").len(), 1, "bad input does not reach pi");
    let (st, _) = h.post(&h.editor, &h.s("/bash/abort"), json!({})).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(h.commands("abort_bash").len(), 1);
}

#[tokio::test]
async fn queue_clear_returns_the_texts() {
    let h = H::new().await;
    h.runner.set_rpc_reply(
        "clear_queue",
        json!({"type": "response", "success": true,
            "data": {"steering": ["a"], "followUp": ["b", "c"]}}),
    );
    let (st, v) = h.post(&h.editor, &h.s("/queue/clear"), json!({})).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v, json!({"steering": ["a"], "follow_up": ["b", "c"]}));
    let (st, _) = h.post(&h.editor, &h.s("/retry/abort"), json!({})).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(h.commands("abort_retry").len(), 1);
}

#[tokio::test]
async fn forbidden_pi_commands_are_never_sent() {
    let h = H::new().await;
    for (tail, body) in mutations() {
        h.post(&h.editor, &h.s(tail), body).await;
    }
    for kind in [
        "set_steering_mode",
        "set_follow_up_mode",
        "set_auto_compaction",
        "set_auto_retry",
    ] {
        assert!(h.commands(kind).is_empty(), "{kind}");
    }
}

fn ids(h: &H) -> (WorkspaceId, SessionId) {
    (h.ws.parse().unwrap(), h.session.parse().unwrap())
}

#[tokio::test]
async fn stats_keep_the_last_event() {
    let h = H::new().await;
    let (st, v) = h.get(&h.viewer, &h.s("/stats")).await;
    assert_eq!((st, v), (StatusCode::OK, json!({})));
    let (workspace_id, session_id) = ids(&h);
    let stats_event = |total: u64, percent: Option<f64>| {
        let mut event = json!({"type": "stats",
            "tokens": {"input": 1, "output": 2, "cache_read": 0, "cache_write": 0, "total": total},
            "cost": 0.25, "context_window": 1000, "user_messages": 1, "assistant_messages": 1,
            "tool_calls": 0, "total_messages": 2});
        if let Some(p) = percent {
            event["context_percent"] = json!(p);
        }
        event
    };
    for (seq, event) in [(1, stats_event(3, Some(1.5))), (2, stats_event(9, None))] {
        h.runner.emit(RunnerEvent::SessionEvent {
            epoch: None,
            workspace_id,
            session_id,
            seq,
            event,
        });
    }
    // The event task runs in the background.
    for _ in 0..50 {
        let (_, v) = h.get(&h.viewer, &h.s("/stats")).await;
        if v["stats"]["tokens"]["total"] == 9 {
            assert!(v["stats"].get("context_percent").is_none(), "{v}");
            assert_eq!(v["stats"]["cost"], 0.25);
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    panic!("the stats event did not arrive");
}

#[tokio::test]
async fn other_events_do_not_change_the_stats() {
    let h = H::new().await;
    let (workspace_id, session_id) = ids(&h);
    h.runner.emit(RunnerEvent::SessionEvent {
        epoch: None,
        workspace_id,
        session_id,
        seq: 1,
        event: json!({"type": "agent_settled", "tokens": 5}),
    });
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    let (_, v) = h.get(&h.viewer, &h.s("/stats")).await;
    assert_eq!(v, json!({}));
}

#[tokio::test]
async fn export_asks_pi_for_a_file_in_the_workspace() {
    let h = H::new().await;
    let (st, v) = h.post(&h.editor, &h.s("/export"), json!({})).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let expected = format!("/ws/.perry/exports/{}.html", h.session);
    assert_eq!(v, json!({"path": expected}));
    assert_eq!(
        h.commands("export_html"),
        [json!({"type": "export_html", "outputPath": expected})]
    );
}

#[tokio::test]
async fn export_download_is_an_attachment() {
    let h = H::new().await;
    let r = h
        .raw(Some(&h.viewer), Method::GET, &h.s("/export.html"), None)
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "no export yet");
    h.runner.set_export("<html>hello</html>");
    let r = h
        .raw(Some(&h.viewer), Method::GET, &h.s("/export.html"), None)
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.body, b"<html>hello</html>");
    let header = |name: &str| r.headers.get(name).unwrap().to_str().unwrap().to_owned();
    assert_eq!(header("content-type"), "text/html; charset=utf-8");
    assert!(header("content-disposition").starts_with("attachment;"));
    assert_eq!(header("content-security-policy"), "sandbox");
    assert_eq!(header("x-content-type-options"), "nosniff");
}

#[tokio::test]
async fn export_errors_are_mapped() {
    let h = H::new().await;
    h.runner.fail_next_export(RunnerError::Rejected {
        code: "too_large".to_owned(),
        message: "big".to_owned(),
    });
    let r = h
        .raw(Some(&h.viewer), Method::GET, &h.s("/export.html"), None)
        .await;
    assert_eq!(r.status, StatusCode::PAYLOAD_TOO_LARGE);
}

#[tokio::test]
async fn reload_maps_busy_and_old_runners() {
    let h = H::new().await;
    let (st, _) = h.post(&h.editor, &h.s("/reload"), json!({})).await;
    assert_eq!(st, StatusCode::OK);
    assert!(
        h.runner
            .calls()
            .iter()
            .any(|c| matches!(c, Call::ReloadSession { .. }))
    );
    h.runner.fail_next_reload(RunnerError::Rejected {
        code: "busy".to_owned(),
        message: "session is busy".to_owned(),
    });
    let (st, v) = h.post(&h.editor, &h.s("/reload"), json!({})).await;
    assert_eq!(st, StatusCode::CONFLICT, "{v}");
    assert_eq!(v["code"], "busy");
    h.runner.fail_next_reload(RunnerError::Rejected {
        code: "unsupported".to_owned(),
        message: "unknown request".to_owned(),
    });
    let (st, v) = h.post(&h.editor, &h.s("/reload"), json!({})).await;
    assert_eq!(st, StatusCode::NOT_IMPLEMENTED, "{v}");
    assert_eq!(v["code"], "runner_outdated");
    // The runner does not know the session: nothing to reload.
    h.runner.fail_next_reload(RunnerError::Rejected {
        code: "unknown_session".to_owned(),
        message: "gone".to_owned(),
    });
    let (st, _) = h.post(&h.editor, &h.s("/reload"), json!({})).await;
    assert_eq!(st, StatusCode::OK);
}

#[tokio::test]
async fn commands_of_an_old_runner_are_501() {
    let h = H::new().await;
    h.runner.fail_next_commands(RunnerError::Rejected {
        code: "unsupported".to_owned(),
        message: "unknown request".to_owned(),
    });
    let (st, v) = h
        .get(&h.viewer, &format!("/workspaces/{}/commands", h.ws))
        .await;
    assert_eq!(st, StatusCode::NOT_IMPLEMENTED, "{v}");
    h.runner.fail_next_commands(RunnerError::Rejected {
        code: "commands_failed".to_owned(),
        message: "pi failed".to_owned(),
    });
    let (st, _) = h
        .get(&h.viewer, &format!("/workspaces/{}/commands", h.ws))
        .await;
    assert_eq!(st, StatusCode::BAD_GATEWAY);
}
