//! Tests of the SSH keys (WI-164): the routes, the push to the runner, the sessions that get
//! user keys, and the unlock dialog. They use the fake runner and keys that the test makes.
//! No key and no passphrase here is real.

use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::Request;
use axum::http::{Method, StatusCode};
use axum::middleware::{Next, from_fn};
use axum::response::Response;
use http_body_util::BodyExt;
use perry_protocol::runner::{RunnerRequest, RunnerResponse, RunnerSshKey};
use perry_protocol::{SessionId, Topic, WorkspaceId};
use serde_json::{Value, json};
use ssh_key::{Algorithm, LineEnding, PrivateKey};
use tower::ServiceExt;

use super::fake::{Call, FakeRunner};
use super::{ApiConfig, AppState, RunnerRequestHandler, router};
use crate::db::{Db, OidcLogin, SecretsKey};
use crate::identity::{AuthMethod, AuthenticatedUser};

const PASS: &str = "unlock phrase 5521 for the test";
const WRONG: &str = "another phrase 9080";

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
    admin: String,
    owner: String,
    ann: String,
    bob: String,
    outsider: String,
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

impl H {
    async fn new() -> Self {
        let db = Db::open_memory(SecretsKey::from_slice(&[7u8; 32]).unwrap())
            .await
            .unwrap();
        db.migrate().await.unwrap();
        let runner = Arc::new(FakeRunner::new());
        let state = AppState::new(db.clone(), runner.clone(), &ApiConfig::default());
        let app = router(state.clone()).layer(from_fn(test_auth));
        let admin = make_user(&db, "admin", true).await;
        let owner = make_user(&db, "owner", false).await;
        let ann = make_user(&db, "ann", false).await;
        let bob = make_user(&db, "bob", false).await;
        let outsider = make_user(&db, "outsider", false).await;
        let mut h = Self {
            db,
            runner,
            state,
            app,
            admin,
            owner: owner.clone(),
            ann: ann.clone(),
            bob: bob.clone(),
            outsider,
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
        for who in [&ann, &bob] {
            let (st, v) = h
                .call(
                    &owner,
                    Method::POST,
                    &format!("/workspaces/{}/members", h.ws),
                    Some(json!({"user_id": who, "role": "editor"})),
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
        if who == self.admin {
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

    fn wid(&self) -> WorkspaceId {
        self.ws.parse().unwrap()
    }

    fn ws_path(&self) -> String {
        format!("/workspaces/{}/ssh-keys", self.ws)
    }

    async fn generate(&self, who: &str, base: &str, name: &str, pass: Option<&str>) -> Value {
        let body = match pass {
            Some(p) => json!({"name": name, "passphrase": p}),
            None => json!({"name": name}),
        };
        let (st, v) = self
            .call(who, Method::POST, &format!("{base}/generate"), Some(body))
            .await;
        assert_eq!(st, StatusCode::CREATED, "{v}");
        v
    }

    async fn session(&self, who: &str, private: bool) -> String {
        let (st, v) = self
            .call(
                who,
                Method::POST,
                &format!("/projects/{}/sessions", self.project),
                Some(json!({"mode": "checkout", "model": "m0", "title": "t",
                    "private": private})),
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

    fn set_calls(&self) -> Vec<(Option<SessionId>, Vec<RunnerSshKey>)> {
        self.runner
            .calls()
            .into_iter()
            .filter_map(|c| match c {
                Call::SetSshKeys { keys, .. } => Some((None, keys)),
                Call::SetSessionSshKeys { session, keys, .. } => Some((Some(session), keys)),
                _ => None,
            })
            .collect()
    }

    async fn unlock(&self, session: &str, key_id: &str, retry: bool) -> RunnerResponse {
        self.state
            .handle(
                self.wid(),
                RunnerRequest::SshUnlock {
                    session_id: session.parse().unwrap(),
                    key_id: key_id.to_owned(),
                    retry,
                },
            )
            .await
    }

    fn unlock_task(&self, session: &str, key_id: &str) -> tokio::task::JoinHandle<RunnerResponse> {
        let state = self.state.clone();
        let ws = self.wid();
        let request = RunnerRequest::SshUnlock {
            session_id: session.parse().unwrap(),
            key_id: key_id.to_owned(),
            retry: false,
        };
        tokio::spawn(async move { state.handle(ws, request).await })
    }

    async fn wait_dialog(&self, session: &str) -> String {
        let sid: SessionId = session.parse().unwrap();
        for _ in 0..1000 {
            if let Some(id) = self.state.agent_confirms.open_ids(sid).into_iter().next() {
                return id;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("no dialog is open");
    }

    async fn reply(&self, who: &str, session: &str, id: &str, body: Value) -> (StatusCode, Value) {
        let mut body = body;
        body["request_id"] = json!(id);
        self.call(
            who,
            Method::POST,
            &format!("/sessions/{session}/ui-response"),
            Some(body),
        )
        .await
    }

    async fn key_id(
        &self,
        scope: crate::db::SecretScope,
        owner: Option<&str>,
        name: &str,
    ) -> String {
        self.db
            .list_ssh_keys(scope, owner)
            .await
            .unwrap()
            .into_iter()
            .find(|k| k.name == name)
            .unwrap()
            .id
    }
}

/// An OpenSSH private key that the test makes. With a passphrase it is encrypted.
fn made_key(passphrase: Option<&str>) -> String {
    let mut rng = rand::rngs::OsRng;
    let mut key = PrivateKey::random(&mut rng, Algorithm::Ed25519).unwrap();
    key.set_comment("someone@laptop");
    if let Some(p) = passphrase {
        key = key.encrypt(&mut rng, p).unwrap();
    }
    key.to_openssh(LineEnding::LF).unwrap().to_string()
}

fn key_body(text: &str) -> String {
    text.lines().nth(1).unwrap().to_owned()
}

// ---- key material ----

#[test]
fn a_generated_key_has_the_parts_and_a_passphrase_encrypts_it() {
    let plain = crate::ssh_keys::generate("k", None).unwrap();
    assert_eq!(plain.key_type, "ssh-ed25519");
    assert!(plain.public_key.starts_with("ssh-ed25519 "));
    assert!(plain.fingerprint.starts_with("SHA256:"));
    assert!(!plain.has_passphrase);
    assert!(
        !PrivateKey::from_openssh(&plain.private_key)
            .unwrap()
            .is_encrypted()
    );
    let locked = crate::ssh_keys::generate("k", Some(PASS)).unwrap();
    assert!(locked.has_passphrase);
    let parsed = PrivateKey::from_openssh(&locked.private_key).unwrap();
    assert!(parsed.is_encrypted());
    assert!(parsed.decrypt(WRONG).is_err());
    assert!(parsed.decrypt(PASS).is_ok());
    assert!(!locked.private_key.contains(PASS));
    assert!(!format!("{locked:?}").contains(&key_body(&locked.private_key)));
}

#[test]
fn import_reads_the_public_part_without_the_passphrase() {
    let plain = crate::ssh_keys::import(&made_key(None)).unwrap();
    assert!(!plain.has_passphrase);
    let locked_text = made_key(Some(PASS));
    let locked = crate::ssh_keys::import(&locked_text).unwrap();
    assert!(locked.has_passphrase);
    assert!(locked.public_key.starts_with("ssh-ed25519 "));
    // The comment of the key does not show.
    assert!(!locked.public_key.contains("someone@laptop"));
    assert!(!plain.public_key.contains("someone@laptop"));
    // Windows line breaks and spaces around the text are fine.
    let crlf = format!("  {}\n\n", locked_text.replace('\n', "\r\n"));
    assert_eq!(
        crate::ssh_keys::import(&crlf).unwrap().fingerprint,
        locked.fingerprint
    );
}

#[test]
fn import_refuses_other_formats_with_a_clear_text() {
    let legacy = "-----BEGIN RSA PRIVATE KEY-----\nMIIBOgIBAAJBAKj34GkxFhD90vcNLYLInFEX6Ppy1tPf9Cnzj4p4WGeKLs1Pt8Qu\n-----END RSA PRIVATE KEY-----\n";
    let err = crate::ssh_keys::import(legacy).unwrap_err();
    assert!(err.contains("OpenSSH format"), "{err}");
    assert!(err.contains("ssh-keygen -p"), "{err}");
    let public =
        "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKLsabgH5C9okWi0dh2l9GKJl x";
    assert!(
        crate::ssh_keys::import(public)
            .unwrap_err()
            .contains("public key")
    );
    assert!(crate::ssh_keys::import("").is_err());
    assert!(crate::ssh_keys::import("hello").is_err());
    let putty = "PuTTY-User-Key-File-3: ssh-ed25519\nEncryption: none\n";
    assert!(
        crate::ssh_keys::import(putty)
            .unwrap_err()
            .contains("PuTTY")
    );
    // A cut key: no END line, or a changed body.
    let good = made_key(None);
    let cut: String = good.lines().take(2).collect::<Vec<_>>().join("\n");
    assert!(crate::ssh_keys::import(&cut).is_err());
    let broken = good.replacen(&key_body(&good), "AAAA", 1);
    let err = crate::ssh_keys::import(&broken).unwrap_err();
    assert!(!err.contains("AAAA"), "an error never has the key text");
    let huge = "A".repeat(crate::ssh_keys::MAX_PRIVATE_KEY + 1);
    assert!(crate::ssh_keys::import(&huge).is_err());
}

#[test]
fn names_are_checked() {
    for ok in ["a", "deploy-key", "gh.main_2", "A1"] {
        assert!(crate::ssh_keys::check_name(ok).is_ok(), "{ok}");
    }
    for bad in [
        "",
        ".hidden",
        "-x",
        "a b",
        "a/b",
        "../x",
        &"a".repeat(65),
        "ü",
    ] {
        assert!(crate::ssh_keys::check_name(bad).is_err(), "{bad}");
    }
}

// ---- routes ----

#[tokio::test]
async fn generate_import_list_and_delete_at_the_workspace_level() {
    let h = H::new().await;
    let base = h.ws_path();
    let v = h.generate(&h.owner, &base, "deploy", None).await;
    assert_eq!(v["scope"], "workspace");
    assert_eq!(v["key_type"], "ssh-ed25519");
    assert!(
        v["public_key"]
            .as_str()
            .unwrap()
            .starts_with("ssh-ed25519 ")
    );
    assert!(v["fingerprint"].as_str().unwrap().starts_with("SHA256:"));
    assert_eq!(v["has_passphrase"], false);
    let locked = h.generate(&h.owner, &base, "locked", Some(PASS)).await;
    assert_eq!(locked["has_passphrase"], true);
    let text = made_key(Some(PASS));
    let (st, imported) = h
        .call(
            &h.owner,
            Method::POST,
            &format!("{base}/import"),
            Some(json!({"name": "mine", "private_key": text})),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "{imported}");
    assert_eq!(imported["has_passphrase"], true);
    // No answer has a private key or a passphrase.
    for answer in [&v, &locked, &imported] {
        let shown = answer.to_string();
        assert!(!shown.contains("PRIVATE KEY") && !shown.contains(&key_body(&text)));
        assert!(!shown.contains(PASS));
        assert!(answer.get("private_key").is_none());
    }
    // A member who is not an owner can read the list (public data).
    let (st, list) = h.call(&h.ann, Method::GET, &base, None).await;
    assert_eq!(st, StatusCode::OK, "{list}");
    let names: Vec<&str> = list["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|k| k["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, vec!["deploy", "locked", "mine"]);
    assert!(!list.to_string().contains("PRIVATE KEY"));
    // The same name again is a conflict. A bad name is a bad request.
    let (st, _) = h
        .call(
            &h.owner,
            Method::POST,
            &format!("{base}/generate"),
            Some(json!({"name": "deploy"})),
        )
        .await;
    assert_eq!(st, StatusCode::CONFLICT);
    let (st, _) = h
        .call(
            &h.owner,
            Method::POST,
            &format!("{base}/generate"),
            Some(json!({"name": "a b"})),
        )
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    // A bad import is a bad request, and nothing is stored.
    let (st, err) = h
        .call(
            &h.owner,
            Method::POST,
            &format!("{base}/import"),
            Some(json!({"name": "bad", "private_key": "-----BEGIN RSA PRIVATE KEY-----\nxx\n"})),
        )
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert!(err["message"].as_str().unwrap().contains("OpenSSH"));
    // Delete removes the key and its secret.
    let (st, _) = h
        .call(&h.owner, Method::DELETE, &format!("{base}/deploy"), None)
        .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let (st, _) = h
        .call(&h.owner, Method::DELETE, &format!("{base}/deploy"), None)
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let secrets =
        h.db.list_secrets(crate::db::SecretScope::Workspace, Some(&h.ws))
            .await
            .unwrap();
    assert!(!secrets.iter().any(|s| s.name == "ssh.deploy"));
    assert!(secrets.iter().any(|s| s.name == "ssh.locked"));
}

#[tokio::test]
async fn the_rights_of_each_level() {
    let h = H::new().await;
    let base = h.ws_path();
    // Workspace: editors and outsiders cannot write. An outsider cannot see the workspace.
    let (st, _) = h
        .call(
            &h.ann,
            Method::POST,
            &format!("{base}/generate"),
            Some(json!({"name": "x"})),
        )
        .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = h.call(&h.outsider, Method::GET, &base, None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = h
        .call(
            &h.outsider,
            Method::POST,
            &format!("{base}/generate"),
            Some(json!({"name": "x"})),
        )
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    // Instance: only an admin writes. Any signed-in user reads the public keys.
    let global = "/config/global/ssh-keys";
    let (st, _) = h
        .call(
            &h.owner,
            Method::POST,
            &format!("{global}/generate"),
            Some(json!({"name": "g"})),
        )
        .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let v = h.generate(&h.admin, global, "g", None).await;
    assert_eq!(v["scope"], "global");
    let (st, list) = h.call(&h.outsider, Method::GET, global, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(list["items"].as_array().unwrap().len(), 1);
    let (st, _) = h
        .call(&h.owner, Method::DELETE, &format!("{global}/g"), None)
        .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    // User: each user sees and deletes only their own keys.
    let mine = "/users/me/ssh-keys";
    let v = h.generate(&h.ann, mine, "laptop", None).await;
    assert_eq!(v["scope"], "user");
    let (_, bob_list) = h.call(&h.bob, Method::GET, mine, None).await;
    assert!(bob_list["items"].as_array().unwrap().is_empty());
    let (st, _) = h
        .call(&h.bob, Method::DELETE, &format!("{mine}/laptop"), None)
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    // The same name at another user is fine.
    h.generate(&h.bob, mine, "laptop", None).await;
    let (st, _) = h
        .call(&h.ann, Method::DELETE, &format!("{mine}/laptop"), None)
        .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn the_secret_routes_do_not_show_or_write_ssh_secrets() {
    let h = H::new().await;
    h.generate(&h.owner, &h.ws_path(), "deploy", None).await;
    let (st, list) = h
        .call(
            &h.owner,
            Method::GET,
            &format!("/workspaces/{}/secrets", h.ws),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert!(list["items"].as_array().unwrap().is_empty(), "{list}");
    let (st, _) = h
        .call(
            &h.owner,
            Method::PUT,
            &format!("/workspaces/{}/secrets/ssh.deploy", h.ws),
            Some(json!({"value": "x"})),
        )
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = h
        .call(
            &h.owner,
            Method::DELETE,
            &format!("/workspaces/{}/secrets/ssh.deploy", h.ws),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    // The key is still there.
    let (_, list) = h.call(&h.owner, Method::GET, &h.ws_path(), None).await;
    assert_eq!(list["items"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn deleting_a_workspace_or_a_user_removes_their_keys() {
    let h = H::new().await;
    h.generate(&h.owner, &h.ws_path(), "deploy", None).await;
    h.generate(&h.bob, "/users/me/ssh-keys", "mine", None).await;
    sqlx::query("DELETE FROM workspaces WHERE id = ?")
        .bind(&h.ws)
        .execute(h.db.pool())
        .await
        .unwrap();
    let left: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM ssh_keys WHERE scope = 'workspace'")
        .fetch_one(h.db.pool())
        .await
        .unwrap();
    assert_eq!(left, 0);
}

// ---- the push ----

#[tokio::test]
async fn the_workspace_set_has_instance_and_workspace_keys_and_no_user_key() {
    let h = H::new().await;
    h.generate(&h.admin, "/config/global/ssh-keys", "shared", None)
        .await;
    h.generate(&h.admin, "/config/global/ssh-keys", "same", None)
        .await;
    h.generate(&h.owner, &h.ws_path(), "same", Some(PASS)).await;
    h.generate(&h.ann, "/users/me/ssh-keys", "mine", None).await;
    let keys = crate::ssh_keys::workspace_key_set(&h.db, &h.ws)
        .await
        .unwrap();
    let mut names: Vec<_> = keys
        .iter()
        .map(|k| (k.name.as_str(), k.has_passphrase))
        .collect();
    names.sort();
    // The workspace `same` replaces the instance `same`.
    assert_eq!(names, vec![("same", true), ("shared", false)]);
    assert!(keys.iter().all(|k| !k.name.contains("mine")));
    // The push of the workspace sends the set, with the private keys.
    crate::layers::push_workspace(&h.db, h.runner.as_ref(), h.wid())
        .await
        .unwrap();
    let sent = h.set_calls();
    let (_, last) = sent.last().unwrap();
    assert_eq!(last.len(), 2);
    assert!(
        last.iter()
            .all(|k| k.private_key.0.contains("BEGIN OPENSSH PRIVATE KEY"))
    );
    // `Debug` of the message shows no key.
    let shown = format!("{last:?}");
    assert!(!shown.contains(&key_body(&last[0].private_key.0)));
}

#[tokio::test]
async fn a_change_pushes_the_new_set_and_a_delete_pushes_the_rest() {
    let h = H::new().await;
    let base = h.ws_path();
    h.generate(&h.owner, &base, "a", None).await;
    h.generate(&h.owner, &base, "b", None).await;
    let before = h.set_calls().len();
    h.call(&h.owner, Method::DELETE, &format!("{base}/a"), None)
        .await;
    let sent = h.set_calls();
    assert!(sent.len() > before);
    let (_, last) = sent.last().unwrap();
    assert_eq!(
        last.iter().map(|k| k.name.as_str()).collect::<Vec<_>>(),
        vec!["b"]
    );
    h.call(&h.owner, Method::DELETE, &format!("{base}/b"), None)
        .await;
    assert!(h.set_calls().last().unwrap().1.is_empty());
}

// ---- which session gets which key ----

fn index_of(h: &H, pick: impl Fn(&Call) -> bool) -> Option<usize> {
    h.runner.calls().iter().position(pick)
}

#[tokio::test]
async fn a_private_session_gets_its_owner_keys_before_it_starts_and_a_shared_one_gets_none() {
    let h = H::new().await;
    h.generate(&h.ann, "/users/me/ssh-keys", "ann-key", None)
        .await;
    h.generate(&h.bob, "/users/me/ssh-keys", "bob-key", None)
        .await;
    let private = h.session(&h.ann, true).await;
    let shared = h.session(&h.ann, false).await;
    let bob_private = h.session(&h.bob, true).await;
    let sets: Vec<_> = h
        .set_calls()
        .into_iter()
        .filter_map(|(s, keys)| s.map(|s| (s.to_string(), keys)))
        .collect();
    // The private session of ann has only the key of ann. The session of bob has only his.
    let of = |sid: &str| -> Vec<String> {
        sets.iter()
            .filter(|(s, _)| s == sid)
            .flat_map(|(_, keys)| keys.iter().map(|k| k.name.clone()))
            .collect()
    };
    assert_eq!(of(&private), vec!["ann-key"]);
    assert_eq!(of(&bob_private), vec!["bob-key"]);
    // A shared session never gets a user key, also not of the user who made it.
    assert!(of(&shared).is_empty());
    // The keys came before the start.
    let set_at = index_of(
        &h,
        |c| matches!(c, Call::SetSessionSshKeys { session, .. } if session.to_string() == private),
    )
    .unwrap();
    let start_at = index_of(&h, |c| {
        matches!(c, Call::StartSession { request, .. } if request.session_id.to_string() == private)
    })
    .unwrap();
    assert!(set_at < start_at);
}

#[tokio::test]
async fn a_key_change_goes_to_the_private_sessions_of_that_user_only() {
    let h = H::new().await;
    let private = h.session(&h.ann, true).await;
    let shared = h.session(&h.ann, false).await;
    let bob_private = h.session(&h.bob, true).await;
    h.generate(&h.ann, "/users/me/ssh-keys", "late", None).await;
    let sets = h.set_calls();
    let for_session = |sid: &str| {
        sets.iter()
            .filter(|(s, _)| s.map(|s| s.to_string()).as_deref() == Some(sid))
            .count()
    };
    assert_eq!(for_session(&private), 1);
    assert_eq!(for_session(&shared), 0);
    assert_eq!(for_session(&bob_private), 0);
    // Deleting the last key sends an empty list: the runner removes the agent.
    h.call(&h.ann, Method::DELETE, "/users/me/ssh-keys/late", None)
        .await;
    let last = h
        .set_calls()
        .into_iter()
        .rfind(|(s, _)| s.map(|s| s.to_string()).as_deref() == Some(&private))
        .unwrap();
    assert!(last.1.is_empty());
}

#[tokio::test]
async fn a_private_session_that_becomes_shared_loses_its_keys_first() {
    let h = H::new().await;
    h.generate(&h.ann, "/users/me/ssh-keys", "ann-key", None)
        .await;
    let private = h.session(&h.ann, true).await;
    let before = h.set_calls().len();
    let (st, v) = h
        .call(
            &h.ann,
            Method::PATCH,
            &format!("/sessions/{private}"),
            Some(json!({"private": false})),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let sent = h.set_calls();
    assert!(sent.len() > before);
    let (session, keys) = sent.last().unwrap();
    assert_eq!(
        session.map(|s| s.to_string()).as_deref(),
        Some(private.as_str())
    );
    assert!(keys.is_empty());
    assert!(!h.db.get_session(&private).await.unwrap().unwrap().private);
}

#[tokio::test]
async fn a_session_stays_private_when_the_runner_cannot_take_the_keys_back() {
    let h = H::new().await;
    h.generate(&h.ann, "/users/me/ssh-keys", "ann-key", None)
        .await;
    let private = h.session(&h.ann, true).await;
    h.runner.set_unavailable(true);
    let (st, v) = h
        .call(
            &h.ann,
            Method::PATCH,
            &format!("/sessions/{private}"),
            Some(json!({"private": false})),
        )
        .await;
    assert_eq!(st, StatusCode::SERVICE_UNAVAILABLE, "{v}");
    assert!(h.db.get_session(&private).await.unwrap().unwrap().private);
    h.runner.set_unavailable(false);
    let (st, _) = h
        .call(
            &h.ann,
            Method::PATCH,
            &format!("/sessions/{private}"),
            Some(json!({"private": false})),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    // A user without keys needs no revoke, even with the runner down.
    let bob_private = h.session(&h.bob, true).await;
    h.runner.set_unavailable(true);
    let (st, _) = h
        .call(
            &h.bob,
            Method::PATCH,
            &format!("/sessions/{bob_private}"),
            Some(json!({"private": false})),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
}

// ---- the unlock ----

#[tokio::test]
async fn the_acting_user_unlocks_a_workspace_key_with_a_password_dialog() {
    let h = H::new().await;
    h.generate(&h.owner, &h.ws_path(), "locked", Some(PASS))
        .await;
    let key = h
        .key_id(crate::db::SecretScope::Workspace, Some(&h.ws), "locked")
        .await;
    let session = h.session(&h.ann, false).await;
    // A client that shows the session gets the dialog.
    let conn = h.state.hub.register(h.ann.clone());
    let mut conn = conn;
    h.state
        .hub
        .subscribe(conn.id, Topic::Session(session.parse().unwrap()), h.wid());
    let task = h.unlock_task(&session, &key);
    let id = h.wait_dialog(&session).await;
    let msg = conn.rx.recv().await.unwrap();
    let shown = serde_json::to_value(&msg).unwrap();
    let request = &shown["request"];
    assert_eq!(request["method"], "input");
    assert_eq!(request["password"], true);
    assert!(request["title"].as_str().unwrap().contains("locked"));
    assert!(
        request["message"]
            .as_str()
            .unwrap()
            .contains("does not store")
    );
    // The status shows that the session waits. The server sets it after it sends the dialog,
    // so wait for it.
    let mut status = crate::db::SessionStatus::Idle;
    for _ in 0..400 {
        status = h.db.get_session(&session).await.unwrap().unwrap().status;
        if status == crate::db::SessionStatus::WaitingUi {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(status, crate::db::SessionStatus::WaitingUi);
    // Another user cannot answer, and the dialog stays open.
    let (st, _) = h
        .reply(&h.bob, &session, &id, json!({"value": WRONG}))
        .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    assert!(!task.is_finished());
    // A yes is not an answer to a password dialog.
    let (st, _) = h
        .reply(&h.ann, &session, &id, json!({"confirmed": true}))
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    // The acting user answers.
    let (st, v) = h.reply(&h.ann, &session, &id, json!({"value": PASS})).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    match task.await.unwrap() {
        RunnerResponse::SshUnlockAnswer { passphrase } => assert_eq!(passphrase.0, PASS),
        other => panic!("{other:?}"),
    }
    // The dialog ends, and no event, hub request or record has the passphrase.
    while let Ok(msg) = conn.rx.try_recv() {
        let text = serde_json::to_string(&msg).unwrap();
        assert!(!text.contains(PASS) && !text.contains(WRONG), "{text}");
    }
    assert!(!h.state.hub.has_pending_ui(session.parse().unwrap()));
    let (st, _) = h.reply(&h.ann, &session, &id, json!({"value": PASS})).await;
    assert_eq!(st, StatusCode::CONFLICT, "a second answer is refused");
}

#[tokio::test]
async fn the_user_of_a_shared_session_is_the_user_of_the_last_prompt() {
    let h = H::new().await;
    h.generate(&h.owner, &h.ws_path(), "locked", Some(PASS))
        .await;
    let key = h
        .key_id(crate::db::SecretScope::Workspace, Some(&h.ws), "locked")
        .await;
    let session = h.session(&h.ann, false).await;
    tokio::time::sleep(Duration::from_millis(5)).await;
    h.prompt(&session, &h.bob).await;
    let task = h.unlock_task(&session, &key);
    let id = h.wait_dialog(&session).await;
    // Ann is not the user now. Bob is.
    let (st, _) = h.reply(&h.ann, &session, &id, json!({"value": PASS})).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = h.reply(&h.bob, &session, &id, json!({"value": PASS})).await;
    assert_eq!(st, StatusCode::OK);
    assert!(matches!(
        task.await.unwrap(),
        RunnerResponse::SshUnlockAnswer { .. }
    ));
}

#[tokio::test]
async fn cancel_and_timeout_end_the_unlock_without_a_passphrase() {
    let h = H::new().await;
    h.generate(&h.owner, &h.ws_path(), "locked", Some(PASS))
        .await;
    let key = h
        .key_id(crate::db::SecretScope::Workspace, Some(&h.ws), "locked")
        .await;
    let session = h.session(&h.ann, false).await;
    let task = h.unlock_task(&session, &key);
    let id = h.wait_dialog(&session).await;
    let (st, _) = h
        .reply(&h.ann, &session, &id, json!({"cancelled": true}))
        .await;
    assert_eq!(st, StatusCode::OK);
    match task.await.unwrap() {
        RunnerResponse::Error { code, .. } => assert_eq!(code, "denied"),
        other => panic!("{other:?}"),
    }
    h.state
        .agent_confirms
        .set_password_wait(Duration::from_millis(80));
    match h.unlock(&session, &key, true).await {
        RunnerResponse::Error { code, .. } => assert_eq!(code, "timeout"),
        other => panic!("{other:?}"),
    }
    assert!(
        h.state
            .agent_confirms
            .open_ids(session.parse().unwrap())
            .is_empty()
    );
    assert!(!h.state.hub.has_pending_ui(session.parse().unwrap()));
    assert_eq!(
        crate::api::agent_actions::confirm::PASSWORD_WAIT,
        Duration::from_secs(300)
    );
}

#[tokio::test]
async fn a_shared_session_cannot_unlock_a_user_key_and_a_private_one_can() {
    let h = H::new().await;
    h.generate(&h.ann, "/users/me/ssh-keys", "mine", Some(PASS))
        .await;
    let key = h
        .key_id(crate::db::SecretScope::User, Some(&h.ann), "mine")
        .await;
    let shared = h.session(&h.ann, false).await;
    let bob_private = h.session(&h.bob, true).await;
    for session in [&shared, &bob_private] {
        match h.unlock(session, &key, false).await {
            RunnerResponse::Error { code, .. } => assert_eq!(code, "not_found"),
            other => panic!("{other:?}"),
        }
        assert!(
            h.state
                .agent_confirms
                .open_ids(session.parse().unwrap())
                .is_empty()
        );
    }
    let private = h.session(&h.ann, true).await;
    let task = h.unlock_task(&private, &key);
    let id = h.wait_dialog(&private).await;
    let (st, _) = h.reply(&h.ann, &private, &id, json!({"value": PASS})).await;
    assert_eq!(st, StatusCode::OK);
    assert!(matches!(
        task.await.unwrap(),
        RunnerResponse::SshUnlockAnswer { .. }
    ));
}

#[tokio::test]
async fn the_unlock_ends_when_the_session_becomes_shared_during_the_dialog() {
    let h = H::new().await;
    h.generate(&h.ann, "/users/me/ssh-keys", "mine", Some(PASS))
        .await;
    let key = h
        .key_id(crate::db::SecretScope::User, Some(&h.ann), "mine")
        .await;
    let private = h.session(&h.ann, true).await;
    let task = h.unlock_task(&private, &key);
    let _id = h.wait_dialog(&private).await;
    let (st, _) = h
        .call(
            &h.ann,
            Method::PATCH,
            &format!("/sessions/{private}"),
            Some(json!({"private": false})),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    match task.await.unwrap() {
        RunnerResponse::Error { code, .. } => assert_eq!(code, "cancelled"),
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn other_unlock_requests_are_refused() {
    let h = H::new().await;
    h.generate(&h.owner, &h.ws_path(), "plain", None).await;
    h.generate(
        &h.admin,
        "/config/global/ssh-keys",
        "global-locked",
        Some(PASS),
    )
    .await;
    let plain = h
        .key_id(crate::db::SecretScope::Workspace, Some(&h.ws), "plain")
        .await;
    let session = h.session(&h.ann, false).await;
    // A key without a passphrase has nothing to unlock.
    match h.unlock(&session, &plain, false).await {
        RunnerResponse::Error { code, .. } => assert_eq!(code, "forbidden"),
        other => panic!("{other:?}"),
    }
    // An unknown key.
    match h.unlock(&session, "nope", false).await {
        RunnerResponse::Error { code, .. } => assert_eq!(code, "not_found"),
        other => panic!("{other:?}"),
    }
    // A session of another workspace cannot be named by this runner.
    let other_ws: WorkspaceId = uuid::Uuid::now_v7().to_string().parse().unwrap();
    let response = h
        .state
        .handle(
            other_ws,
            RunnerRequest::SshUnlock {
                session_id: session.parse().unwrap(),
                key_id: plain.clone(),
                retry: false,
            },
        )
        .await;
    assert!(matches!(response, RunnerResponse::Error { ref code, .. } if code == "not_found"));
    // A workspace key of another workspace is not visible. An instance key is.
    let (st, v) = h
        .call(
            &h.admin,
            Method::POST,
            "/workspaces",
            Some(json!({"slug": "two", "name": "Two"})),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    let two = v["id"].as_str().unwrap().to_owned();
    h.generate(
        &h.admin,
        &format!("/workspaces/{two}/ssh-keys"),
        "x",
        Some(PASS),
    )
    .await;
    let foreign = h
        .key_id(crate::db::SecretScope::Workspace, Some(&two), "x")
        .await;
    match h.unlock(&session, &foreign, false).await {
        RunnerResponse::Error { code, .. } => assert_eq!(code, "not_found"),
        other => panic!("{other:?}"),
    }
    let global = h
        .key_id(crate::db::SecretScope::Global, None, "global-locked")
        .await;
    let task = h.unlock_task(&session, &global);
    let id = h.wait_dialog(&session).await;
    let (st, _) = h.reply(&h.ann, &session, &id, json!({"value": PASS})).await;
    assert_eq!(st, StatusCode::OK);
    assert!(matches!(
        task.await.unwrap(),
        RunnerResponse::SshUnlockAnswer { .. }
    ));
}

#[tokio::test]
async fn a_confirmation_dialog_does_not_take_a_text_answer() {
    // The route gives a text only to a password dialog (the id of a confirmation is the same
    // kind of id).
    let h = H::new().await;
    let session = h.session(&h.ann, false).await;
    let sid: SessionId = session.parse().unwrap();
    let state = h.state.clone();
    let ws = h.wid();
    let user = h.ann.clone();
    let task = tokio::spawn(async move {
        super::agent_actions::confirm::ask(
            &state,
            ws,
            sid,
            &user,
            super::agent_actions::confirm::Dialog {
                title: "t",
                message: "m",
            },
            Duration::from_secs(5),
        )
        .await
    });
    let id = h.wait_dialog(&session).await;
    let (st, _) = h
        .reply(&h.ann, &session, &id, json!({"value": "text"}))
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = h
        .reply(&h.ann, &session, &id, json!({"confirmed": true}))
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        task.await.unwrap(),
        super::agent_actions::confirm::Verdict::Allow
    );
}

#[tokio::test]
async fn a_failed_delete_push_still_leads_to_a_take_back_when_the_session_is_shared() {
    let h = H::new().await;
    h.generate(&h.ann, "/users/me/ssh-keys", "ann-key", None)
        .await;
    let private = h.session(&h.ann, true).await;
    // The delete works in the database, but the runner is down: the agent can still have the key.
    h.runner.set_unavailable(true);
    let (st, _) = h
        .call(&h.ann, Method::DELETE, "/users/me/ssh-keys/ann-key", None)
        .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    h.runner.set_unavailable(false);
    let before = h.set_calls().len();
    let (st, v) = h
        .call(
            &h.ann,
            Method::PATCH,
            &format!("/sessions/{private}"),
            Some(json!({"private": false})),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let sent = h.set_calls();
    assert!(sent.len() > before, "the share took the keys back");
    let (session, keys) = sent.last().unwrap();
    assert_eq!(
        session.map(|s| s.to_string()).as_deref(),
        Some(private.as_str())
    );
    assert!(keys.is_empty());
}

#[tokio::test]
async fn the_change_to_shared_waits_for_a_send_of_keys_and_a_late_send_finds_a_shared_session() {
    let h = H::new().await;
    h.generate(&h.ann, "/users/me/ssh-keys", "ann-key", None)
        .await;
    let private = h.session(&h.ann, true).await;
    let sid: SessionId = private.parse().unwrap();
    // A send of keys holds the lock of the session. The change to shared must wait.
    let guard = crate::ssh_keys::lock_session(sid).await;
    let app = h.app.clone();
    let ann = h.ann.clone();
    let path = format!("/api/v1/sessions/{private}");
    let task = tokio::spawn(async move {
        let req = Request::builder()
            .method(Method::PATCH)
            .uri(path)
            .header("x-test-user", ann)
            .header("content-type", "application/json")
            .body(Body::from(json!({"private": false}).to_string()))
            .unwrap();
        app.oneshot(req).await.unwrap().status()
    });
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert!(!task.is_finished(), "the change must wait for the lock");
    drop(guard);
    assert_eq!(task.await.unwrap(), StatusCode::OK);
    // A start that comes after the change gives no user key to the shared session.
    let before = h.set_calls().len();
    crate::ssh_keys::prepare_session(&h.state, h.wid(), sid).await;
    assert_eq!(h.set_calls().len(), before);
}
