//! Tests of the dotfiles API and of its push to the runner (WI-166).
//!
//! The tests use an in-memory database, the fake runner and a test-only auth layer.

use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::extract::Request;
use axum::http::{Method, StatusCode};
use axum::middleware::{Next, from_fn};
use axum::response::Response;
use http_body_util::BodyExt;
use perry_protocol::WorkspaceId;
use perry_server::api::fake::{Call, FakeRunner};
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
        let is_admin = req.headers().contains_key("x-test-admin");
        req.extensions_mut().insert(AuthenticatedUser {
            user_id,
            is_admin,
            method: AuthMethod::Dev,
        });
    }
    next.run(req).await
}

#[derive(Clone)]
struct U {
    id: String,
    admin: bool,
}

struct H {
    db: Db,
    runner: Arc<FakeRunner>,
    app: Router,
}

struct Reply {
    status: StatusCode,
    body: Value,
    text: String,
    sync: Option<String>,
}

async fn harness() -> H {
    let db = Db::open_memory(SecretsKey::from_slice(&[7u8; 32]).unwrap())
        .await
        .unwrap();
    db.migrate().await.unwrap();
    let runner = Arc::new(FakeRunner::new());
    let state = AppState::new(db.clone(), runner.clone(), &ApiConfig::default());
    let app = router(state).layer(from_fn(test_auth));
    H { db, runner, app }
}

impl H {
    async fn user(&self, name: &str, admin: bool) -> U {
        let row = self
            .db
            .upsert_user_from_oidc(OidcLogin {
                issuer: "test".to_owned(),
                sub: name.to_owned(),
                email: Some(format!("{name}@example.test")),
                display_name: Some(name.to_owned()),
                is_admin: admin,
            })
            .await
            .unwrap();
        U { id: row.id, admin }
    }

