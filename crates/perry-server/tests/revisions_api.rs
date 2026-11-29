//! Tests of the user lookup and of the conditional writes (WI-049): `GET /users`, the config
//! file `revision` with `If-Match` and `If-None-Match`, and the schedule `revision`.

use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::extract::Request;
use axum::http::{Method, StatusCode};
use axum::middleware::{Next, from_fn};
use axum::response::Response;
use http_body_util::BodyExt;
use perry_server::api::fake::FakeRunner;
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
    app: Router,
}

struct Reply {
    status: StatusCode,
    body: Value,
}

async fn harness() -> H {
    let db = Db::open_memory(SecretsKey::from_slice(&[7u8; 32]).unwrap())
        .await
        .unwrap();
    db.migrate().await.unwrap();
    let state = AppState::new(
        db.clone(),
        Arc::new(FakeRunner::new()),
        &ApiConfig::default(),
    );
    let app = router(state).layer(from_fn(test_auth));
    H { db, app }
}

impl H {
    async fn user(&self, name: &str, email: &str, admin: bool) -> U {
        let row = self
            .db
            .upsert_user_from_oidc(OidcLogin {
                issuer: "test".to_owned(),
                sub: name.to_owned(),
                email: Some(email.to_owned()),
                display_name: Some(name.to_owned()),
                is_admin: admin,
            })
            .await
            .unwrap();
        U { id: row.id, admin }
    }

