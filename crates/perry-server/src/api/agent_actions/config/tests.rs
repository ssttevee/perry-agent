//! Tests of `perry_config` (WI-160). They call `AppState::handle` with
//! `RunnerRequest::AgentAction`, as the runner does. A confirmation is answered with
//! `POST /sessions/{s}/ui-response`. They use the fake runner. All data is synthetic.

use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::Request;
use axum::http::{Method, StatusCode};
use axum::middleware::{Next, from_fn};
use axum::response::Response;
use http_body_util::BodyExt;
use perry_protocol::client_ws::ServerMsg;
use perry_protocol::runner::{RunnerRequest, RunnerResponse};
use perry_protocol::{SessionId, Topic, WorkspaceId};
use serde_json::{Value, json};
use tower::ServiceExt;

use super::short_diff;
use crate::api::fake::{Call, FakeRunner};
use crate::api::{ApiConfig, AppState, RunnerRequestHandler, router};
use crate::db::{ConfigScope, Db, OidcLogin, SecretScope, SecretsKey, SessionStatus};
use crate::identity::{AuthMethod, AuthenticatedUser};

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
    owner: String,
    /// An editor: no right for the secrets and the links.
    ann: String,
    viewer: String,
    /// An instance admin who is not a member.
    admin: String,
    ws: String,
    project: String,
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

const TOOL: &str = "perry_config";