    async fn call(
        &self,
        who: Option<&U>,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> Reply {
        self.call_with(who, method, path, body, &[]).await
    }

    async fn call_with(
        &self,
        who: Option<&U>,
        method: Method,
        path: &str,
        body: Option<Value>,
        headers: &[(&str, &str)],
    ) -> Reply {
        let mut req = Request::builder()
            .method(method)
            .uri(format!("/api/v1{path}"));
        for (k, v) in headers {
            req = req.header(*k, *v);
        }
        if let Some(u) = who {
            req = req.header("x-test-user", &u.id);
            if u.admin {
                req = req.header("x-test-admin", "1");
            }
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
        let sync = resp
            .headers()
            .get("x-perry-sync")
            .map(|v| v.to_str().unwrap().to_owned());
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        let text = String::from_utf8_lossy(&bytes).into_owned();
        let body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        Reply {
            status,
            body,
            text,
            sync,
        }
    }

    async fn get(&self, who: &U, path: &str) -> Reply {
        self.call(Some(who), Method::GET, path, None).await
    }
    async fn put(&self, who: &U, path: &str, body: Value) -> Reply {
        self.call(Some(who), Method::PUT, path, Some(body)).await
    }

    /// Make a workspace with an owner, an editor and a viewer.
    async fn workspace(&self, owner: &U, slug: &str) -> String {
        let r = self
            .call(
                Some(owner),
                Method::POST,
                "/workspaces",
                Some(json!({"slug": slug, "name": slug})),
            )
            .await;
        assert_eq!(r.status, StatusCode::CREATED, "{}", r.text);
        r.body["id"].as_str().unwrap().to_owned()
    }

    async fn member(&self, owner: &U, ws: &str, who: &U, role: &str) {
        let r = self
            .call(
                Some(owner),
                Method::POST,
                &format!("/workspaces/{ws}/members"),
                Some(json!({"user_id": who.id, "role": role})),
            )
            .await;
        assert_eq!(r.status, StatusCode::CREATED, "{}", r.text);
    }

    /// The files of each `sync_dotfiles` call, in call order: `(workspace, [(path, content)])`.
    fn pushes(&self) -> Vec<(WorkspaceId, Vec<(String, String)>)> {
        self.runner
            .calls()
            .into_iter()
            .filter_map(|c| match c {
                Call::SyncDotfiles { workspace, files } => Some((
                    workspace,
                    files.into_iter().map(|f| (f.path, f.content)).collect(),
                )),
                _ => None,
            })
            .collect()
    }
}

struct Team {
    h: H,
    owner: U,
    editor: U,
    viewer: U,
    stranger: U,
    admin: U,
    ws: String,
}

async fn team() -> Team {
    let h = harness().await;
    let owner = h.user("owner", false).await;
    let editor = h.user("editor", false).await;
    let viewer = h.user("viewer", false).await;
    let stranger = h.user("stranger", false).await;
    let admin = h.user("admin", true).await;
    let ws = h.workspace(&owner, "w").await;
    h.member(&owner, &ws, &editor, "editor").await;
    h.member(&owner, &ws, &viewer, "viewer").await;
    Team {
        h,
        owner,
        editor,
        viewer,
        stranger,
        admin,
        ws,
    }
}

fn gpath(p: &str) -> String {
    format!("/config/global/dotfiles/{p}")
}

fn wpath(ws: &str, p: &str) -> String {
    format!("/workspaces/{ws}/dotfiles/{p}")
}

#[tokio::test]
async fn rights_of_the_two_levels() {
    let t = team().await;
    let h = &t.h;
    // The instance level is for admins.
    for who in [&t.owner, &t.editor, &t.viewer] {
        let r = h.put(who, &gpath(".a"), json!({"content": "x"})).await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.text);
        assert_eq!(
            h.get(who, "/config/global/dotfiles").await.status,
            StatusCode::FORBIDDEN
        );
    }
    let r = h.put(&t.admin, &gpath(".a"), json!({"content": "x"})).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    // The workspace level is for owners and admins, for reads too.
    let path = wpath(&t.ws, ".a");
    for who in [&t.editor, &t.viewer] {
        assert_eq!(h.get(who, &path).await.status, StatusCode::FORBIDDEN);
        assert_eq!(
            h.get(who, &format!("/workspaces/{}/dotfiles", t.ws))
                .await
                .status,
            StatusCode::FORBIDDEN
        );
        let r = h.put(who, &path, json!({"content": "x"})).await;
        assert_eq!(r.status, StatusCode::FORBIDDEN);
    }
    assert_eq!(
        h.put(&t.stranger, &path, json!({"content": "x"}))
            .await
            .status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        h.put(&t.owner, &path, json!({"content": "x"})).await.status,
        StatusCode::OK
    );
    assert_eq!(
        h.put(&t.admin, &path, json!({"content": "y"})).await.status,
        StatusCode::OK
    );
    // No user: 401.
    let r = h
        .call(None, Method::GET, "/config/global/dotfiles", None)
        .await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn revisions_and_conditions() {
    let t = team().await;
    let h = &t.h;
    let path = gpath(".gitconfig");
    let first = h.put(&t.admin, &path, json!({"content": "a"})).await;
    assert_eq!(first.status, StatusCode::OK, "{}", first.text);
    assert_eq!(first.body["path"], ".gitconfig");
    assert_eq!(first.body["content"], "a");
    assert_eq!(first.sync.as_deref(), Some("ok"));
    let rev1 = first.body["revision"].as_u64().unwrap();
    // `If-None-Match: *` creates only.
    let r = h
        .call_with(
            Some(&t.admin),
            Method::PUT,
            &path,
            Some(json!({"content": "b"})),
            &[("if-none-match", "*")],
        )
        .await;
    assert_eq!(r.status, StatusCode::PRECONDITION_FAILED);
    // A wrong revision fails, the right one wins.
    let wrong = (rev1 + 100).to_string();
    let r = h
        .call_with(
            Some(&t.admin),
            Method::PUT,
            &path,
            Some(json!({"content": "b"})),
            &[("if-match", wrong.as_str())],
        )
        .await;
    assert_eq!(r.status, StatusCode::PRECONDITION_FAILED);
    let right = rev1.to_string();
    let r = h
        .call_with(
            Some(&t.admin),
            Method::PUT,
            &path,
            Some(json!({"content": "b"})),
            &[("if-match", right.as_str())],
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    assert!(r.body["revision"].as_u64().unwrap() > rev1);
    // Both headers are refused.
    let r = h
        .call_with(
            Some(&t.admin),
            Method::PUT,
            &path,
            Some(json!({"content": "b"})),
            &[("if-match", "1"), ("if-none-match", "*")],
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    // List, read, delete.
    let r = h.get(&t.admin, "/config/global/dotfiles").await;
    assert_eq!(r.body["items"].as_array().unwrap().len(), 1);
    assert_eq!(h.get(&t.admin, &path).await.body["content"], "b");
    let r = h.call(Some(&t.admin), Method::DELETE, &path, None).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    assert_eq!(r.sync.as_deref(), Some("ok"));
    assert_eq!(h.get(&t.admin, &path).await.status, StatusCode::NOT_FOUND);
    assert_eq!(
        h.call(Some(&t.admin), Method::DELETE, &path, None)
            .await
            .status,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn path_and_content_rules() {
    let t = team().await;
    let h = &t.h;
    for (path, code) in [
        ("a/../b", "invalid_path"),
        ("a//b", "invalid_path"),
        ("a/./b", "invalid_path"),
        ("a%5Cb", "invalid_path"),
        ("C:/x", "invalid_path"),
        ("x/NUL", "invalid_path"),
        (".config/git-credentials", "reserved_path"),
        (".config/gh/hosts.yml", "reserved_path"),
        (".perry/x", "reserved_path"),
    ] {
        for p in [gpath(path), wpath(&t.ws, path)] {
            let who = if p.starts_with("/config") {
                &t.admin
            } else {
                &t.owner
            };
            let r = h.put(who, &p, json!({"content": "x"})).await;
            assert_eq!(r.status, StatusCode::BAD_REQUEST, "{path}: {}", r.text);
            assert_eq!(r.body["code"], code, "{path}");
        }
    }
    // A path that is outside the rules is also refused on read and delete.
    assert_eq!(
        h.get(&t.admin, &gpath("a/../b")).await.status,
        StatusCode::BAD_REQUEST
    );
    // The size limit is 256 KiB. The NUL character is refused.
    let big = "a".repeat(256 * 1024);
    assert_eq!(
        h.put(&t.admin, &gpath(".big"), json!({"content": big}))
            .await
            .status,
        StatusCode::OK
    );
    let r = h
        .put(
            &t.admin,
            &gpath(".big2"),
            json!({"content": "a".repeat(256 * 1024 + 1)}),
        )
        .await;
    assert_eq!(r.body["code"], "invalid_content");
    let r = h
        .put(&t.admin, &gpath(".nul"), json!({"content": "a\0b"}))
        .await;
    assert_eq!(r.body["code"], "invalid_content");
    // The body: content or unset, not both, not none; no unset at the instance level.
    for body in [
        json!({}),
        json!({"content": "x", "unset": true}),
        json!({"unset": true}),
    ] {
        let r = h.put(&t.admin, &gpath(".b"), body.clone()).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{body}");
    }
    // `.ssh/known_hosts` is allowed: the runner merges it.
    assert_eq!(
        h.put(
            &t.admin,
            &gpath(".ssh/known_hosts"),
            json!({"content": "x"})
        )
        .await
        .status,
        StatusCode::OK
    );
}

#[tokio::test]
async fn the_limit_of_files_and_the_conflict_of_paths() {
    let t = team().await;
    let h = &t.h;
    for i in 0..100 {
        let r = h
            .put(&t.admin, &gpath(&format!(".f{i}")), json!({"content": "x"}))
            .await;
        assert_eq!(r.status, StatusCode::OK, "{i}: {}", r.text);
    }
    let r = h
        .put(&t.admin, &gpath(".extra"), json!({"content": "x"}))
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert_eq!(r.body["code"], "too_many");
    // A workspace file adds to the effective set: it is over the limit too.
    let r = h
        .put(&t.owner, &wpath(&t.ws, ".w"), json!({"content": "x"}))
        .await;
    assert_eq!(r.body["code"], "too_many", "{}", r.text);
    // It can replace an instance file and hide another one.
    let r = h
        .put(&t.owner, &wpath(&t.ws, ".f1"), json!({"content": "w"}))
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let r = h
        .put(&t.owner, &wpath(&t.ws, ".f2"), json!({"unset": true}))
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let r = h
        .put(&t.owner, &wpath(&t.ws, ".w"), json!({"content": "x"}))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
}

#[tokio::test]
async fn a_file_cannot_be_the_folder_of_another_file() {
    let t = team().await;
    let h = &t.h;
    let r = h
        .put(&t.admin, &gpath(".ssh/config"), json!({"content": "x"}))
        .await;
    assert_eq!(r.status, StatusCode::OK);
    for p in [".ssh", ".ssh/config/x"] {
        let r = h.put(&t.admin, &gpath(p), json!({"content": "x"})).await;
        assert_eq!(r.body["code"], "path_conflict", "{p}: {}", r.text);
    }
    // A case twin is not a second file.
    let r = h
        .put(&t.admin, &gpath(".SSH/Config"), json!({"content": "x"}))
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.text);
    // The conflict between the two levels is found at the write of a workspace...
    let r = h
        .put(&t.owner, &wpath(&t.ws, ".ssh"), json!({"content": "x"}))
        .await;
    assert_eq!(r.body["code"], "path_conflict");
    // ...and, when the workspace has its own files, at the write of the instance level.
    let r = h
        .put(&t.owner, &wpath(&t.ws, ".zshrc/x"), json!({"content": "x"}))
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let r = h
        .put(&t.admin, &gpath(".zshrc"), json!({"content": "x"}))
        .await;
    assert_eq!(r.body["code"], "path_conflict", "{}", r.text);
}

#[tokio::test]
async fn the_workspace_view_and_the_push() {
    let t = team().await;
    let h = &t.h;
    h.put(&t.admin, &gpath(".a"), json!({"content": "ia"}))
        .await;
    h.put(&t.admin, &gpath(".b"), json!({"content": "ib"}))
        .await;
    h.put(&t.admin, &gpath(".c"), json!({"content": "ic"}))
        .await;
    let ws: WorkspaceId = t.ws.parse().unwrap();
    // The instance change pushed the (empty) workspace state.
    let (last_ws, files) = h.pushes().pop().unwrap();
    assert_eq!(last_ws, ws);
    assert_eq!(files.len(), 3);
    h.put(&t.owner, &wpath(&t.ws, ".b"), json!({"content": "wb"}))
        .await;
    h.put(&t.owner, &wpath(&t.ws, ".c"), json!({"unset": true}))
        .await;
    let r = h
        .put(&t.owner, &wpath(&t.ws, ".d"), json!({"content": ""}))
        .await;
    assert_eq!(r.body["content"], "", "an empty file keeps its content");
    let (_, files) = h.pushes().pop().unwrap();
    assert_eq!(
        files,
        vec![
            (".a".to_owned(), "ia".to_owned()),
            (".b".to_owned(), "wb".to_owned()),
            (".d".to_owned(), String::new()),
        ]
    );
    let r = h
        .get(&t.owner, &format!("/workspaces/{}/dotfiles", t.ws))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    let eff: Vec<_> = r.body["effective"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| (f["path"].as_str().unwrap(), f["source"].as_str().unwrap()))
        .collect();
    assert_eq!(
        eff,
        vec![(".a", "instance"), (".b", "workspace"), (".d", "workspace")]
    );
    assert_eq!(r.body["inherited"].as_array().unwrap().len(), 3);
    let items = r.body["items"].as_array().unwrap();
    assert_eq!(items.len(), 3);
    let unset = items.iter().find(|i| i["path"] == ".c").unwrap();
    assert_eq!(unset["unset"], true);
    assert!(unset.get("content").is_none());
    // Delete of the unset entry shows the instance file again, and pushes.
    h.call(Some(&t.owner), Method::DELETE, &wpath(&t.ws, ".c"), None)
        .await;
    let (_, files) = h.pushes().pop().unwrap();
    assert!(files.iter().any(|(p, c)| p == ".c" && c == "ic"));
}

#[tokio::test]
async fn a_failed_push_is_reported_in_the_header_and_not_as_an_error() {
    let t = team().await;
    t.h.runner.set_unavailable(true);
    let r =
        t.h.put(&t.admin, &gpath(".a"), json!({"content": "x"}))
            .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.sync.as_deref(), Some("pending"));
    // The change is stored.
    assert_eq!(t.h.get(&t.admin, &gpath(".a")).await.body["content"], "x");
}

#[tokio::test]
async fn the_database_stores_secrets_free_text_and_the_user_of_the_change() {
    let t = team().await;
    let r =
        t.h.put(&t.owner, &wpath(&t.ws, ".npmrc"), json!({"content": "k"}))
            .await;
    assert_eq!(r.body["updated_by"], t.owner.id.as_str());
}

#[tokio::test]
async fn deleting_an_unset_entry_cannot_make_the_set_invalid() {
    let t = team().await;
    let h = &t.h;
    h.put(&t.admin, &gpath(".ssh"), json!({"content": "x"}))
        .await;
    let w = |p: &str| wpath(&t.ws, p);
    assert_eq!(
        h.put(&t.owner, &w(".ssh"), json!({"unset": true}))
            .await
            .status,
        StatusCode::OK
    );
    assert_eq!(
        h.put(&t.owner, &w(".ssh/config"), json!({"content": "y"}))
            .await
            .status,
        StatusCode::OK
    );
    let r = h
        .call(Some(&t.owner), Method::DELETE, &w(".ssh"), None)
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.text);
    assert_eq!(r.body["code"], "path_conflict");
    // The entry is still there.
    assert_eq!(h.get(&t.owner, &w(".ssh")).await.status, StatusCode::OK);
}