    async fn call(
        &self,
        who: &U,
        method: Method,
        path: &str,
        headers: &[(&str, &str)],
        body: Option<Value>,
    ) -> Reply {
        let mut req = Request::builder()
            .method(method)
            .uri(format!("/api/v1{path}"))
            .header("x-test-user", &who.id);
        if who.admin {
            req = req.header("x-test-admin", "1");
        }
        for (k, v) in headers {
            req = req.header(*k, *v);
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
        Reply {
            status,
            body: serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        }
    }

    async fn get(&self, who: &U, path: &str) -> Reply {
        self.call(who, Method::GET, path, &[], None).await
    }

    async fn workspace(&self, owner: &U, slug: &str) -> String {
        let r = self
            .call(
                owner,
                Method::POST,
                "/workspaces",
                &[],
                Some(json!({"slug": slug, "name": slug})),
            )
            .await;
        assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
        r.body["id"].as_str().unwrap().to_owned()
    }

    async fn member(&self, owner: &U, ws: &str, who: &U, role: &str) {
        let r = self
            .call(
                owner,
                Method::POST,
                &format!("/workspaces/{ws}/members"),
                &[],
                Some(json!({"user_id": who.id, "role": role})),
            )
            .await;
        assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    }
}

fn names(r: &Reply) -> Vec<String> {
    r.body["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|u| u["display_name"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn user_lookup_rights() {
    let h = harness().await;
    let admin = h.user("admin", "admin@example.test", true).await;
    let owner = h.user("owner", "owner@example.test", false).await;
    let editor = h.user("editor", "editor@example.test", false).await;
    let stranger = h.user("stranger", "stranger@example.test", false).await;
    let ws = h.workspace(&owner, "w").await;
    h.member(&owner, &ws, &editor, "editor").await;

    let r = h.get(&admin, "/users?query=str").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(names(&r), ["stranger"]);
    let r = h.get(&owner, "/users?query=str").await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(names(&r), ["stranger"]);
    // An editor and a user with no workspace cannot look users up.
    for who in [&editor, &stranger] {
        let r = h.get(who, "/users?query=str").await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.body);
    }
    // No login: 401.
    let req = Request::builder()
        .uri("/api/v1/users?query=a")
        .body(Body::empty())
        .unwrap();
    let resp = h.app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn user_lookup_matches_name_or_email_and_hides_nothing_secret() {
    let h = harness().await;
    let admin = h.user("admin", "admin@example.test", true).await;
    h.user("Alice Smith", "a.smith@corp.test", false).await;
    h.user("bob", "alice-fan@other.test", false).await;
    h.user("100%_odd", "odd@x.test", false).await;

    // Name and email, ignoring case.
    let r = h.get(&admin, "/users?query=ALICE").await;
    assert_eq!(names(&r), ["Alice Smith", "bob"]);
    let r = h.get(&admin, "/users?query=corp.test").await;
    assert_eq!(names(&r), ["Alice Smith"]);
    // The answer has public fields only.
    let user = &r.body["items"][0];
    assert!(user["id"].is_string() && user["email"].is_string());
    assert!(user.get("oidc_sub").is_none() && user.get("oidc_issuer").is_none());
    // An empty query gives an empty list. `%` and `_` are plain characters.
    assert!(
        h.get(&admin, "/users?query=").await.body["items"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert!(
        h.get(&admin, "/users").await.body["items"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        names(&h.get(&admin, "/users?query=%25").await),
        ["100%_odd"]
    );
    assert_eq!(names(&h.get(&admin, "/users?query=_").await), ["100%_odd"]);
    assert!(
        h.get(&admin, "/users?query=zzz").await.body["items"]
            .as_array()
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn config_file_revisions() {
    let h = harness().await;
    let owner = h.user("owner", "o@x.test", false).await;
    let ws = h.workspace(&owner, "w").await;
    let path = format!("/workspaces/{ws}/config/files/AGENTS.md");
    let put = |hdrs: Vec<(&'static str, String)>, content: &'static str| {
        let h = &h;
        let owner = &owner;
        let path = path.clone();
        async move {
            let hdrs: Vec<(&str, &str)> = hdrs.iter().map(|(k, v)| (*k, v.as_str())).collect();
            h.call(
                owner,
                Method::PUT,
                &path,
                &hdrs,
                Some(json!({ "content": content })),
            )
            .await
        }
    };

    // Create only: the first write works, the second gives 412.
    let r = put(vec![("if-none-match", "*".into())], "v1").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let r1 = r.body["revision"].as_i64().unwrap();
    let r = put(vec![("if-none-match", "*".into())], "x").await;
    assert_eq!(r.status, StatusCode::PRECONDITION_FAILED);
    assert_eq!(r.body["code"], "precondition_failed");
    // A matching revision works and adds 1. A stale one gives 412 and keeps the content.
    let r = put(vec![("if-match", r1.to_string())], "v2").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let r2 = r.body["revision"].as_i64().unwrap();
    assert!(r2 > r1);
    let r = put(vec![("if-match", r1.to_string())], "v3").await;
    assert_eq!(r.status, StatusCode::PRECONDITION_FAILED);
    let got = h.get(&owner, &path).await;
    assert_eq!(got.body["content"], "v2");
    assert_eq!(got.body["revision"], r2);
    // A quoted number is fine. Other text and a mixed header are 400.
    let r = put(vec![("if-match", format!("\"{r2}\""))], "v3").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let r3 = r.body["revision"].as_i64().unwrap();
    for bad in ["abc", "-1", "1.5", ""] {
        let r = put(vec![("if-match", bad.into())], "x").await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{bad}");
    }
    let r = put(
        vec![("if-match", r3.to_string()), ("if-none-match", "*".into())],
        "x",
    )
    .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    // `If-Match` on a file that does not exist gives 412. No header writes in any case.
    let missing = format!("/workspaces/{ws}/config/files/NEW.md");
    let r = h
        .call(
            &owner,
            Method::PUT,
            &missing,
            &[("if-match", "1")],
            Some(json!({"content": "x"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::PRECONDITION_FAILED);
    let r = put(vec![], "unconditional").await;
    assert_eq!(r.status, StatusCode::OK);
    let r4 = r.body["revision"].as_i64().unwrap();
    assert!(r4 > r3);
    // The list shows the revision.
    let list = h
        .get(&owner, &format!("/workspaces/{ws}/config/files"))
        .await;
    assert_eq!(list.body["items"][0]["revision"], r4);

    // A file that is deleted and made again never gets an old revision back.
    let del = h.call(&owner, Method::DELETE, &path, &[], None).await;
    assert_eq!(del.status, StatusCode::NO_CONTENT);
    let r = put(vec![("if-none-match", "*".into())], "again").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert!(r.body["revision"].as_i64().unwrap() > r4);
    for old in [r1, r2, r3, r4] {
        let r = put(vec![("if-match", old.to_string())], "stale").await;
        assert_eq!(r.status, StatusCode::PRECONDITION_FAILED, "revision {old}");
    }
}

#[tokio::test]
async fn parallel_config_writes_with_one_revision_have_one_winner() {
    let h = harness().await;
    let owner = h.user("owner", "o@x.test", false).await;
    let ws = h.workspace(&owner, "w").await;
    let path = format!("/workspaces/{ws}/config/files/AGENTS.md");
    let r = h
        .call(
            &owner,
            Method::PUT,
            &path,
            &[],
            Some(json!({"content": "v1"})),
        )
        .await;
    let first = r.body["revision"].as_i64().unwrap();
    let mut set = tokio::task::JoinSet::new();
    for i in 0..6 {
        let app = h.app.clone();
        let id = owner.id.clone();
        let path = path.clone();
        set.spawn(async move {
            let req = Request::builder()
                .method(Method::PUT)
                .uri(format!("/api/v1{path}"))
                .header("x-test-user", id)
                .header("if-match", first.to_string())
                .header("content-type", "application/json")
                .body(Body::from(json!({"content": format!("w{i}")}).to_string()))
                .unwrap();
            app.oneshot(req).await.unwrap().status()
        });
    }
    let mut ok = 0;
    while let Some(status) = set.join_next().await {
        match status.unwrap() {
            StatusCode::OK => ok += 1,
            StatusCode::PRECONDITION_FAILED => {}
            other => panic!("unexpected status {other}"),
        }
    }
    assert_eq!(ok, 1);
    assert!(
        h.get(&owner, &path).await.body["revision"]
            .as_i64()
            .unwrap()
            > first
    );
}

#[tokio::test]
async fn schedule_revisions() {
    let h = harness().await;
    let owner = h.user("owner", "o@x.test", false).await;
    let ws = h.workspace(&owner, "w").await;
    let r = h
        .call(
            &owner,
            Method::POST,
            &format!("/workspaces/{ws}/projects"),
            &[],
            Some(json!({"slug": "app", "name": "app"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    let project = r.body["project"]["id"]
        .as_str()
        .or_else(|| r.body["id"].as_str())
        .unwrap()
        .to_owned();
    let r = h
        .call(
            &owner,
            Method::POST,
            &format!("/workspaces/{ws}/schedules"),
            &[],
            Some(
                json!({"name": "Nightly", "project_id": project, "cron": "0 3 * * *",
                        "timezone": "UTC", "prompt": "Run", "worktree_mode": "fresh_worktree",
                        "overlap": "skip", "catch_up": "skip"}),
            ),
        )
        .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    let id = r.body["id"].as_str().unwrap().to_owned();
    assert_eq!(r.body["revision"], 1);
    let path = format!("/schedules/{id}");
    let patch = |rev: Option<&'static str>, name: &'static str| {
        let h = &h;
        let owner = &owner;
        let path = path.clone();
        async move {
            let hdrs: Vec<(&str, &str)> = rev.map(|r| ("if-match", r)).into_iter().collect();
            h.call(
                owner,
                Method::PATCH,
                &path,
                &hdrs,
                Some(json!({"name": name})),
            )
            .await
        }
    };
    let r = patch(Some("1"), "A").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.body["revision"], 2);
    // A stale revision gives 412 and keeps the name.
    let r = patch(Some("1"), "B").await;
    assert_eq!(r.status, StatusCode::PRECONDITION_FAILED);
    assert_eq!(h.get(&owner, &path).await.body["name"], "A");
    assert_eq!(patch(Some("x"), "B").await.status, StatusCode::BAD_REQUEST);
    // No header: no condition.
    let r = patch(None, "C").await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.body["revision"], 3);
    // A scheduler commit does not change the revision of the client.
    bump_scheduler_revision(&h, &id).await;
    let r = patch(Some("3"), "D").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.body["revision"], 4);
}

async fn bump_scheduler_revision(h: &H, id: &str) {
    // A manual run bumps the scheduler `revision`, as a tick does.
    h.db.claim_manual_run(id, "2030-01-01T00:00:00Z", "test")
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn a_fixed_branch_edit_keeps_the_branch_valid() {
    let h = harness().await;
    let owner = h.user("owner", "o@x.test", false).await;
    let ws = h.workspace(&owner, "w").await;
    let r = h
        .call(
            &owner,
            Method::POST,
            &format!("/workspaces/{ws}/projects"),
            &[],
            Some(json!({"slug": "app", "name": "app"})),
        )
        .await;
    let project = r.body["project"]["id"]
        .as_str()
        .or_else(|| r.body["id"].as_str())
        .unwrap()
        .to_owned();
    let r = h
        .call(
            &owner,
            Method::POST,
            &format!("/workspaces/{ws}/schedules"),
            &[],
            Some(
                json!({"name": "Nightly", "project_id": project, "cron": "0 3 * * *",
                        "timezone": "UTC", "prompt": "Run", "worktree_mode": "fresh_worktree",
                        "overlap": "skip", "catch_up": "skip"}),
            ),
        )
        .await;
    let id = r.body["id"].as_str().unwrap().to_owned();
    let path = format!("/schedules/{id}");
    let patch = |body: serde_json::Value| {
        let (h, owner, path) = (&h, &owner, path.clone());
        async move { h.call(owner, Method::PATCH, &path, &[], Some(body)).await }
    };
    // A new fixed_branch schedule needs a valid branch.
    for bad in [
        json!({"worktree_mode": "fixed_branch"}),
        json!({"worktree_mode": "fixed_branch", "branch": "a..b"}),
        json!({"worktree_mode": "fixed_branch", "branch": "has space"}),
        json!({"worktree_mode": "fixed_branch", "branch": ""}),
    ] {
        let r = patch(bad.clone()).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{bad}: {}", r.body);
    }
    let r = patch(json!({"worktree_mode": "fixed_branch", "branch": "release/1.0"})).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.body["branch"], "release/1.0");
    // The branch cannot become empty or invalid while the mode stays fixed_branch.
    for bad in [json!({"branch": null}), json!({"branch": "x.lock"})] {
        let r = patch(bad.clone()).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{bad}: {}", r.body);
    }
    // A tick-like scheduler write does not break a conditional edit.
    bump_scheduler_revision(&h, &id).await;
    let cur = h.get(&owner, &path).await.body["revision"].to_string();
    let rev: &'static str = Box::leak(cur.into_boxed_str());
    let r = h
        .call(
            &owner,
            Method::PATCH,
            &path,
            &[("if-match", rev)],
            Some(json!({"branch": "release/2.0"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.body["branch"], "release/2.0");
}