impl H {
    async fn new() -> Self {
        let db = Db::open_memory(SecretsKey::from_slice(&[9u8; 32]).unwrap())
            .await
            .unwrap();
        db.migrate().await.unwrap();
        let runner = Arc::new(FakeRunner::new());
        let state = AppState::new(db.clone(), runner.clone(), &ApiConfig::default());
        let app = router(state.clone()).layer(from_fn(test_auth));
        let owner = make_user(&db, "owner", false).await;
        let ann = make_user(&db, "ann", false).await;
        let viewer = make_user(&db, "viewer", false).await;
        let admin = make_user(&db, "root", true).await;
        let mut h = Self {
            db,
            runner,
            state,
            app,
            owner: owner.clone(),
            ann: ann.clone(),
            viewer: viewer.clone(),
            admin,
            ws: String::new(),
            project: String::new(),
        };
        let (st, v) = h
            .call(
                &owner,
                Method::POST,
                "/workspaces",
                Some(json!({"slug": "perry", "name": "Perry"})),
            )
            .await;
        assert_eq!(st, StatusCode::CREATED, "{v}");
        h.ws = v["id"].as_str().unwrap().to_owned();
        for (who, role) in [(&ann, "editor"), (&viewer, "viewer")] {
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
        let (st, v) = h
            .call(
                &owner,
                Method::POST,
                &format!("/workspaces/{}/projects", h.ws),
                Some(json!({"slug": "p", "name": "Project"})),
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

    async fn session(&self, who: &str, private: bool) -> String {
        let (st, v) = self
            .call(
                who,
                Method::POST,
                &format!("/projects/{}/sessions", self.project),
                Some(json!({"mode": "checkout", "model": "m0", "title": "Work",
                    "private": private})),
            )
            .await;
        assert_eq!(st, StatusCode::CREATED, "{v}");
        v["id"].as_str().unwrap().to_owned()
    }

    /// A shared session with a prompt of `who`, so `who` is the user of the call.
    async fn shared(&self, who: &str) -> String {
        let s = self.session(who, false).await;
        self.prompt(&s, who).await;
        s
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
        self.state
            .handle(
                self.wid(),
                RunnerRequest::AgentAction {
                    session_id: session.parse().unwrap(),
                    tool: TOOL.to_owned(),
                    action: action.to_owned(),
                    args,
                },
            )
            .await
    }

    fn act_task(
        &self,
        session: &str,
        action: &str,
        args: Value,
    ) -> tokio::task::JoinHandle<RunnerResponse> {
        let state = self.state.clone();
        let ws = self.wid();
        let session: SessionId = session.parse().unwrap();
        let action = action.to_owned();
        tokio::spawn(async move {
            state
                .handle(
                    ws,
                    RunnerRequest::AgentAction {
                        session_id: session,
                        tool: TOOL.to_owned(),
                        action,
                        args,
                    },
                )
                .await
        })
    }

    async fn wait_open(&self, session: &str) -> Vec<String> {
        let sid: SessionId = session.parse().unwrap();
        for _ in 0..1000 {
            let ids = self.state.agent_confirms.open_ids(sid);
            if ids.len() == 1 {
                return ids;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("no open confirmation");
    }

    async fn answer(&self, who: &str, session: &str, id: &str, yes: bool) {
        let (st, v) = self
            .call(
                who,
                Method::POST,
                &format!("/sessions/{session}/ui-response"),
                Some(json!({"request_id": id, "confirmed": yes})),
            )
            .await;
        assert_eq!(st, StatusCode::OK, "{v}");
    }

    /// A call that needs a confirmation. `during` runs after the dialog is open and before the
    /// answer, so that a test can change the target. Returns the answer and the dialog text.
    async fn confirm_with<F, Fut>(
        &self,
        who: &str,
        session: &str,
        action: &str,
        args: Value,
        yes: bool,
        during: F,
    ) -> (RunnerResponse, String)
    where
        F: FnOnce() -> Fut,
        Fut: std::future::Future<Output = ()>,
    {
        let sid: SessionId = session.parse().unwrap();
        let mut conn = self.state.hub.register(who.to_owned());
        self.state
            .hub
            .subscribe(conn.id, Topic::Session(sid), self.wid());
        let task = self.act_task(session, action, args);
        let ids = self.wait_open(session).await;
        let mut text = String::new();
        while let Ok(msg) = conn.rx.try_recv() {
            if let ServerMsg::UiRequest { request, .. } = msg {
                text = format!(
                    "{} {}",
                    request["title"].as_str().unwrap_or_default(),
                    request["message"].as_str().unwrap_or_default()
                );
            }
        }
        during().await;
        self.answer(who, session, &ids[0], yes).await;
        (task.await.unwrap(), text)
    }

    async fn confirm(
        &self,
        who: &str,
        session: &str,
        action: &str,
        args: Value,
        yes: bool,
    ) -> (RunnerResponse, String) {
        self.confirm_with(who, session, action, args, yes, || async {})
            .await
    }

    async fn file(&self, path: &str) -> Option<crate::db::ConfigFile> {
        self.db
            .get_config_file(ConfigScope::Workspace, Some(&self.ws), path)
            .await
            .unwrap()
    }

    async fn put_file(&self, path: &str, content: &str) {
        self.db
            .put_config_file_if(
                ConfigScope::Workspace,
                Some(&self.ws),
                path,
                content,
                &self.owner,
                crate::db::Precondition::None,
            )
            .await
            .unwrap();
    }

    async fn records(&self) -> Vec<crate::db::AgentActionRow> {
        let mut rows = self.db.list_agent_actions(&self.ws, 100).await.unwrap();
        rows.reverse();
        rows
    }

    async fn secret_names(&self) -> Vec<String> {
        self.db
            .list_secrets(SecretScope::Workspace, Some(&self.ws))
            .await
            .unwrap()
            .into_iter()
            .map(|m| m.name)
            .collect()
    }

    async fn make_workspace(&self, slug: &str) -> String {
        let (st, v) = self
            .call(
                &self.owner,
                Method::POST,
                "/workspaces",
                Some(json!({"slug": slug, "name": slug})),
            )
            .await;
        assert_eq!(st, StatusCode::CREATED, "{v}");
        v["id"].as_str().unwrap().to_owned()
    }
}

fn code(r: &RunnerResponse) -> &str {
    match r {
        RunnerResponse::Error { code, .. } => code,
        other => panic!("expected an error, got {other:?}"),
    }
}

fn message(r: &RunnerResponse) -> &str {
    match r {
        RunnerResponse::Error { message, .. } => message,
        other => panic!("expected an error, got {other:?}"),
    }
}

fn ok(r: RunnerResponse) -> Value {
    match r {
        RunnerResponse::AgentActionResult { result } => result,
        other => panic!("expected a result, got {other:?}"),
    }
}

/// The text that a test must not find anywhere.
const SECRET: &str = "sk-test-0123456789-synthetic";

// ---- the short diff ----

#[test]
fn the_diff_shows_the_changed_lines_with_context() {
    let old = "a\nb\nc\nd\ne\nf\ng\n";
    let new = "a\nb\nc\nD\ne\nf\ng\n";
    let diff = short_diff(old, new);
    assert!(diff.contains("- d"), "{diff}");
    assert!(diff.contains("+ D"), "{diff}");
    assert!(diff.contains("  c"), "{diff}");
    assert!(!diff.contains("  a"), "only two lines of context: {diff}");
    assert_eq!(short_diff("x\n", "x\n"), "(no change)");
    assert!(short_diff("", "new\n").contains("+ new"));
}

#[test]
fn the_diff_is_bounded_and_cuts_on_a_character_border() {
    let old = "";
    let new: String = (0..500).map(|i| format!("line {i}\n")).collect();
    let diff = short_diff(old, &new);
    assert!(diff.len() < 3200, "{}", diff.len());
    assert!(diff.contains("more lines not shown"), "{diff}");
    // A long line of two-byte characters is cut without a panic.
    let long = "é".repeat(1000);
    let diff = short_diff("", &format!("{long}\n"));
    assert!(diff.contains("..."));
    assert!(diff.len() < 400);
}

// ---- files ----

#[tokio::test]
async fn reads_of_files_are_free_and_need_view_only() {
    let h = H::new().await;
    h.put_file("AGENTS.md", "hello\n").await;
    // A viewer is the user of this shared session.
    let s = h.session(&h.ann, false).await;
    h.prompt(&s, &h.viewer).await;
    let list = ok(h.act(&s, "workspace.files.list", json!({})).await);
    assert_eq!(list["files"][0]["path"], "AGENTS.md");
    let read = ok(h
        .act(&s, "workspace.files.read", json!({"path": "AGENTS.md"}))
        .await);
    assert_eq!(read["content"], "hello\n");
    let missing = h
        .act(&s, "workspace.files.read", json!({"path": "nope.md"}))
        .await;
    assert_eq!(code(&missing), "not_found");
    assert!(h.records().await.is_empty(), "a read has no record");
    // A viewer cannot write: refused before a question.
    let r = h
        .act(
            &s,
            "workspace.files.write",
            json!({"path": "x.md", "content": "x"}),
        )
        .await;
    assert_eq!(code(&r), "forbidden");
}

#[tokio::test]
async fn a_file_write_in_a_shared_session_shows_the_path_and_a_diff() {
    let h = H::new().await;
    h.put_file("AGENTS.md", "one\ntwo\n").await;
    let s = h.shared(&h.ann).await;
    let (r, text) = h
        .confirm(
            &h.ann,
            &s,
            "workspace.files.write",
            json!({"path": "AGENTS.md", "content": "one\nthree\n"}),
            true,
        )
        .await;
    let out = ok(r);
    assert_eq!(out["path"], "AGENTS.md");
    assert!(text.contains("AGENTS.md"), "{text}");
    assert!(text.contains("- two") && text.contains("+ three"), "{text}");
    assert_eq!(h.file("AGENTS.md").await.unwrap().content, "one\nthree\n");
    let rows = h.records().await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].target, "workspace:AGENTS.md");
    assert_eq!(rows[0].result, "done");
    assert_eq!(rows[0].level, "confirm");
    assert_eq!(rows[0].confirmed_by.as_deref(), Some(h.ann.as_str()));
    // The record has the path, not the content.
    assert!(!format!("{rows:?}").contains("three"));
}

#[tokio::test]
async fn a_denied_file_write_changes_nothing() {
    let h = H::new().await;
    let s = h.shared(&h.ann).await;
    let (r, _) = h
        .confirm(
            &h.ann,
            &s,
            "workspace.files.write",
            json!({"path": "AGENTS.md", "content": "x"}),
            false,
        )
        .await;
    assert_eq!(code(&r), "denied");
    assert!(h.file("AGENTS.md").await.is_none());
    assert_eq!(h.records().await[0].result, "denied");
}

#[tokio::test]
async fn a_private_session_writes_a_file_without_a_question() {
    let h = H::new().await;
    let s = h.session(&h.ann, true).await;
    let out = ok(h
        .act(
            &s,
            "workspace.files.write",
            json!({"path": "prompts/a.md", "content": "hi\n"}),
        )
        .await);
    assert_eq!(out["path"], "prompts/a.md");
    assert_eq!(h.file("prompts/a.md").await.unwrap().content, "hi\n");
    assert_eq!(h.records().await[0].confirmed_by, None);
}

#[tokio::test]
async fn a_file_that_changed_during_the_wait_gives_a_conflict() {
    let h = H::new().await;
    h.put_file("AGENTS.md", "v1\n").await;
    let s = h.shared(&h.ann).await;
    let (r, _) = h
        .confirm_with(
            &h.ann,
            &s,
            "workspace.files.write",
            json!({"path": "AGENTS.md", "content": "agent\n"}),
            true,
            || async { h.put_file("AGENTS.md", "other person\n").await },
        )
        .await;
    assert_eq!(code(&r), "conflict");
    assert_eq!(h.file("AGENTS.md").await.unwrap().content, "other person\n");
    assert_eq!(h.records().await[0].result, "failed");
}

#[tokio::test]
async fn a_file_that_was_created_during_the_wait_gives_a_conflict() {
    let h = H::new().await;
    let s = h.shared(&h.ann).await;
    let (r, _) = h
        .confirm_with(
            &h.ann,
            &s,
            "workspace.files.write",
            json!({"path": "new.md", "content": "agent\n"}),
            true,
            || async { h.put_file("new.md", "other person\n").await },
        )
        .await;
    assert_eq!(code(&r), "conflict", "{r:?}");
    assert_eq!(h.file("new.md").await.unwrap().content, "other person\n");
}

#[tokio::test]
async fn a_file_delete_checks_the_target_again() {
    let h = H::new().await;
    h.put_file("a.md", "1\n").await;
    h.put_file("b.md", "1\n").await;
    let s = h.shared(&h.ann).await;
    let (r, text) = h
        .confirm(
            &h.ann,
            &s,
            "workspace.files.delete",
            json!({"path": "a.md"}),
            true,
        )
        .await;
    ok(r);
    assert!(text.contains("a.md") && text.contains("- 1"), "{text}");
    assert!(h.file("a.md").await.is_none());
    let (r, _) = h
        .confirm_with(
            &h.ann,
            &s,
            "workspace.files.delete",
            json!({"path": "b.md"}),
            true,
            || async { h.put_file("b.md", "2\n").await },
        )
        .await;
    assert_eq!(code(&r), "conflict");
    assert_eq!(h.file("b.md").await.unwrap().content, "2\n");
    // A delete of a file that is not there fails before a question.
    let r = h
        .act(&s, "workspace.files.delete", json!({"path": "gone.md"}))
        .await;
    assert_eq!(code(&r), "not_found");
}

#[tokio::test]
async fn a_bad_path_or_argument_fails_before_a_question() {
    let h = H::new().await;
    let s = h.shared(&h.ann).await;
    for args in [
        json!({"path": "../x", "content": "x"}),
        json!({"path": "/abs", "content": "x"}),
        json!({"path": "auth.json", "content": "{}"}),
        json!({"path": "a.md"}),
        json!({"path": "a.md", "content": "x", "extra": 1}),
    ] {
        let r = h.act(&s, "workspace.files.write", args).await;
        assert_eq!(code(&r), "invalid_input");
    }
    assert!(
        h.state
            .agent_confirms
            .open_ids(s.parse().unwrap())
            .is_empty()
    );
}

#[tokio::test]
async fn a_dialog_hides_the_keys_of_settings_and_models_files() {
    let h = H::new().await;
    h.put_file(
        "models.json",
        &format!(r#"{{"providers": {{"x": {{"apiKey": "{SECRET}", "baseUrl": "http://a.example.test"}}}}}}"#),
    )
    .await;
    let s = h.shared(&h.ann).await;
    let (r, text) = h
        .confirm(
            &h.ann,
            &s,
            "workspace.files.write",
            json!({"path": "models.json", "content": "{\"providers\": {}}\n"}),
            false,
        )
        .await;
    assert_eq!(code(&r), "denied");
    assert!(!text.contains(SECRET), "{text}");
    assert!(text.contains("<redacted>"), "{text}");
}

// ---- pi settings ----

#[tokio::test]
async fn pi_settings_schema_and_get_work() {
    let h = H::new().await;
    h.put_file("settings.json", "{\"defaultModel\": \"m1\"}\n")
        .await;
    let s = h.session(&h.ann, true).await;
    let schema = ok(h.act(&s, "workspace.pi_settings.schema", json!({})).await);
    let keys: Vec<&str> = schema["keys"]
        .as_array()
        .unwrap()
        .iter()
        .map(|k| k["key"].as_str().unwrap())
        .collect();
    assert!(keys.contains(&"defaultModel"), "{keys:?}");
    let one = ok(h
        .act(&s, "workspace.pi_settings.schema", json!({"key": "retry"}))
        .await);
    assert_eq!(one["schema"]["type"], "object");
    let got = ok(h.act(&s, "workspace.pi_settings.get", json!({})).await);
    assert_eq!(got["values"]["defaultModel"]["workspace"], "m1");
    let r = h
        .act(&s, "workspace.pi_settings.schema", json!({"key": "nope"}))
        .await;
    assert_eq!(code(&r), "not_found");
}

#[tokio::test]
async fn pi_settings_set_writes_a_sorted_file_and_checks_the_schema() {
    let h = H::new().await;
    h.put_file("settings.json", "{\"retry\": {\"enabled\": true}}\n")
        .await;
    let s = h.shared(&h.ann).await;
    let (r, text) = h
        .confirm(
            &h.ann,
            &s,
            "workspace.pi_settings.set",
            json!({"key": "defaultModel", "value": "m2"}),
            true,
        )
        .await;
    ok(r);
    assert!(
        text.contains("settings.json") && text.contains("+   \"defaultModel\": \"m2\","),
        "{text}"
    );
    assert_eq!(
        h.file("settings.json").await.unwrap().content,
        "{\n  \"defaultModel\": \"m2\",\n  \"retry\": {\n    \"enabled\": true\n  }\n}\n"
    );
    // A null value removes the key.
    let (r, _) = h
        .confirm(
            &h.ann,
            &s,
            "workspace.pi_settings.set",
            json!({"key": "defaultModel", "value": null}),
            true,
        )
        .await;
    ok(r);
    assert!(
        !h.file("settings.json")
            .await
            .unwrap()
            .content
            .contains("defaultModel")
    );
    // Bad keys and values fail before a question.
    for args in [
        json!({"key": "nope", "value": 1}),
        json!({"key": "apiKeyHelper", "value": "x"}),
        json!({"key": "defaultProjectTrust", "value": "never"}),
        json!({"key": "defaultModel", "value": 5}),
    ] {
        let r = h.act(&s, "workspace.pi_settings.set", args).await;
        assert_eq!(code(&r), "invalid_input", "{r:?}");
    }
    assert!(
        h.state
            .agent_confirms
            .open_ids(s.parse().unwrap())
            .is_empty()
    );
}

#[tokio::test]
async fn pi_settings_set_gives_a_conflict_when_the_file_changed() {
    let h = H::new().await;
    h.put_file("settings.json", "{}\n").await;
    let s = h.shared(&h.ann).await;
    let (r, _) = h
        .confirm_with(
            &h.ann,
            &s,
            "workspace.pi_settings.set",
            json!({"key": "defaultModel", "value": "m2"}),
            true,
            || async { h.put_file("settings.json", "{\"retry\": {}}\n").await },
        )
        .await;
    assert_eq!(code(&r), "conflict");
    assert_eq!(
        h.file("settings.json").await.unwrap().content,
        "{\"retry\": {}}\n"
    );
}

// ---- providers ----

#[tokio::test]
async fn a_provider_set_writes_models_json_and_the_key_secret() {
    let h = H::new().await;
    h.put_file(
        "models.json",
        r#"{"x-other": 1, "providers": {"keep": {"baseUrl": "http://keep.example.test"}}}"#,
    )
    .await;
    let s = h.session(&h.owner, true).await;
    let out = ok(h
        .act(
            &s,
            "workspace.providers.set",
            json!({"id": "lab", "provider": {"baseUrl": "http://lab.example.test/v1", "api": "openai-completions"},
                "api_key": SECRET}),
        )
        .await);
    assert_eq!(out["key_secret"], "provider.lab");
    let file: Value = serde_json::from_str(&h.file("models.json").await.unwrap().content).unwrap();
    assert_eq!(file["x-other"], 1);
    assert_eq!(
        file["providers"]["keep"]["baseUrl"],
        "http://keep.example.test"
    );
    assert_eq!(file["providers"]["lab"]["api"], "openai-completions");
    assert!(!file.to_string().contains(SECRET));
    assert_eq!(h.secret_names().await, vec!["provider.lab".to_owned()]);
    // The key is stored, and it is nowhere else.
    let stored =
        h.db.get_secret_value(SecretScope::Workspace, Some(&h.ws), "provider.lab")
            .await
            .unwrap();
    assert_eq!(stored.as_deref(), Some(SECRET.as_bytes()));
    let rows = h.records().await;
    assert!(!format!("{rows:?}").contains(SECRET));
    assert_eq!(rows[0].target, "workspace:provider:lab");
}

#[tokio::test]
async fn a_provider_dialog_has_a_diff_and_the_key_name_but_no_key() {
    let h = H::new().await;
    let s = h.shared(&h.owner).await;
    let (r, text) = h
        .confirm(
            &h.owner,
            &s,
            "workspace.providers.set",
            json!({"id": "lab", "provider": {"baseUrl": "http://lab.example.test/v1"}, "api_key": SECRET}),
            true,
        )
        .await;
    let out = ok(r);
    assert!(!out.to_string().contains(SECRET));
    assert!(
        text.contains("models.json") && text.contains("lab.example.test"),
        "{text}"
    );
    assert!(text.contains("provider.lab"), "{text}");
    assert!(!text.contains(SECRET), "{text}");
}

#[tokio::test]
async fn a_provider_entry_cannot_hold_a_key() {
    let h = H::new().await;
    let s = h.session(&h.owner, true).await;
    for provider in [
        json!({"baseUrl": "http://a.example.test", "apiKey": SECRET}),
        json!({"baseUrl": "http://a.example.test", "headers": {"Authorization": SECRET}}),
        json!({"baseUrl": "http://a.example.test", "headers": {"X-Api-Key": SECRET}}),
        json!("not an object"),
    ] {
        let r = h
            .act(
                &s,
                "workspace.providers.set",
                json!({"id": "lab", "provider": provider}),
            )
            .await;
        assert_eq!(code(&r), "invalid_input");
        assert!(!message(&r).contains(SECRET));
    }
    // The placeholder for a server without a key is allowed.
    ok(h.act(
        &s,
        "workspace.providers.set",
        json!({"id": "lab", "provider": {"baseUrl": "http://a.example.test", "apiKey": "none"}}),
    )
    .await);
    // A bad id.
    let r = h
        .act(
            &s,
            "workspace.providers.set",
            json!({"id": "a b", "provider": {}}),
        )
        .await;
    assert_eq!(code(&r), "invalid_input");
}

#[tokio::test]
async fn a_key_needs_the_right_for_secrets() {
    let h = H::new().await;
    // An editor can change the config files but not the secrets.
    let s = h.session(&h.ann, true).await;
    let r = h
        .act(
            &s,
            "workspace.providers.set",
            json!({"id": "lab", "provider": {"baseUrl": "http://a.example.test"}, "api_key": SECRET}),
        )
        .await;
    assert_eq!(code(&r), "forbidden");
    assert!(!message(&r).contains(SECRET));
    assert!(h.file("models.json").await.is_none());
    // Without a key it works.
    ok(h.act(
        &s,
        "workspace.providers.set",
        json!({"id": "lab", "provider": {"baseUrl": "http://a.example.test"}}),
    )
    .await);
}

#[tokio::test]
async fn providers_list_hides_keys_and_delete_removes_the_entry_and_the_key() {
    let h = H::new().await;
    h.put_file(
        "models.json",
        &format!(
            r#"{{"providers": {{"old": {{"apiKey": "{SECRET}", "headers": {{"Authorization": "{SECRET}"}}, "baseUrl": "http://old.example.test"}}}}}}"#
        ),
    )
    .await;
    let s = h.session(&h.owner, true).await;
    ok(h.act(
        &s,
        "workspace.providers.set",
        json!({"id": "lab", "provider": {"baseUrl": "http://lab.example.test"}, "api_key": SECRET}),
    )
    .await);
    let list = ok(h.act(&s, "workspace.providers.list", json!({})).await);
    assert!(!list.to_string().contains(SECRET), "{list}");
    let lab = list["providers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == "lab")
        .unwrap();
    assert_eq!(lab["key_secret_set"], true);
    let out = ok(h
        .act(&s, "workspace.providers.delete", json!({"id": "lab"}))
        .await);
    assert_eq!(out["key_secret_deleted"], "provider.lab");
    assert!(h.secret_names().await.is_empty());
    let file: Value = serde_json::from_str(&h.file("models.json").await.unwrap().content).unwrap();
    assert!(file["providers"].get("lab").is_none());
    assert!(file["providers"].get("old").is_some());
    let r = h
        .act(&s, "workspace.providers.delete", json!({"id": "lab"}))
        .await;
    assert_eq!(code(&r), "not_found");
}

#[tokio::test]
async fn a_provider_set_gives_a_conflict_when_models_json_or_the_key_changed() {
    let h = H::new().await;
    h.put_file("models.json", r#"{"providers": {}}"#).await;
    let s = h.shared(&h.owner).await;
    let (r, _) = h
        .confirm_with(
            &h.owner,
            &s,
            "workspace.providers.set",
            json!({"id": "lab", "provider": {"baseUrl": "http://a.example.test"}}),
            true,
            || async {
                h.put_file("models.json", r#"{"providers": {"z": {}}}"#)
                    .await
            },
        )
        .await;
    assert_eq!(code(&r), "conflict");
    assert!(!h.file("models.json").await.unwrap().content.contains("lab"));
    // The key changed in the wait: nothing is written, also not the file.
    let (r, _) = h
        .confirm_with(
            &h.owner,
            &s,
            "workspace.providers.set",
            json!({"id": "lab", "provider": {"baseUrl": "http://a.example.test"}, "api_key": SECRET}),
            true,
            || async {
                h.db.put_secret(SecretScope::Workspace, Some(&h.ws), "provider.lab", b"someone-else")
                    .await
                    .unwrap();
            },
        )
        .await;
    assert_eq!(code(&r), "conflict");
    assert!(!h.file("models.json").await.unwrap().content.contains("lab"));
}

#[tokio::test]
async fn discover_asks_before_it_reaches_a_host_and_shows_the_host_only() {
    let h = H::new().await;
    h.runner
        .set_provider_models(vec!["m-a".to_owned(), "m-b".to_owned()]);
    h.db.put_secret(
        SecretScope::Workspace,
        Some(&h.ws),
        "provider.lab",
        b"stored-key",
    )
    .await
    .unwrap();
    let s = h.shared(&h.owner).await;
    let (r, text) = h
        .confirm(
            &h.owner,
            &s,
            "workspace.providers.discover",
            json!({"base_url": format!("http://user:pw@llm.example.test:8080/v1?token={SECRET}"), "api_key": SECRET}),
            true,
        )
        .await;
    let out = ok(r);
    assert_eq!(out["model_ids"], json!(["m-a", "m-b"]));
    assert!(text.contains("http://llm.example.test:8080"), "{text}");
    for leak in [SECRET, "user:pw", "token="] {
        assert!(!text.contains(leak), "{text}");
    }
    let rows = h.records().await;
    assert_eq!(rows[0].target, "discover:http://llm.example.test:8080");
    assert!(!format!("{rows:?}").contains(SECRET));
    // The call has the key of the call only. Without a key, no stored key is sent.
    let (r, _) = h
        .confirm(
            &h.owner,
            &s,
            "workspace.providers.discover",
            json!({"base_url": "http://llm.example.test/v1"}),
            true,
        )
        .await;
    ok(r);
    let keys: Vec<Option<String>> = h
        .runner
        .calls()
        .into_iter()
        .filter_map(|c| match c {
            Call::ListProviderModels { api_key, .. } => Some(api_key),
            _ => None,
        })
        .collect();
    assert_eq!(keys, vec![Some(SECRET.to_owned()), None]);
    // A bad URL fails before a question.
    let r = h
        .act(
            &s,
            "workspace.providers.discover",
            json!({"base_url": "ftp://x"}),
        )
        .await;
    assert_eq!(code(&r), "invalid_input");
}

// ---- env ----

#[tokio::test]
async fn env_set_and_unset_change_the_list_and_do_not_show_the_value() {
    let h = H::new().await;
    let s = h.shared(&h.owner).await;
    let (r, text) = h
        .confirm(
            &h.owner,
            &s,
            "workspace.env.set",
            json!({"name": "LAB_URL", "value": SECRET}),
            true,
        )
        .await;
    let out = ok(r);
    assert!(!out.to_string().contains(SECRET));
    assert!(text.contains("LAB_URL"), "{text}");
    assert!(!text.contains(SECRET), "{text}");
    let got = ok(h.act(&s, "workspace.env.get", json!({})).await);
    assert_eq!(got["items"][0]["name"], "LAB_URL");
    assert_eq!(got["revision"], 1);
    // A workspace unset hides an instance variable.
    let (r, text) = h
        .confirm(
            &h.owner,
            &s,
            "workspace.env.unset",
            json!({"name": "LAB_URL"}),
            true,
        )
        .await;
    ok(r);
    assert!(text.contains("unset"), "{text}");
    let got = ok(h.act(&s, "workspace.env.get", json!({})).await);
    assert_eq!(got["items"][0]["unset"], true);
    let rows = h.records().await;
    assert_eq!(rows[0].target, "workspace:env:LAB_URL");
    assert!(!format!("{rows:?}").contains(SECRET));
    // Bad names fail before a question.
    for name in ["bad name", "1x", "PERRY_TOKEN"] {
        let r = h
            .act(&s, "workspace.env.set", json!({"name": name, "value": "v"}))
            .await;
        assert_eq!(code(&r), "invalid_input", "{name}");
    }
}

#[tokio::test]
async fn an_env_change_during_the_wait_gives_a_conflict() {
    let h = H::new().await;
    let s = h.shared(&h.owner).await;
    let (r, _) = h
        .confirm_with(
            &h.owner,
            &s,
            "workspace.env.set",
            json!({"name": "A", "value": "1"}),
            true,
            || async {
                h.db.replace_env(
                    Some(&h.ws),
                    &[crate::db::EnvRow {
                        name: "B".to_owned(),
                        value: Some("2".to_owned()),
                        unset: false,
                    }],
                    0,
                    &h.owner,
                )
                .await
                .unwrap();
            },
        )
        .await;
    assert_eq!(code(&r), "conflict");
    let list = h.db.list_env(Some(&h.ws)).await.unwrap();
    assert_eq!(list.rows.len(), 1);
    assert_eq!(list.rows[0].name, "B");
}

// ---- secrets ----

#[tokio::test]
async fn a_secret_value_is_never_in_a_dialog_a_record_or_an_answer() {
    let h = H::new().await;
    // The owner has the right for secrets.
    let s = h.shared(&h.owner).await;
    let (r, text) = h
        .confirm(
            &h.owner,
            &s,
            "workspace.secrets.set",
            json!({"name": "git.github.com", "value": SECRET}),
            true,
        )
        .await;
    let out = ok(r);
    assert_eq!(out["set"], true);
    assert!(text.contains("git.github.com"), "{text}");
    assert!(!text.contains(SECRET) && !out.to_string().contains(SECRET));
    let stored =
        h.db.get_secret_value(SecretScope::Workspace, Some(&h.ws), "git.github.com")
            .await
            .unwrap();
    assert_eq!(stored.as_deref(), Some(SECRET.as_bytes()));
    let list = ok(h.act(&s, "workspace.secrets.list", json!({})).await);
    assert_eq!(list["secrets"][0]["name"], "git.github.com");
    assert!(!list.to_string().contains(SECRET));
    let rows = h.records().await;
    assert_eq!(rows[0].target, "workspace:secret:git.github.com");
    assert!(!format!("{rows:?}").contains(SECRET));
    // A secret value cannot be read: no action has a row.
    for action in ["workspace.secrets.get", "workspace.secrets.read"] {
        let r = h.act(&s, action, json!({"name": "git.github.com"})).await;
        assert_eq!(code(&r), "invalid_input");
    }
}

#[tokio::test]
async fn errors_about_a_secret_do_not_show_its_value() {
    let h = H::new().await;
    let s = h.session(&h.owner, true).await;
    // A reserved name, an empty value, a value with a line break and a value of the wrong type.
    for args in [
        json!({"name": "perry.x", "value": SECRET}),
        json!({"name": "git.github.com", "value": ""}),
        json!({"name": "provider.x", "value": format!("{SECRET}\nmore")}),
        json!({"name": "provider.x", "value": 424242424242u64}),
        json!({"name": "provider.x", "value": SECRET, "extra": SECRET}),
        json!({"name": "other.x", "value": SECRET}),
    ] {
        let r = h.act(&s, "workspace.secrets.set", args).await;
        assert_eq!(code(&r), "invalid_input", "{r:?}");
        let text = message(&r);
        assert!(
            !text.contains(SECRET) && !text.contains("424242424242"),
            "{text}"
        );
    }
    assert!(h.secret_names().await.is_empty());
}

#[tokio::test]
async fn a_secret_change_during_the_wait_gives_a_conflict_and_delete_works() {
    let h = H::new().await;
    h.db.put_secret(SecretScope::Workspace, Some(&h.ws), "git.a.test", b"old")
        .await
        .unwrap();
    let s = h.shared(&h.owner).await;
    tokio::time::sleep(Duration::from_millis(3)).await;
    let (r, _) = h
        .confirm_with(
            &h.owner,
            &s,
            "workspace.secrets.set",
            json!({"name": "git.a.test", "value": SECRET}),
            true,
            || async {
                tokio::time::sleep(Duration::from_millis(3)).await;
                h.db.put_secret(SecretScope::Workspace, Some(&h.ws), "git.a.test", b"other")
                    .await
                    .unwrap();
            },
        )
        .await;
    assert_eq!(code(&r), "conflict");
    let stored =
        h.db.get_secret_value(SecretScope::Workspace, Some(&h.ws), "git.a.test")
            .await
            .unwrap();
    assert_eq!(stored.as_deref(), Some(&b"other"[..]));
    let (r, text) = h
        .confirm(
            &h.owner,
            &s,
            "workspace.secrets.delete",
            json!({"name": "git.a.test"}),
            true,
        )
        .await;
    ok(r);
    assert!(text.contains("git.a.test"));
    assert!(h.secret_names().await.is_empty());
    let r = h
        .act(
            &s,
            "workspace.secrets.delete",
            json!({"name": "git.a.test"}),
        )
        .await;
    assert_eq!(code(&r), "not_found");
}

#[tokio::test]
async fn an_editor_cannot_use_secrets() {
    let h = H::new().await;
    let s = h.session(&h.ann, true).await;
    for (action, args) in [
        ("workspace.secrets.list", json!({})),
        (
            "workspace.secrets.set",
            json!({"name": "git.a.test", "value": SECRET}),
        ),
    ] {
        let r = h.act(&s, action, args).await;
        assert_eq!(code(&r), "forbidden", "{action}");
        assert!(!message(&r).contains(SECRET));
    }
}

// ---- projects ----

#[tokio::test]
async fn projects_list_add_update_archive_and_branches() {
    let h = H::new().await;
    let s = h.shared(&h.ann).await;
    let list = ok(h.act(&s, "workspace.projects.list", json!({})).await);
    assert_eq!(list["items"][0]["slug"], "p");
    // Add: free, with a git URL.
    let added = ok(h
        .act(
            &s,
            "workspace.projects.add",
            json!({"slug": "lib", "name": "Lib", "git_url": "https://git.example.test/lib.git"}),
        )
        .await);
    assert_eq!(added["slug"], "lib");
    assert!(
        h.runner
            .calls()
            .iter()
            .any(|c| matches!(c, Call::Git { .. }))
    );
    // No URL, a bad slug and a used slug fail.
    for args in [
        json!({"slug": "x", "name": "X"}),
        json!({"slug": "Bad Slug", "name": "X", "git_url": "https://git.example.test/x.git"}),
        json!({"slug": "lib", "name": "X", "git_url": "https://git.example.test/x.git"}),
    ] {
        let r = h.act(&s, "workspace.projects.add", args).await;
        assert!(matches!(code(&r), "invalid_input" | "conflict"), "{r:?}");
    }
    // Update by slug.
    let upd = ok(h
        .act(
            &s,
            "workspace.projects.update",
            json!({"project": "lib", "name": "Library"}),
        )
        .await);
    assert_eq!(upd["name"], "Library");
    let r = h
        .act(&s, "workspace.projects.update", json!({"project": "lib"}))
        .await;
    assert_eq!(code(&r), "invalid_input");
    // Archive is free. A viewer cannot.
    let arch = ok(h
        .act(&s, "workspace.projects.archive", json!({"project": "lib"}))
        .await);
    assert!(arch["archived_at"].is_string());
    let branches = ok(h
        .act(&s, "workspace.projects.branches", json!({"project": "p"}))
        .await);
    assert!(branches["items"].is_array());
    let vs = h.session(&h.ann, false).await;
    h.prompt(&vs, &h.viewer).await;
    let r = h
        .act(&vs, "workspace.projects.archive", json!({"project": "p"}))
        .await;
    assert_eq!(code(&r), "forbidden");
    // The rows of free changes have a record.
    assert!(
        h.records()
            .await
            .iter()
            .any(|r| r.action == "workspace.projects.add" && r.target == "project:lib")
    );
}

#[tokio::test]
async fn a_project_delete_asks_in_a_shared_session_and_checks_the_target() {
    let h = H::new().await;
    let s = h.shared(&h.ann).await;
    let ps = h.session(&h.owner, true).await;
    let (r, text) = h
        .confirm(
            &h.ann,
            &s,
            "workspace.projects.delete",
            json!({"project": "p"}),
            false,
        )
        .await;
    assert_eq!(code(&r), "denied");
    assert!(
        text.contains("Project") && text.contains("archives"),
        "{text}"
    );
    let (r, _) = h
        .confirm_with(
            &h.ann,
            &s,
            "workspace.projects.delete",
            json!({"project": "p"}),
            true,
            || async {
                let (st, v) = h
                    .call(
                        &h.owner,
                        Method::PATCH,
                        &format!("/projects/{}", h.project),
                        Some(json!({"name": "Renamed"})),
                    )
                    .await;
                assert_eq!(st, StatusCode::OK, "{v}");
            },
        )
        .await;
    assert_eq!(code(&r), "conflict");
    let (r, _) = h
        .confirm(
            &h.ann,
            &s,
            "workspace.projects.delete",
            json!({"project": "p"}),
            true,
        )
        .await;
    assert_eq!(ok(r)["archived"], true);
    // A private session needs no question.
    let other = h.make_workspace("other").await;
    let (st, v) = h
        .call(
            &h.owner,
            Method::POST,
            &format!("/workspaces/{other}/projects"),
            Some(json!({"slug": "o", "name": "O"})),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    // A project of another workspace is not found.
    let r = h
        .act(
            &ps,
            "workspace.projects.delete",
            json!({"project": v["id"]}),
        )
        .await;
    assert_eq!(code(&r), "not_found");
}

// ---- links ----

#[tokio::test]
async fn links_create_list_and_remove() {
    let h = H::new().await;
    let other = h.make_workspace("lib").await;
    let s = h.shared(&h.owner).await;
    let (r, text) = h
        .confirm(
            &h.owner,
            &s,
            "workspace.links.create",
            json!({"workspace": "lib"}),
            true,
        )
        .await;
    let link = ok(r);
    assert!(text.contains("lib"), "{text}");
    assert_eq!(link["workspace"]["id"], other);
    let list = ok(h.act(&s, "workspace.links.list", json!({})).await);
    assert_eq!(list["items"].as_array().unwrap().len(), 1);
    // The same pair again fails before a question.
    let r = h
        .act(&s, "workspace.links.create", json!({"workspace": other}))
        .await;
    assert_eq!(code(&r), "conflict");
    let r = h
        .act(&s, "workspace.links.create", json!({"workspace": h.ws}))
        .await;
    assert_eq!(code(&r), "invalid_input");
    let id = link["id"].as_str().unwrap();
    let (r, _) = h
        .confirm(
            &h.owner,
            &s,
            "workspace.links.remove",
            json!({"link": id}),
            false,
        )
        .await;
    assert_eq!(code(&r), "denied");
    let (r, _) = h
        .confirm(
            &h.owner,
            &s,
            "workspace.links.remove",
            json!({"link": id}),
            true,
        )
        .await;
    assert_eq!(ok(r)["removed"], id);
    let list = ok(h.act(&s, "workspace.links.list", json!({})).await);
    assert!(list["items"].as_array().unwrap().is_empty());
    // A private session of the owner needs no question.
    let ps = h.session(&h.owner, true).await;
    ok(
        h.act(&ps, "workspace.links.create", json!({"workspace": "lib"}))
            .await,
    );
}

#[tokio::test]
async fn an_editor_cannot_link_workspaces_and_cannot_see_a_workspace_it_is_not_in() {
    let h = H::new().await;
    h.make_workspace("lib").await;
    let s = h.session(&h.ann, true).await;
    let r = h
        .act(&s, "workspace.links.create", json!({"workspace": "lib"}))
        .await;
    assert_eq!(code(&r), "forbidden");
    // The owner of this workspace cannot link a workspace that it cannot see.
    let (st, v) = h
        .call(
            &h.admin,
            Method::POST,
            "/workspaces",
            Some(json!({"slug": "hidden", "name": "Hidden"})),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    let os = h.session(&h.owner, true).await;
    let r = h
        .act(
            &os,
            "workspace.links.create",
            json!({"workspace": "hidden"}),
        )
        .await;
    assert_eq!(code(&r), "not_found");
}

// ---- the instance scope ----

#[tokio::test]
async fn the_instance_scope_is_for_an_admin_in_a_private_session() {
    let h = H::new().await;
    // A non-admin in a private session: the right is missing.
    let s = h.session(&h.owner, true).await;
    let r = h.act(&s, "instance.files.list", json!({})).await;
    assert_eq!(code(&r), "forbidden");
    // An admin in a shared session: the level is `no`, for a read and for a change.
    let shared = h.session(&h.ann, false).await;
    h.prompt(&shared, &h.admin).await;
    for (action, args) in [
        ("instance.files.list", json!({})),
        ("instance.env.set", json!({"name": "A", "value": "1"})),
        (
            "instance.secrets.set",
            json!({"name": "git.a.test", "value": SECRET}),
        ),
    ] {
        let r = h.act(&shared, action, args).await;
        assert_eq!(code(&r), "forbidden", "{action}");
        assert!(message(&r).contains("shared session"), "{r:?}");
    }
    // The instance level has no projects and no links.
    let admin_s = h.session(&h.admin, true).await;
    for action in ["instance.projects.list", "instance.links.list"] {
        let r = h.act(&admin_s, action, json!({})).await;
        assert_eq!(code(&r), "invalid_input", "{action}");
    }
    assert!(
        h.db.list_secrets(SecretScope::Global, None)
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn an_admin_in_a_private_session_reads_free_and_changes_with_a_question() {
    let h = H::new().await;
    let s = h.session(&h.admin, true).await;
    let base = h.db.list_env(None).await.unwrap().rows.len();
    // Reads are free.
    let list = ok(h.act(&s, "instance.files.list", json!({})).await);
    assert!(list["files"].as_array().unwrap().is_empty());
    let env = ok(h.act(&s, "instance.env.get", json!({})).await);
    assert_eq!(env["revision"], 0);
    // A file change asks and shows the instance label.
    let (r, text) = h
        .confirm(
            &h.admin,
            &s,
            "instance.files.write",
            json!({"path": "AGENTS.md", "content": "all workspaces\n"}),
            true,
        )
        .await;
    ok(r);
    assert!(text.contains("Instance file: AGENTS.md"), "{text}");
    let row =
        h.db.get_config_file(ConfigScope::Global, None, "AGENTS.md")
            .await
            .unwrap()
            .unwrap();
    assert_eq!(row.content, "all workspaces\n");
    assert!(
        h.file("AGENTS.md").await.is_none(),
        "the workspace layer did not change"
    );
    // A denied instance change changes nothing.
    let (r, _) = h
        .confirm(
            &h.admin,
            &s,
            "instance.env.set",
            json!({"name": "A", "value": "1"}),
            false,
        )
        .await;
    assert_eq!(code(&r), "denied");
    assert_eq!(h.db.list_env(None).await.unwrap().rows.len(), base);
    // Env set and unset, and a secret.
    let (r, _) = h
        .confirm(
            &h.admin,
            &s,
            "instance.env.set",
            json!({"name": "A", "value": "1"}),
            true,
        )
        .await;
    ok(r);
    let (r, _) = h
        .confirm(
            &h.admin,
            &s,
            "instance.env.unset",
            json!({"name": "A"}),
            true,
        )
        .await;
    ok(r);
    assert_eq!(h.db.list_env(None).await.unwrap().rows.len(), base);
    let (r, text) = h
        .confirm(
            &h.admin,
            &s,
            "instance.secrets.set",
            json!({"name": "provider.lab", "value": SECRET}),
            true,
        )
        .await;
    assert!(!ok(r).to_string().contains(SECRET));
    assert!(
        text.contains("Instance secret") && !text.contains(SECRET),
        "{text}"
    );
    let names: Vec<String> =
        h.db.list_secrets(SecretScope::Global, None)
            .await
            .unwrap()
            .into_iter()
            .map(|m| m.name)
            .collect();
    assert_eq!(names, vec!["provider.lab".to_owned()]);
    assert!(h.secret_names().await.is_empty(), "no workspace secret");
    let list = ok(h.act(&s, "instance.secrets.list", json!({})).await);
    assert_eq!(list["secrets"][0]["name"], "provider.lab");
    let rows = h.records().await;
    assert!(!format!("{rows:?}").contains(SECRET));
}

#[tokio::test]
async fn instance_providers_and_pi_settings_use_the_global_layer() {
    let h = H::new().await;
    let s = h.session(&h.admin, true).await;
    let (r, _) = h
        .confirm(
            &h.admin,
            &s,
            "instance.providers.set",
            json!({"id": "lab", "provider": {"baseUrl": "http://lab.example.test"}, "api_key": SECRET}),
            true,
        )
        .await;
    assert_eq!(ok(r)["key_secret"], "provider.lab");
    let row =
        h.db.get_config_file(ConfigScope::Global, None, "models.json")
            .await
            .unwrap()
            .unwrap();
    assert!(row.content.contains("lab.example.test") && !row.content.contains(SECRET));
    assert!(h.file("models.json").await.is_none());
    let (r, _) = h
        .confirm(
            &h.admin,
            &s,
            "instance.pi_settings.set",
            json!({"key": "defaultModel", "value": "m9"}),
            true,
        )
        .await;
    ok(r);
    let got = ok(h.act(&s, "instance.pi_settings.get", json!({})).await);
    assert_eq!(got["settings"]["defaultModel"], "m9");
    let schema = ok(h.act(&s, "instance.pi_settings.schema", json!({})).await);
    assert!(schema["keys"].is_array());
    // The instance read redacts a key like the workspace read.
    let list = ok(h.act(&s, "instance.providers.list", json!({})).await);
    assert!(!list.to_string().contains(SECRET));
}

// ---- discovery providers (WI-162) ----

const DISCOVERY: &str = "perry-providers.json";

fn lab_entry() -> Value {
    json!({"baseUrl": "https://lab.example.test/v1", "api": "openai-completions",
        "name": "Lab", "exclude": ["*embed*"]})
}

#[tokio::test]
async fn a_discovery_provider_set_writes_the_file_and_the_key_and_lists_without_the_key() {
    let h = H::new().await;
    h.put_file(
        DISCOVERY,
        r#"{"providers": {"keep": {"baseUrl": "https://keep.example.test/v1"}}}"#,
    )
    .await;
    let s = h.session(&h.owner, true).await;
    let out = ok(h
        .act(
            &s,
            "workspace.discovery_providers.set",
            json!({"id": "lab", "provider": lab_entry(), "api_key": SECRET}),
        )
        .await);
    assert_eq!(out["key_secret"], "provider.lab");
    let file: Value = serde_json::from_str(&h.file(DISCOVERY).await.unwrap().content).unwrap();
    assert_eq!(
        file["providers"]["keep"]["baseUrl"],
        "https://keep.example.test/v1"
    );
    assert_eq!(file["providers"]["lab"]["name"], "Lab");
    assert!(!file.to_string().contains(SECRET));
    assert!(h.file("models.json").await.is_none());
    let stored =
        h.db.get_secret_value(SecretScope::Workspace, Some(&h.ws), "provider.lab")
            .await
            .unwrap();
    assert_eq!(stored.as_deref(), Some(SECRET.as_bytes()));
    let rows = h.records().await;
    assert_eq!(rows[0].target, "workspace:discovery_provider:lab");
    assert!(!format!("{rows:?}").contains(SECRET));
    let list = ok(h
        .act(&s, "workspace.discovery_providers.list", json!({}))
        .await);
    let items = list["providers"].as_array().unwrap();
    assert_eq!(items.len(), 2);
    let lab = items.iter().find(|i| i["id"] == "lab").unwrap();
    assert_eq!(lab["key_secret_set"], true);
    assert!(!list.to_string().contains(SECRET));
}

#[tokio::test]
async fn a_discovery_provider_dialog_has_the_id_the_url_and_the_key_name_but_no_key() {
    let h = H::new().await;
    let s = h.shared(&h.owner).await;
    let (r, text) = h
        .confirm(
            &h.owner,
            &s,
            "workspace.discovery_providers.set",
            json!({"id": "lab", "provider": lab_entry(), "api_key": SECRET}),
            true,
        )
        .await;
    ok(r);
    for want in [
        "discovery provider lab",
        DISCOVERY,
        "https://lab.example.test/v1",
        "provider.lab",
    ] {
        assert!(text.contains(want), "{want}: {text}");
    }
    assert!(!text.contains(SECRET), "{text}");
    // A denied call changes nothing.
    let (r, _) = h
        .confirm(
            &h.owner,
            &s,
            "workspace.discovery_providers.delete",
            json!({"id": "lab"}),
            false,
        )
        .await;
    assert_eq!(code(&r), "denied");
    assert!(h.file(DISCOVERY).await.unwrap().content.contains("lab"));
}

#[tokio::test]
async fn a_discovery_entry_cannot_hold_a_key_or_a_bad_url() {
    let h = H::new().await;
    let s = h.session(&h.owner, true).await;
    for provider in [
        json!({"baseUrl": "https://a.example.test", "key": SECRET}),
        json!({"baseUrl": "https://a.example.test", "apiKey": SECRET}),
        json!({"baseUrl": format!("https://u:{SECRET}@a.example.test")}),
        json!({"baseUrl": format!("https://a.example.test/v1?api_key={SECRET}")}),
        json!({"baseUrl": "https://a.example.test", "headers": {"Authorization": SECRET}}),
        json!({"api": "openai-completions"}),
        json!({"baseUrl": "ftp://a.example.test"}),
        json!({"baseUrl": "https://a.example.test", "exclude": "x"}),
        json!({"baseUrl": format!("https://a.example.test/v1?sig={SECRET}")}),
        json!({"baseUrl": format!("https://a.example.test/v1#{SECRET}")}),
        json!("text"),
    ] {
        let r = h
            .act(
                &s,
                "workspace.discovery_providers.set",
                json!({"id": "lab", "provider": provider}),
            )
            .await;
        assert_eq!(code(&r), "invalid_input", "{provider}");
        assert!(!format!("{r:?}").contains(SECRET), "{provider}");
    }
    assert!(h.file(DISCOVERY).await.is_none());
    // The placeholder for a server with no key is allowed.
    ok(h.act(
        &s,
        "workspace.discovery_providers.set",
        json!({"id": "lab", "provider": {"baseUrl": "http://a.example.test", "key": "none"}}),
    )
    .await);
}

#[tokio::test]
async fn a_provider_id_is_in_models_json_or_in_the_discovery_file_not_both() {
    let h = H::new().await;
    h.put_file(
        "models.json",
        r#"{"providers": {"hand": {"baseUrl": "http://a.example.test"}}}"#,
    )
    .await;
    let s = h.session(&h.owner, true).await;
    let r = h
        .act(
            &s,
            "workspace.discovery_providers.set",
            json!({"id": "hand", "provider": lab_entry()}),
        )
        .await;
    assert_eq!(code(&r), "invalid_input");
    ok(h.act(
        &s,
        "workspace.discovery_providers.set",
        json!({"id": "lab", "provider": lab_entry()}),
    )
    .await);
    let r = h
        .act(
            &s,
            "workspace.providers.set",
            json!({"id": "lab", "provider": {"baseUrl": "http://a.example.test"}}),
        )
        .await;
    assert_eq!(code(&r), "invalid_input");
    // A delete in one area never removes the entry or the key of the other area.
    h.db.put_secret(SecretScope::Workspace, Some(&h.ws), "provider.hand", b"k")
        .await
        .unwrap();
    for action in ["workspace.discovery_providers.delete"] {
        let r = h.act(&s, action, json!({"id": "hand"})).await;
        assert_eq!(code(&r), "not_found");
    }
    let r = h
        .act(&s, "workspace.providers.delete", json!({"id": "lab"}))
        .await;
    assert_eq!(code(&r), "not_found");
    assert_eq!(h.secret_names().await, vec!["provider.hand".to_owned()]);
}

#[tokio::test]
async fn a_discovery_provider_delete_removes_the_entry_and_the_key() {
    let h = H::new().await;
    let s = h.session(&h.owner, true).await;
    ok(h.act(
        &s,
        "workspace.discovery_providers.set",
        json!({"id": "lab", "provider": lab_entry(), "api_key": SECRET}),
    )
    .await);
    let out = ok(h
        .act(
            &s,
            "workspace.discovery_providers.delete",
            json!({"id": "lab"}),
        )
        .await);
    assert_eq!(out["key_secret_deleted"], "provider.lab");
    let file: Value = serde_json::from_str(&h.file(DISCOVERY).await.unwrap().content).unwrap();
    assert!(file["providers"].get("lab").is_none());
    assert!(h.secret_names().await.is_empty());
    let r = h
        .act(
            &s,
            "workspace.discovery_providers.delete",
            json!({"id": "lab"}),
        )
        .await;
    assert_eq!(code(&r), "not_found");
}

#[tokio::test]
async fn a_discovery_provider_set_gives_a_conflict_when_a_file_or_the_key_changed() {
    let h = H::new().await;
    h.put_file(DISCOVERY, r#"{"providers": {}}"#).await;
    let s = h.shared(&h.owner).await;
    for (what, change) in [("discovery file", 0), ("models.json", 1), ("key", 2)] {
        let (r, _) = h
            .confirm_with(
                &h.owner,
                &s,
                "workspace.discovery_providers.set",
                json!({"id": "lab", "provider": lab_entry(), "api_key": SECRET}),
                true,
                || async {
                    match change {
                        0 => h.put_file(DISCOVERY, r#"{"providers": {"z": {}}}"#).await,
                        1 => h.put_file("models.json", r#"{"providers": {}}"#).await,
                        _ => {
                            h.db.put_secret(
                                SecretScope::Workspace,
                                Some(&h.ws),
                                "provider.lab",
                                b"someone-else",
                            )
                            .await
                            .unwrap();
                        }
                    }
                },
            )
            .await;
        assert_eq!(code(&r), "conflict", "{what}");
        assert!(
            !h.file(DISCOVERY).await.unwrap().content.contains("lab"),
            "{what}"
        );
    }
    // A delete and a refresh also see a changed file.
    h.put_file(
        DISCOVERY,
        &format!(r#"{{"providers": {{"lab": {}}}}}"#, lab_entry()),
    )
    .await;
    for action in ["delete", "refresh"] {
        let (r, _) = h
            .confirm_with(
                &h.owner,
                &s,
                &format!("workspace.discovery_providers.{action}"),
                json!({"id": "lab"}),
                true,
                || async {
                    h.put_file(
                        DISCOVERY,
                        &format!(r#"{{"providers": {{"lab": {}, "z": {{}}}}}}"#, lab_entry()),
                    )
                    .await
                },
            )
            .await;
        assert_eq!(code(&r), "conflict", "{action}");
    }
}

#[tokio::test]
async fn a_refresh_asks_the_model_list_and_gives_the_models_of_the_provider_only() {
    let h = H::new().await;
    h.put_file(
        DISCOVERY,
        &format!(
            r#"{{"providers": {{"lab": {{"baseUrl": "https://u:{SECRET}@lab.example.test:8443/v1?token=x"}}}}}}"#
        ),
    )
    .await;
    let model = |provider: &str, id: &str| perry_protocol::ModelInfo {
        provider: provider.to_owned(),
        id: id.to_owned(),
        name: id.to_owned(),
        reasoning: false,
        thinking_levels: vec!["off".to_owned()],
        input: vec!["text".to_owned()],
    };
    h.runner.set_models(vec![
        model("lab", "m-a"),
        model("other", "m-b"),
        model("lab", "m-c"),
    ]);
    let s = h.shared(&h.owner).await;
    let (r, text) = h
        .confirm(
            &h.owner,
            &s,
            "workspace.discovery_providers.refresh",
            json!({"id": "lab"}),
            true,
        )
        .await;
    let out = ok(r);
    assert_eq!(out["model_count"], 2);
    assert_eq!(out["models"][0]["id"], "m-a");
    assert_eq!(out["models"][1]["id"], "m-c");
    assert!(text.contains("https://lab.example.test:8443"), "{text}");
    for leak in [SECRET, "u:", "token="] {
        assert!(
            !text.contains(leak) && !out.to_string().contains(leak),
            "{leak}"
        );
    }
    let rows = h.records().await;
    assert_eq!(rows[0].target, "workspace:discovery_provider:lab");
    // An id that is not in the file is not found, before a question.
    let r = h
        .act(
            &s,
            "workspace.discovery_providers.refresh",
            json!({"id": "nope"}),
        )
        .await;
    assert_eq!(code(&r), "not_found");
}

#[tokio::test]
async fn files_read_and_list_hide_the_credentials_of_the_discovery_file() {
    let h = H::new().await;
    h.put_file(
        DISCOVERY,
        &format!(
            r#"{{"providers": {{"lab": {{"baseUrl": "https://u:{SECRET}@lab.example.test", "key": "{SECRET}", "headers": {{"X-Api-Key": "{SECRET}"}}}}}}}}"#
        ),
    )
    .await;
    let s = h.session(&h.owner, true).await;
    let read = ok(h
        .act(&s, "workspace.files.read", json!({"path": DISCOVERY}))
        .await);
    assert!(!read.to_string().contains(SECRET), "{read}");
    assert_eq!(read["redacted"], true);
    let list = ok(h
        .act(&s, "workspace.discovery_providers.list", json!({}))
        .await);
    assert!(!list.to_string().contains(SECRET), "{list}");
    // A hand-written file with a key in an unknown query name is hidden too.
    h.put_file(
        DISCOVERY,
        &format!(r#"{{"providers": {{"lab": {{"baseUrl": "https://lab.example.test/v1?sig={SECRET}"}}}}}}"#),
    )
    .await;
    let read = ok(h
        .act(&s, "workspace.files.read", json!({"path": DISCOVERY}))
        .await);
    assert!(!read.to_string().contains(SECRET), "{read}");
    let list = ok(h
        .act(&s, "workspace.discovery_providers.list", json!({}))
        .await);
    assert!(!list.to_string().contains(SECRET), "{list}");
    // A file that is not JSON is not shown, and it cannot be written.
    h.put_file(DISCOVERY, &format!("not json {SECRET}")).await;
    let r = h
        .act(&s, "workspace.files.read", json!({"path": DISCOVERY}))
        .await;
    assert!(!format!("{r:?}").contains(SECRET));
    let r = h
        .act(
            &s,
            "workspace.files.write",
            json!({"path": DISCOVERY, "content": "not json"}),
        )
        .await;
    assert_eq!(code(&r), "invalid_input");
}

#[tokio::test]
async fn a_shared_session_confirms_each_discovery_change_and_reads_are_free() {
    let h = H::new().await;
    let s = h.shared(&h.owner).await;
    ok(h.act(&s, "workspace.discovery_providers.list", json!({}))
        .await);
    // No confirmation answer: the call waits. Check that a dialog opens for a set.
    let task = h.act_task(
        &s,
        "workspace.discovery_providers.set",
        json!({"id": "lab", "provider": lab_entry()}),
    );
    let ids = h.wait_open(&s).await;
    assert!(h.file(DISCOVERY).await.is_none());
    h.answer(&h.owner, &s, &ids[0], false).await;
    assert_eq!(code(&task.await.unwrap()), "denied");
}

#[tokio::test]
async fn instance_discovery_providers_use_the_global_layer() {
    let h = H::new().await;
    let s = h.session(&h.admin, true).await;
    let (r, _) = h
        .confirm(
            &h.admin,
            &s,
            "instance.discovery_providers.set",
            json!({"id": "lab", "provider": lab_entry(), "api_key": SECRET}),
            true,
        )
        .await;
    assert_eq!(ok(r)["key_secret"], "provider.lab");
    let row =
        h.db.get_config_file(ConfigScope::Global, None, DISCOVERY)
            .await
            .unwrap()
            .unwrap();
    assert!(row.content.contains("lab.example.test") && !row.content.contains(SECRET));
    assert!(h.file(DISCOVERY).await.is_none());
    let list = ok(h
        .act(&s, "instance.discovery_providers.list", json!({}))
        .await);
    assert_eq!(list["providers"][0]["id"], "lab");
    assert!(!list.to_string().contains(SECRET));
    let (r, _) = h
        .confirm(
            &h.admin,
            &s,
            "instance.discovery_providers.delete",
            json!({"id": "lab"}),
            true,
        )
        .await;
    assert_eq!(ok(r)["key_secret_deleted"], "provider.lab");
    // A shared session has no instance access.
    let shared = h.shared(&h.owner).await;
    let r = h
        .act(&shared, "instance.discovery_providers.list", json!({}))
        .await;
    assert_eq!(code(&r), "forbidden");
}

// ---- the whole record ----

#[tokio::test]
async fn no_record_dialog_or_answer_has_the_secret_in_any_area() {
    let h = H::new().await;
    let s = h.shared(&h.owner).await;
    let mut seen = String::new();
    for (action, args) in [
        (
            "workspace.secrets.set",
            json!({"name": "git.a.test", "value": SECRET}),
        ),
        (
            "workspace.providers.set",
            json!({"id": "lab", "provider": {"baseUrl": "http://a.example.test"}, "api_key": SECRET}),
        ),
        (
            "workspace.env.set",
            json!({"name": "TOKEN_X", "value": SECRET}),
        ),
    ] {
        let (r, text) = h.confirm(&h.owner, &s, action, args, true).await;
        seen.push_str(&format!("{text} {:?}", ok(r)));
    }
    seen.push_str(&format!("{:?}", h.records().await));
    // The value is in the secret store and in the env row. It is not in a message.
    assert!(!seen.contains(SECRET), "{seen}");
    assert_eq!(h.state.agent_confirms.open_ids(s.parse().unwrap()).len(), 0);
    assert_eq!(
        h.db.get_session(&s).await.unwrap().unwrap().status,
        SessionStatus::Running
    );
}

// ---- the findings of the review ----

#[tokio::test]
async fn a_file_read_hides_the_keys_of_settings_and_models_files() {
    let h = H::new().await;
    h.put_file(
        "models.json",
        &format!(
            r#"{{"providers": {{"x": {{"apiKey": "{SECRET}", "headers": {{"Authorization": "{SECRET}"}},
            "baseUrl": "https://user:{SECRET}@a.example.test/v1?token={SECRET}"}}}}}}"#
        ),
    )
    .await;
    h.put_file(
        "settings.json",
        &format!(r#"{{"apiKeyHelper": "{SECRET}", "defaultModel": "m"}}"#),
    )
    .await;
    let s = h.shared(&h.ann).await;
    for path in ["models.json", "settings.json"] {
        let out = ok(h
            .act(&s, "workspace.files.read", json!({"path": path}))
            .await);
        assert!(!out.to_string().contains(SECRET), "{path}: {out}");
        assert_eq!(out["redacted"], true);
    }
    // A file without a key is returned as it is.
    h.put_file("settings.json", "{\"defaultModel\": \"m\"}")
        .await;
    let out = ok(h
        .act(&s, "workspace.files.read", json!({"path": "settings.json"}))
        .await);
    assert_eq!(out["content"], "{\"defaultModel\": \"m\"}");
    assert!(out.get("redacted").is_none());
    // A key file that is not JSON is not shown at all.
    h.put_file("models.json", &format!("{{\"apiKey\": \"{SECRET}\""))
        .await;
    let r = h
        .act(&s, "workspace.files.read", json!({"path": "models.json"}))
        .await;
    assert_eq!(code(&r), "invalid_input");
    assert!(!message(&r).contains(SECRET));
    // Other files are not changed.
    h.put_file("AGENTS.md", &format!("note {SECRET}\n")).await;
    let out = ok(h
        .act(&s, "workspace.files.read", json!({"path": "AGENTS.md"}))
        .await);
    assert!(out["content"].as_str().unwrap().contains(SECRET));
}

#[tokio::test]
async fn a_provider_url_cannot_hold_credentials_and_the_list_hides_them() {
    let h = H::new().await;
    let s = h.session(&h.owner, true).await;
    for url in [
        format!("https://user:{SECRET}@a.example.test/v1"),
        format!("https://a.example.test/v1?api_key={SECRET}"),
        format!("https://{SECRET}@a.example.test/v1"),
    ] {
        let r = h
            .act(
                &s,
                "workspace.providers.set",
                json!({"id": "lab", "provider": {"baseUrl": url, "models": [{"id": "m", "url": url}]}}),
            )
            .await;
        assert_eq!(code(&r), "invalid_input", "{url}");
        assert!(!message(&r).contains(SECRET));
    }
    // An old file with such a URL is hidden in the list.
    h.put_file(
        "models.json",
        &format!(
            r#"{{"providers": {{"old": {{"baseUrl": "https://u:{SECRET}@a.example.test/v1"}}}}}}"#
        ),
    )
    .await;
    let list = ok(h.act(&s, "workspace.providers.list", json!({})).await);
    assert!(!list.to_string().contains(SECRET), "{list}");
    // A plain URL is fine.
    ok(h.act(
        &s,
        "workspace.providers.set",
        json!({"id": "lab", "provider": {"baseUrl": "https://a.example.test/v1"}}),
    )
    .await);
}

#[tokio::test]
async fn a_dialog_never_shows_the_raw_text_of_an_invalid_key_file() {
    let h = H::new().await;
    let s = h.shared(&h.ann).await;
    // A write of invalid JSON to a key file fails before a question.
    let r = h
        .act(
            &s,
            "workspace.files.write",
            json!({"path": "models.json", "content": format!("{{\"apiKey\": \"{SECRET}\"")}),
        )
        .await;
    assert_eq!(code(&r), "invalid_input");
    assert!(!message(&r).contains(SECRET));
    // An old file that is not JSON is not shown in the dialog of a replace.
    h.put_file("models.json", &format!("{{\"apiKey\": \"{SECRET}\""))
        .await;
    let (r, text) = h
        .confirm(
            &h.ann,
            &s,
            "workspace.files.write",
            json!({"path": "models.json", "content": "{\"providers\": {}}\n"}),
            false,
        )
        .await;
    assert_eq!(code(&r), "denied");
    assert!(!text.contains(SECRET), "{text}");
    assert!(text.contains("not shown"), "{text}");
}

// ---- SSH keys (WI-168) ----

/// The private key text of the first key of a level, as the database stores it. A test uses it
/// to look for a leak.
async fn private_key_of(h: &H, scope: SecretScope, owner: Option<&str>) -> String {
    let rows = h.db.list_ssh_keys(scope, owner).await.unwrap();
    let bytes = h.db.ssh_private_key(&rows[0]).await.unwrap().unwrap();
    String::from_utf8(bytes).unwrap()
}

/// A piece of the private key that is not in a public line: the body of the key.
fn key_body(private: &str) -> String {
    private
        .lines()
        .find(|l| l.len() > 20 && !l.starts_with("-----"))
        .expect("a body line")
        .to_owned()
}

#[tokio::test]
async fn a_workspace_key_is_generated_with_a_question_and_the_answer_has_the_public_key_only() {
    let h = H::new().await;
    let s = h.shared(&h.owner).await;
    let (r, text) = h
        .confirm(
            &h.owner,
            &s,
            "workspace.ssh_keys.generate",
            json!({"name": "deploy"}),
            true,
        )
        .await;
    let out = ok(r);
    assert!(
        text.contains("deploy") && text.contains("no passphrase"),
        "{text}"
    );
    assert!(text.contains("workspace"), "{text}");
    let public = out["key"]["public_key"].as_str().unwrap();
    assert!(public.starts_with("ssh-ed25519 "), "{public}");
    assert_eq!(out["key"]["has_passphrase"], false);
    assert_eq!(out["key"]["scope"], "workspace");
    // No private key anywhere.
    let private = private_key_of(&h, SecretScope::Workspace, Some(&h.ws)).await;
    assert!(private.contains("PRIVATE KEY"));
    let body = key_body(&private);
    let rows = h.records().await;
    for seen in [out.to_string(), text.clone(), format!("{rows:?}")] {
        assert!(
            !seen.contains(&body) && !seen.contains("PRIVATE KEY"),
            "{seen}"
        );
    }
    assert_eq!(rows[0].target, "workspace:ssh_key:deploy");
    // The list has public data only.
    let list = ok(h.act(&s, "workspace.ssh_keys.list", json!({})).await);
    assert_eq!(list["keys"][0]["name"], "deploy");
    assert!(!list.to_string().contains(&body));
    // A second key with the same name is refused before a question.
    let r = h
        .act(&s, "workspace.ssh_keys.generate", json!({"name": "deploy"}))
        .await;
    assert_eq!(code(&r), "conflict");
    assert!(message(&r).contains("never replaces"), "{r:?}");
}

#[tokio::test]
async fn a_tool_call_cannot_import_a_key_or_give_a_passphrase() {
    let h = H::new().await;
    let s = h.session(&h.owner, true).await;
    // No row for an import, at any level.
    for action in [
        "workspace.ssh_keys.import",
        "instance.ssh_keys.import",
        "user.ssh_keys.import",
    ] {
        let r = h
            .act(&s, action, json!({"name": "k", "private_key": SECRET}))
            .await;
        assert_eq!(code(&r), "invalid_input", "{action}");
        assert!(!message(&r).contains(SECRET));
    }
    // A passphrase or a private key is an unknown argument. The error does not show it.
    for args in [
        json!({"name": "k", "passphrase": SECRET}),
        json!({"name": "k", "private_key": SECRET}),
        json!({"name": "k", "extra": SECRET}),
        json!({"name": 7}),
    ] {
        let r = h.act(&s, "workspace.ssh_keys.generate", args).await;
        assert_eq!(code(&r), "invalid_input", "{r:?}");
        assert!(!message(&r).contains(SECRET), "{r:?}");
    }
    // A bad name.
    for name in ["", "-a", "a b", "a/b"] {
        let r = h
            .act(&s, "workspace.ssh_keys.generate", json!({"name": name}))
            .await;
        assert_eq!(code(&r), "invalid_input", "{name}");
    }
    assert!(
        h.db.list_ssh_keys(SecretScope::Workspace, Some(&h.ws))
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn a_key_delete_asks_and_checks_the_key_again() {
    let h = H::new().await;
    let s = h.shared(&h.owner).await;
    let (r, _) = h
        .confirm(
            &h.owner,
            &s,
            "workspace.ssh_keys.generate",
            json!({"name": "a"}),
            true,
        )
        .await;
    ok(r);
    let before = ok(h.act(&s, "workspace.ssh_keys.list", json!({})).await);
    let fingerprint = before["keys"][0]["fingerprint"]
        .as_str()
        .unwrap()
        .to_owned();
    // A denied delete changes nothing, and the dialog names the key and its fingerprint.
    let (r, text) = h
        .confirm(
            &h.owner,
            &s,
            "workspace.ssh_keys.delete",
            json!({"name": "a"}),
            false,
        )
        .await;
    assert_eq!(code(&r), "denied");
    assert!(
        text.contains(&fingerprint) && text.contains("ssh-ed25519"),
        "{text}"
    );
    assert_eq!(
        h.db.list_ssh_keys(SecretScope::Workspace, Some(&h.ws))
            .await
            .unwrap()
            .len(),
        1
    );
    // A key that another key replaced during the wait gives a conflict.
    let (r, _) = h
        .confirm_with(
            &h.owner,
            &s,
            "workspace.ssh_keys.delete",
            json!({"name": "a"}),
            true,
            || async {
                h.db.delete_ssh_key(SecretScope::Workspace, Some(&h.ws), "a")
                    .await
                    .unwrap();
                let (st, v) = h
                    .call(
                        &h.owner,
                        Method::POST,
                        &format!("/workspaces/{}/ssh-keys/generate", h.ws),
                        Some(json!({"name": "a"})),
                    )
                    .await;
                assert_eq!(st, StatusCode::CREATED, "{v}");
            },
        )
        .await;
    assert_eq!(code(&r), "conflict");
    assert_eq!(
        h.db.list_ssh_keys(SecretScope::Workspace, Some(&h.ws))
            .await
            .unwrap()
            .len(),
        1
    );
    // A delete that is right works. A missing key is not found.
    let (r, _) = h
        .confirm(
            &h.owner,
            &s,
            "workspace.ssh_keys.delete",
            json!({"name": "a"}),
            true,
        )
        .await;
    assert_eq!(ok(r)["deleted"], "a");
    assert!(
        h.db.list_ssh_keys(SecretScope::Workspace, Some(&h.ws))
            .await
            .unwrap()
            .is_empty()
    );
    let r = h
        .act(&s, "workspace.ssh_keys.delete", json!({"name": "a"}))
        .await;
    assert_eq!(code(&r), "not_found");
}

#[tokio::test]
async fn an_editor_cannot_use_the_workspace_keys() {
    let h = H::new().await;
    let s = h.session(&h.ann, true).await;
    for (action, args) in [
        ("workspace.ssh_keys.list", json!({})),
        ("workspace.ssh_keys.generate", json!({"name": "k"})),
        ("workspace.ssh_keys.delete", json!({"name": "k"})),
    ] {
        let r = h.act(&s, action, args).await;
        assert_eq!(code(&r), "forbidden", "{action}");
    }
}

#[tokio::test]
async fn a_user_key_works_in_a_private_session_of_that_user_only() {
    let h = H::new().await;
    // A shared session: the level is `no`, for a read and for a change.
    let shared = h.shared(&h.ann).await;
    for (action, args) in [
        ("user.ssh_keys.list", json!({})),
        ("user.ssh_keys.generate", json!({"name": "mine"})),
        ("user.ssh_keys.delete", json!({"name": "mine"})),
    ] {
        let r = h.act(&shared, action, args).await;
        assert_eq!(code(&r), "forbidden", "{action}");
        assert!(message(&r).contains("shared session"), "{r:?}");
    }
    assert!(
        h.db.list_ssh_keys(SecretScope::User, Some(&h.ann))
            .await
            .unwrap()
            .is_empty()
    );
    // A private session: free, no question. The key belongs to the owner of the session.
    let s = h.session(&h.ann, true).await;
    let out = ok(h
        .act(&s, "user.ssh_keys.generate", json!({"name": "mine"}))
        .await);
    assert_eq!(out["key"]["scope"], "user");
    assert!(
        out["key"]["public_key"]
            .as_str()
            .unwrap()
            .starts_with("ssh-ed25519 ")
    );
    let private = private_key_of(&h, SecretScope::User, Some(&h.ann)).await;
    let body = key_body(&private);
    assert!(!out.to_string().contains(&body));
    assert!(
        h.db.list_ssh_keys(SecretScope::User, Some(&h.owner))
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        h.db.list_ssh_keys(SecretScope::Workspace, Some(&h.ws))
            .await
            .unwrap()
            .is_empty()
    );
    let list = ok(h.act(&s, "user.ssh_keys.list", json!({})).await);
    assert_eq!(list["keys"][0]["name"], "mine");
    // Another user does not see this key.
    let other = h.session(&h.owner, true).await;
    let list = ok(h.act(&other, "user.ssh_keys.list", json!({})).await);
    assert!(list["keys"].as_array().unwrap().is_empty());
    let r = h
        .act(&other, "user.ssh_keys.delete", json!({"name": "mine"}))
        .await;
    assert_eq!(code(&r), "not_found");
    // The record has the name and no key.
    let rows = h.records().await;
    assert!(
        rows.iter()
            .any(|r| r.target == "user:ssh_key:mine" && r.level == "free")
    );
    assert!(!format!("{rows:?}").contains(&body));
    // Delete.
    ok(h.act(&s, "user.ssh_keys.delete", json!({"name": "mine"}))
        .await);
    assert!(
        h.db.list_ssh_keys(SecretScope::User, Some(&h.ann))
            .await
            .unwrap()
            .is_empty()
    );
    // The scope user has no other area.
    let r = h.act(&s, "user.files.list", json!({})).await;
    assert_eq!(code(&r), "invalid_input");
    let r = h.act(&s, "user.dotfiles.list", json!({})).await;
    assert_eq!(code(&r), "invalid_input");
}

#[tokio::test]
async fn an_instance_key_needs_an_admin_in_a_private_session_and_a_question() {
    let h = H::new().await;
    let shared = h.session(&h.ann, false).await;
    h.prompt(&shared, &h.admin).await;
    for action in ["instance.ssh_keys.list", "instance.ssh_keys.generate"] {
        let r = h.act(&shared, action, json!({"name": "k"})).await;
        assert_eq!(code(&r), "forbidden", "{action}");
    }
    let s = h.session(&h.admin, true).await;
    let (r, text) = h
        .confirm(
            &h.admin,
            &s,
            "instance.ssh_keys.generate",
            json!({"name": "all"}),
            true,
        )
        .await;
    let out = ok(r);
    assert!(text.contains("instance"), "{text}");
    assert_eq!(out["key"]["scope"], "global");
    let list = ok(h.act(&s, "instance.ssh_keys.list", json!({})).await);
    assert_eq!(list["keys"][0]["name"], "all");
    assert!(
        h.db.list_ssh_keys(SecretScope::Workspace, Some(&h.ws))
            .await
            .unwrap()
            .is_empty()
    );
    let (r, _) = h
        .confirm(
            &h.admin,
            &s,
            "instance.ssh_keys.delete",
            json!({"name": "all"}),
            true,
        )
        .await;
    ok(r);
    assert!(
        h.db.list_ssh_keys(SecretScope::Global, None)
            .await
            .unwrap()
            .is_empty()
    );
    // A non-admin in a private session has no right.
    let s = h.session(&h.owner, true).await;
    let r = h.act(&s, "instance.ssh_keys.list", json!({})).await;
    assert_eq!(code(&r), "forbidden");
}

// ---- dotfiles (WI-168) ----

impl H {
    async fn dotfile(&self, path: &str) -> Option<crate::db::DotfileRow> {
        self.db.get_dotfile(Some(&self.ws), path).await.unwrap()
    }

    async fn put_dotfile(&self, path: &str, content: &str) {
        self.db
            .put_dotfile_if(
                Some(&self.ws),
                path,
                Some(content),
                &self.owner,
                crate::db::Precondition::None,
            )
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn a_dotfile_write_shows_a_diff_and_the_list_has_no_content() {
    let h = H::new().await;
    h.put_dotfile(".bashrc", "alias a=b\nalias c=d\n").await;
    let s = h.shared(&h.owner).await;
    let (r, text) = h
        .confirm(
            &h.owner,
            &s,
            "workspace.dotfiles.write",
            json!({"path": ".bashrc", "content": "alias a=b\nalias c=e\n"}),
            true,
        )
        .await;
    let out = ok(r);
    assert!(
        text.contains("Workspace dotfile: .bashrc (change)"),
        "{text}"
    );
    assert!(
        text.contains("- alias c=d") && text.contains("+ alias c=e"),
        "{text}"
    );
    assert_eq!(out["path"], ".bashrc");
    assert_eq!(
        h.dotfile(".bashrc").await.unwrap().content.as_deref(),
        Some("alias a=b\nalias c=e\n")
    );
    // A new file.
    let (r, text) = h
        .confirm(
            &h.owner,
            &s,
            "workspace.dotfiles.write",
            json!({"path": ".config/app/a.toml", "content": "x = 1\n"}),
            true,
        )
        .await;
    ok(r);
    assert!(text.contains("(new file)"), "{text}");
    // The list has paths and sizes, never a content.
    let list = ok(h.act(&s, "workspace.dotfiles.list", json!({})).await);
    assert_eq!(list["files"].as_array().unwrap().len(), 2);
    assert!(!list.to_string().contains("alias"), "{list}");
    assert_eq!(list["effective"].as_array().unwrap().len(), 2);
    let read = ok(h
        .act(
            &s,
            "workspace.dotfiles.read",
            json!({"path": ".config/app/a.toml"}),
        )
        .await);
    assert_eq!(read["content"], "x = 1\n");
    // The record has the path.
    let rows = h.records().await;
    assert_eq!(rows[0].target, "workspace:dotfile:.bashrc");
    // A denied write changes nothing.
    let (r, _) = h
        .confirm(
            &h.owner,
            &s,
            "workspace.dotfiles.write",
            json!({"path": ".bashrc", "content": "none\n"}),
            false,
        )
        .await;
    assert_eq!(code(&r), "denied");
    assert_eq!(
        h.dotfile(".bashrc").await.unwrap().content.as_deref(),
        Some("alias a=b\nalias c=e\n")
    );
}

#[tokio::test]
async fn a_private_session_writes_a_dotfile_without_a_question() {
    let h = H::new().await;
    let s = h.session(&h.owner, true).await;
    ok(h.act(
        &s,
        "workspace.dotfiles.write",
        json!({"path": ".gitconfig", "content": "[core]\n\teditor = vi\n"}),
    )
    .await);
    assert!(h.dotfile(".gitconfig").await.is_some());
    ok(h.act(
        &s,
        "workspace.dotfiles.delete",
        json!({"path": ".gitconfig"}),
    )
    .await);
    assert!(h.dotfile(".gitconfig").await.is_none());
}

#[tokio::test]
async fn a_dotfile_that_changed_during_the_wait_gives_a_conflict() {
    let h = H::new().await;
    h.put_dotfile(".bashrc", "one\n").await;
    let s = h.shared(&h.owner).await;
    // Changed.
    let (r, _) = h
        .confirm_with(
            &h.owner,
            &s,
            "workspace.dotfiles.write",
            json!({"path": ".bashrc", "content": "two\n"}),
            true,
            || async { h.put_dotfile(".bashrc", "other\n").await },
        )
        .await;
    assert_eq!(code(&r), "conflict");
    assert_eq!(
        h.dotfile(".bashrc").await.unwrap().content.as_deref(),
        Some("other\n")
    );
    // Created during the wait.
    let (r, _) = h
        .confirm_with(
            &h.owner,
            &s,
            "workspace.dotfiles.write",
            json!({"path": ".zshrc", "content": "two\n"}),
            true,
            || async { h.put_dotfile(".zshrc", "other\n").await },
        )
        .await;
    assert_eq!(code(&r), "conflict");
    assert_eq!(
        h.dotfile(".zshrc").await.unwrap().content.as_deref(),
        Some("other\n")
    );
    // A delete of a file that changed.
    let (r, _) = h
        .confirm_with(
            &h.owner,
            &s,
            "workspace.dotfiles.delete",
            json!({"path": ".bashrc"}),
            true,
            || async { h.put_dotfile(".bashrc", "third\n").await },
        )
        .await;
    assert_eq!(code(&r), "conflict");
    assert!(h.dotfile(".bashrc").await.is_some());
    // A delete that is right works. A missing file is not found.
    let (r, text) = h
        .confirm(
            &h.owner,
            &s,
            "workspace.dotfiles.delete",
            json!({"path": ".bashrc"}),
            true,
        )
        .await;
    ok(r);
    assert!(text.contains("(delete)"), "{text}");
    let r = h
        .act(&s, "workspace.dotfiles.delete", json!({"path": ".bashrc"}))
        .await;
    assert_eq!(code(&r), "not_found");
}

#[tokio::test]
async fn a_dotfile_path_is_checked_and_a_case_variant_is_refused() {
    let h = H::new().await;
    let s = h.session(&h.owner, true).await;
    for path in [
        "",
        "../x",
        "/abs",
        ".config/gh/hosts.yml",
        ".perry/x",
        "a\\b",
    ] {
        let r = h
            .act(
                &s,
                "workspace.dotfiles.write",
                json!({"path": path, "content": "x"}),
            )
            .await;
        assert_eq!(code(&r), "invalid_input", "{path}");
    }
    let r = h
        .act(
            &s,
            "workspace.dotfiles.write",
            json!({"path": ".a", "content": "x\0"}),
        )
        .await;
    assert_eq!(code(&r), "invalid_input");
    h.put_dotfile(".Bashrc", "x\n").await;
    let r = h
        .act(
            &s,
            "workspace.dotfiles.write",
            json!({"path": ".bashrc", "content": "y\n"}),
        )
        .await;
    assert_eq!(code(&r), "conflict");
    assert!(message(&r).contains(".Bashrc"), "{r:?}");
    // A delete by another case deletes the stored spelling.
    ok(
        h.act(&s, "workspace.dotfiles.delete", json!({"path": ".bashrc"}))
            .await,
    );
    assert!(h.dotfile(".Bashrc").await.is_none());
}

#[tokio::test]
async fn an_editor_cannot_use_dotfiles() {
    let h = H::new().await;
    h.put_dotfile(".bashrc", "x\n").await;
    {
        let s = h.session(&h.ann, true).await;
        for (action, args) in [
            ("workspace.dotfiles.list", json!({})),
            ("workspace.dotfiles.read", json!({"path": ".bashrc"})),
            (
                "workspace.dotfiles.write",
                json!({"path": ".bashrc", "content": "y\n"}),
            ),
            ("workspace.dotfiles.delete", json!({"path": ".bashrc"})),
        ] {
            let r = h.act(&s, action, args).await;
            assert_eq!(code(&r), "forbidden", "{action}");
        }
    }
}

#[tokio::test]
async fn a_unset_entry_is_listed_read_and_removed() {
    let h = H::new().await;
    h.db.put_dotfile_if(
        None,
        ".bashrc",
        Some("shared\n"),
        &h.admin,
        crate::db::Precondition::None,
    )
    .await
    .unwrap();
    h.db.put_dotfile_if(
        Some(&h.ws),
        ".bashrc",
        None,
        &h.owner,
        crate::db::Precondition::None,
    )
    .await
    .unwrap();
    let s = h.shared(&h.owner).await;
    let list = ok(h.act(&s, "workspace.dotfiles.list", json!({})).await);
    assert_eq!(list["files"][0]["unset"], true);
    assert_eq!(list["inherited"][0]["path"], ".bashrc");
    assert!(list["effective"].as_array().unwrap().is_empty());
    assert!(!list.to_string().contains("shared"), "{list}");
    let read = ok(h
        .act(&s, "workspace.dotfiles.read", json!({"path": ".bashrc"}))
        .await);
    assert_eq!(read["unset"], true);
    let (r, text) = h
        .confirm(
            &h.owner,
            &s,
            "workspace.dotfiles.delete",
            json!({"path": ".bashrc"}),
            true,
        )
        .await;
    ok(r);
    assert!(text.contains("shows again"), "{text}");
    assert!(h.dotfile(".bashrc").await.is_none());
}

#[tokio::test]
async fn the_content_of_a_file_that_can_hold_a_token_is_never_shown() {
    let h = H::new().await;
    let secret_line = format!("//registry.example.test/:_authToken={SECRET}\n");
    let s = h.shared(&h.owner).await;
    // A write of a token file: the dialog has sizes only.
    for path in [
        ".npmrc",
        ".netrc",
        "proj/.NPMRC",
        ".git-credentials",
        ".aws/credentials",
    ] {
        let (r, text) = h
            .confirm(
                &h.owner,
                &s,
                "workspace.dotfiles.write",
                json!({"path": path, "content": secret_line}),
                true,
            )
            .await;
        let out = ok(r);
        assert!(
            !text.contains(SECRET) && !out.to_string().contains(SECRET),
            "{path}: {text}"
        );
        assert!(text.contains("not shown"), "{path}: {text}");
        // A change of the file: the old and the new content are both hidden.
        let (r, text) = h
            .confirm(
                &h.owner,
                &s,
                "workspace.dotfiles.write",
                json!({"path": path, "content": format!("{secret_line}more\n")}),
                false,
            )
            .await;
        assert_eq!(code(&r), "denied");
        assert!(
            !text.contains(SECRET) && text.contains("Old:"),
            "{path}: {text}"
        );
        // A read has no content.
        let read = ok(h
            .act(&s, "workspace.dotfiles.read", json!({"path": path}))
            .await);
        assert_eq!(read["redacted"], true, "{path}");
        assert!(
            read.get("content").is_none() && !read.to_string().contains(SECRET),
            "{read}"
        );
        // A delete dialog hides it too.
        let (r, text) = h
            .confirm(
                &h.owner,
                &s,
                "workspace.dotfiles.delete",
                json!({"path": path}),
                true,
            )
            .await;
        ok(r);
        assert!(!text.contains(SECRET), "{path}: {text}");
    }
    // The list and the records have no content.
    h.put_dotfile(".npmrc", &secret_line).await;
    let list = ok(h.act(&s, "workspace.dotfiles.list", json!({})).await);
    assert!(!list.to_string().contains(SECRET), "{list}");
    let rows = h.records().await;
    assert!(!format!("{rows:?}").contains(SECRET));
}

#[tokio::test]
async fn a_private_key_block_is_hidden_in_any_path_and_a_url_user_is_masked() {
    let h = H::new().await;
    let s = h.shared(&h.owner).await;
    let block = format!(
        "-----BEGIN OPENSSH PRIVATE KEY-----\n{SECRET}\n-----END OPENSSH PRIVATE KEY-----\n"
    );
    for path in [".config/tool/notes", ".ssh/id_deploy", ".ssh/id_deploy.pem"] {
        let (r, text) = h
            .confirm(
                &h.owner,
                &s,
                "workspace.dotfiles.write",
                json!({"path": path, "content": block}),
                true,
            )
            .await;
        let out = ok(r);
        assert!(
            !text.contains(SECRET) && !out.to_string().contains(SECRET),
            "{path}: {text}"
        );
        let read = ok(h
            .act(&s, "workspace.dotfiles.read", json!({"path": path}))
            .await);
        assert_eq!(read["redacted"], true, "{path}");
        assert!(!read.to_string().contains(SECRET), "{read}");
    }
    // `.ssh/config` is shown: it has no key.
    let (r, text) = h
        .confirm(
            &h.owner,
            &s,
            "workspace.dotfiles.write",
            json!({"path": ".ssh/config", "content": "Host a\n  User git\n"}),
            true,
        )
        .await;
    ok(r);
    assert!(text.contains("User git"), "{text}");
    // A URL with a user part is masked in the dialog and in a read.
    let url_text = format!("[url \"https://user:{SECRET}@git.example.test/\"]\n\tinsteadOf = a:\n");
    let (r, text) = h
        .confirm(
            &h.owner,
            &s,
            "workspace.dotfiles.write",
            json!({"path": ".gitconfig", "content": url_text}),
            true,
        )
        .await;
    ok(r);
    assert!(
        !text.contains(SECRET) && text.contains("<redacted>@git.example.test"),
        "{text}"
    );
    let read = ok(h
        .act(&s, "workspace.dotfiles.read", json!({"path": ".gitconfig"}))
        .await);
    assert_eq!(read["redacted"], true);
    assert!(!read.to_string().contains(SECRET), "{read}");
    // A write of the masked text is refused, so a hidden value is not lost.
    let r = h
        .act(
            &s,
            "workspace.dotfiles.write",
            json!({"path": ".gitconfig", "content": read["content"]}),
        )
        .await;
    assert_eq!(code(&r), "invalid_input");
    assert!(!message(&r).contains(SECRET));
    let rows = h.records().await;
    assert!(!format!("{rows:?}").contains(SECRET));
}

#[tokio::test]
async fn an_error_about_a_dotfile_does_not_show_the_content() {
    let h = H::new().await;
    let s = h.session(&h.owner, true).await;
    for args in [
        json!({"path": ".npmrc", "content": SECRET, "extra": SECRET}),
        json!({"path": ".npmrc", "content": 5}),
        json!({"path": ".npmrc", "content": format!("{SECRET}\0")}),
        json!({"path": ".npmrc", "unset": true, "content": SECRET}),
    ] {
        let r = h.act(&s, "workspace.dotfiles.write", args).await;
        assert_eq!(code(&r), "invalid_input", "{r:?}");
        assert!(!message(&r).contains(SECRET), "{r:?}");
    }
    assert!(h.dotfile(".npmrc").await.is_none());
}

#[tokio::test]
async fn instance_dotfiles_need_an_admin_in_a_private_session() {
    let h = H::new().await;
    let shared = h.session(&h.ann, false).await;
    h.prompt(&shared, &h.admin).await;
    for (action, args) in [
        ("instance.dotfiles.list", json!({})),
        ("instance.dotfiles.read", json!({"path": ".a"})),
        (
            "instance.dotfiles.write",
            json!({"path": ".a", "content": "x"}),
        ),
    ] {
        let r = h.act(&shared, action, args).await;
        assert_eq!(code(&r), "forbidden", "{action}");
    }
    let s = h.session(&h.admin, true).await;
    let (r, text) = h
        .confirm(
            &h.admin,
            &s,
            "instance.dotfiles.write",
            json!({"path": ".gitconfig", "content": "[core]\n\teditor = vi\n"}),
            true,
        )
        .await;
    ok(r);
    assert!(
        text.contains("Instance dotfile: .gitconfig (new file)"),
        "{text}"
    );
    assert!(
        h.db.get_dotfile(None, ".gitconfig")
            .await
            .unwrap()
            .is_some()
    );
    assert!(
        h.dotfile(".gitconfig").await.is_none(),
        "not the workspace level"
    );
    let list = ok(h.act(&s, "instance.dotfiles.list", json!({})).await);
    assert_eq!(list["files"][0]["path"], ".gitconfig");
    let read = ok(h
        .act(&s, "instance.dotfiles.read", json!({"path": ".gitconfig"}))
        .await);
    assert!(read["content"].as_str().unwrap().contains("editor"));
    let (r, _) = h
        .confirm(
            &h.admin,
            &s,
            "instance.dotfiles.delete",
            json!({"path": ".gitconfig"}),
            true,
        )
        .await;
    ok(r);
    assert!(
        h.db.get_dotfile(None, ".gitconfig")
            .await
            .unwrap()
            .is_none()
    );
    // A non-admin in a private session has no right.
    let s = h.session(&h.owner, true).await;
    let r = h.act(&s, "instance.dotfiles.list", json!({})).await;
    assert_eq!(code(&r), "forbidden");
}

#[test]
fn the_masking_helpers_find_the_user_part_of_a_url() {
    let (out, masked) = super::mask_url_credentials("a https://u:p@h.test/x b ssh://git@h.test/y");
    assert!(masked);
    assert_eq!(
        out,
        "a https://<redacted>@h.test/x b ssh://<redacted>@h.test/y"
    );
    let (out, masked) = super::mask_url_credentials("https://h.test/a@b git@h.test:r");
    assert!(!masked);
    assert_eq!(out, "https://h.test/a@b git@h.test:r");
    assert!(super::secret_dotfile_path(".NpmRC"));
    assert!(super::secret_dotfile_path("a/b/.netrc"));
    assert!(super::secret_dotfile_path(".ssh/id_ed25519"));
    assert!(!super::secret_dotfile_path(".ssh/config"));
    assert!(!super::secret_dotfile_path(".ssh/id_ed25519.pub"));
    assert!(!super::secret_dotfile_path(".bashrc"));
}

#[tokio::test]
async fn nested_secret_folders_and_credential_words_hide_the_content() {
    let h = H::new().await;
    let s = h.shared(&h.owner).await;
    let token = format!("{{\"accessToken\": \"{SECRET}\"}}\n");
    for path in [
        "backup/.aws/sso/cache/a.json",
        "x/.AWS/cache/a.json",
        "a/.config/gh/b.yml",
        "a/.ssh/id_x",
    ] {
        let (r, text) = h
            .confirm(
                &h.owner,
                &s,
                "workspace.dotfiles.write",
                json!({"path": path, "content": token}),
                true,
            )
            .await;
        let out = ok(r);
        assert!(
            !text.contains(SECRET) && !out.to_string().contains(SECRET),
            "{path}: {text}"
        );
        let read = ok(h
            .act(&s, "workspace.dotfiles.read", json!({"path": path}))
            .await);
        assert_eq!(read["redacted"], true, "{path}");
        assert!(!read.to_string().contains(SECRET), "{path}");
    }
    // A credential word in an ordinary file hides it, in a dialog and in a read.
    let header = format!("[http]\n\textraheader = Authorization: Bearer {SECRET}\n");
    let (r, text) = h
        .confirm(
            &h.owner,
            &s,
            "workspace.dotfiles.write",
            json!({"path": ".gitconfig", "content": header}),
            true,
        )
        .await;
    ok(r);
    assert!(
        !text.contains(SECRET) && text.contains("not shown"),
        "{text}"
    );
    let read = ok(h
        .act(&s, "workspace.dotfiles.read", json!({"path": ".gitconfig"}))
        .await);
    assert_eq!(read["redacted"], true);
    assert!(!read.to_string().contains(SECRET), "{read}");
    // A change of that file: the old content is hidden too.
    let (r, text) = h
        .confirm(
            &h.owner,
            &s,
            "workspace.dotfiles.write",
            json!({"path": ".gitconfig", "content": "[core]\n\teditor = vi\n"}),
            false,
        )
        .await;
    assert_eq!(code(&r), "denied");
    assert!(!text.contains(SECRET), "{text}");
    let rows = h.records().await;
    assert!(!format!("{rows:?}").contains(SECRET));
}
