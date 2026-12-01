//! Tests with the mock OIDC provider. The provider runs in this process on 127.0.0.1.

use axum::Router;
use axum::body::Body;
use axum::extract::Extension;
use axum::http::{Method, Request, StatusCode, header};
use axum::response::Response;
use axum::routing::get;
use serde_json::{Value, json};
use tower::ServiceExt;
use url::Url;

use super::mock_oidc::{CLIENT_ID, CLIENT_SECRET, GroupsIn, MockIssuer, MockUser, Tweaks};
use super::token::hash_secret;
use super::*;
use crate::db::{Db, NewApiToken, OidcLogin, SecretsKey, TokenKind};
use crate::identity::AuthenticatedUser;

const BASE: &str = "http://127.0.0.1:8080";
const HOSTED: &str = "https://app.example";
const HOSTED_REDIRECT: &str = "https://app.example/perry/";
const DESKTOP_REDIRECT: &str = "http://127.0.0.1:45678/cb";

struct Harness {
    svc: AuthService,
    app: Router,
    issuer: MockIssuer,
    db: Db,
    http: reqwest::Client,
}

async fn harness() -> Harness {
    harness_with(BASE, |_| {}).await
}

async fn harness_with(base_url: &str, tweak: impl FnOnce(&mut AuthConfig)) -> Harness {
    let issuer = MockIssuer::start().await;
    let db = Db::open_memory(SecretsKey::from_slice(&[7u8; 32]).unwrap())
        .await
        .unwrap();
    db.migrate().await.unwrap();
    let mut cfg = AuthConfig {
        issuer: Some(issuer.issuer()),
        client_id: Some(CLIENT_ID.into()),
        client_secret: Some(CLIENT_SECRET.into()),
        admin_group: Some("perry-admins".into()),
        ..AuthConfig::default()
    };
    tweak(&mut cfg);
    let svc = AuthService::new_with_client_origins(
        cfg,
        base_url,
        db.clone(),
        vec![HOSTED.to_owned(), "http://localhost:5173".to_owned()],
    )
    .await
    .unwrap();
    // A protected route of another module, to test the middleware.
    let protected = Router::new()
        .route("/api/v1/ping", get(ping).post(ping))
        // Like the grant route of the proxy: it is on the main host behind this layer.
        .route("/api/v1/proxy/authorize", get(ping))
        .route_layer(axum::middleware::from_fn_with_state(
            svc.clone(),
            authenticate,
        ));
    let app = router(svc.clone())
        .merge(protected)
        .layer(axum::middleware::from_fn_with_state(
            svc.clone(),
            super::cors,
        ));
    let http = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    Harness {
        svc,
        app,
        issuer,
        db,
        http,
    }
}

async fn ping(Extension(user): Extension<AuthenticatedUser>) -> String {
    format!("{}:{}:{:?}", user.user_id, user.is_admin, user.method)
}

// ---- request helpers ----

fn req(method: Method, uri: &str, headers: &[(&str, &str)]) -> Request<Body> {
    let mut b = Request::builder().method(method).uri(uri);
    for (k, v) in headers {
        b = b.header(*k, *v);
    }
    b.body(Body::empty()).unwrap()
}

async fn send(app: &Router, r: Request<Body>) -> Response {
    app.clone().oneshot(r).await.unwrap()
}

async fn text(res: Response) -> String {
    let bytes = axum::body::to_bytes(res.into_body(), usize::MAX)
        .await
        .unwrap();
    String::from_utf8(bytes.to_vec()).unwrap()
}

async fn json_body(res: Response) -> Value {
    serde_json::from_str(&text(res).await).unwrap()
}

fn location(res: &Response) -> String {
    res.headers()
        .get(header::LOCATION)
        .expect("Location header")
        .to_str()
        .unwrap()
        .to_owned()
}

fn set_cookies(res: &Response) -> Vec<String> {
    res.headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .map(|v| v.to_str().unwrap().to_owned())
        .collect()
}

/// `name=value` of the Set-Cookie header with this name.
fn cookie_pair(res: &Response, name: &str) -> Option<String> {
    set_cookies(res)
        .into_iter()
        .find(|c| c.starts_with(&format!("{name}=")))
        .map(|c| c.split(';').next().unwrap().to_owned())
}

fn set_cookie_line(res: &Response, name: &str) -> String {
    set_cookies(res)
        .into_iter()
        .find(|c| c.starts_with(&format!("{name}=")))
        .unwrap_or_else(|| panic!("no Set-Cookie for {name}"))
}

fn cookie_pair_prefix(res: &Response, prefix: &str) -> Option<String> {
    set_cookies(res)
        .into_iter()
        .find(|c| c.starts_with(prefix))
        .map(|c| c.split(';').next().unwrap().to_owned())
}

fn set_cookie_prefix(res: &Response, prefix: &str) -> String {
    set_cookies(res)
        .into_iter()
        .find(|c| c.starts_with(prefix))
        .unwrap_or_else(|| panic!("no Set-Cookie for {prefix}"))
}

fn query_of(url: &str, key: &str) -> Option<String> {
    Url::parse(url)
        .unwrap()
        .query_pairs()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.into_owned())
}

// ---- browser simulation ----

struct Started {
    authorize_url: String,
    binder: String,
}

/// The browser opens the login URL of the server.
async fn start_login(h: &Harness, query: &str) -> Started {
    let res = send(
        &h.app,
        req(Method::GET, &format!("/api/v1/auth/login?{query}"), &[]),
    )
    .await;
    assert_eq!(res.status(), StatusCode::FOUND, "login start");
    Started {
        authorize_url: location(&res),
        binder: cookie_pair_prefix(&res, "perry_login_").expect("binder cookie"),
    }
}

/// The browser signs in at the provider. It returns the callback path and query.
async fn at_provider(h: &Harness, authorize_url: &str) -> String {
    let res = h.http.get(authorize_url).send().await.unwrap();
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    let target = res
        .headers()
        .get(header::LOCATION)
        .unwrap()
        .to_str()
        .unwrap();
    let url = Url::parse(target).unwrap();
    format!("{}?{}", url.path(), url.query().unwrap())
}

/// The browser returns to the callback of the server.
async fn callback(h: &Harness, path_and_query: &str, cookie: Option<&str>) -> Response {
    let headers: Vec<(&str, &str)> = cookie.map(|c| ("cookie", c)).into_iter().collect();
    send(&h.app, req(Method::GET, path_and_query, &headers)).await
}

/// The full web login. It returns the callback response.
async fn web_login(h: &Harness) -> Response {
    let s = start_login(h, "client=web").await;
    let cb = at_provider(h, &s.authorize_url).await;
    callback(h, &cb, Some(&s.binder)).await
}

/// The full desktop login. It returns the code from the loopback redirect.
async fn desktop_code(h: &Harness) -> String {
    let s = start_login(
        h,
        &format!("client=desktop&redirect={DESKTOP_REDIRECT}&state=nonce-1"),
    )
    .await;
    let cb = at_provider(h, &s.authorize_url).await;
    let res = callback(h, &cb, Some(&s.binder)).await;
    assert_eq!(res.status(), StatusCode::FOUND);
    let loc = location(&res);
    assert!(loc.starts_with(DESKTOP_REDIRECT), "{loc}");
    assert_eq!(query_of(&loc, "state").as_deref(), Some("nonce-1"));
    query_of(&loc, "code").expect("code in redirect")
}

async fn exchange(h: &Harness, code: &str) -> Response {
    let body = json!({"code": code, "name": "my-laptop"}).to_string();
    let r = Request::builder()
        .method(Method::POST)
        .uri("/api/v1/auth/token")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body))
        .unwrap();
    send(&h.app, r).await
}

async fn desktop_token(h: &Harness) -> String {
    let code = desktop_code(h).await;
    let res = exchange(h, &code).await;
    assert_eq!(res.status(), StatusCode::OK);
    json_body(res).await["token"].as_str().unwrap().to_owned()
}

fn bearer(token: &str) -> String {
    format!("Bearer {token}")
}

async fn make_user(h: &Harness, sub: &str) -> String {
    h.db.upsert_user_from_oidc(OidcLogin {
        issuer: "test".into(),
        sub: sub.into(),
        email: None,
        display_name: None,
        is_admin: false,
    })
    .await
    .unwrap()
    .id
}

async fn insert_token(h: &Harness, user: &str, kind: TokenKind, raw: &str, expires: Option<&str>) {
    h.db.create_api_token(NewApiToken {
        user_id: user.into(),
        kind,
        token_hash: hash_secret(raw),
        name: None,
        expires_at: expires.map(str::to_owned),
    })
    .await
    .unwrap();
}

// ---- web login ----

#[tokio::test]
async fn web_login_sets_a_session_cookie() {
    let h = harness().await;
    let s = start_login(&h, "client=web").await;
    // The authorization request uses PKCE S256, a nonce and the groups scope.
    let a = &s.authorize_url;
    assert_eq!(
        query_of(a, "code_challenge_method").as_deref(),
        Some("S256")
    );
    assert!(query_of(a, "nonce").is_some());
    assert!(query_of(a, "state").is_some());
    let scope = query_of(a, "scope").unwrap();
    assert!(
        scope.contains("openid") && scope.contains("groups"),
        "{scope}"
    );
    assert_eq!(
        query_of(a, "redirect_uri").as_deref(),
        Some("http://127.0.0.1:8080/api/v1/auth/callback")
    );
    // The binder cookie is HttpOnly and scoped to the auth paths.
    assert!(s.binder.starts_with("perry_login_"));

    let cb = at_provider(&h, a).await;
    let res = callback(&h, &cb, Some(&s.binder)).await;
    assert_eq!(res.status(), StatusCode::FOUND);
    assert_eq!(location(&res), "/");
    let line = set_cookie_line(&res, "perry_session");
    assert!(line.contains("HttpOnly"), "{line}");
    assert!(line.contains("SameSite=Lax"), "{line}");
    assert!(line.contains("Path=/;"), "{line}");
    assert!(line.contains("Max-Age=604800"), "{line}");
    // http on a loopback host: no Secure flag.
    assert!(!line.contains("Secure"), "{line}");
    // The binder cookie is cleared.
    assert!(set_cookie_prefix(&res, "perry_login_").contains("Max-Age=0"));

    let session = cookie_pair(&res, "perry_session").unwrap();
    let me = send(
        &h.app,
        req(Method::GET, "/api/v1/me", &[("cookie", &session)]),
    )
    .await;
    assert_eq!(me.status(), StatusCode::OK);
    let body = json_body(me).await;
    assert_eq!(body["user"]["email"], "alice@example.com");
    assert_eq!(body["user"]["display_name"], "User alice");
    assert_eq!(body["user"]["is_admin"], false);
    assert!(body["user"].get("oidc_sub").is_none());
}

#[tokio::test]
async fn session_cookie_is_secure_with_an_https_base_url() {
    let h = harness_with("https://perry.example.com", |_| {}).await;
    let res = web_login(&h).await;
    assert_eq!(res.status(), StatusCode::FOUND);
    assert!(set_cookie_line(&res, "perry_session").contains("; Secure"));
    assert!(set_cookie_prefix(&res, "perry_login_").contains("; Secure"));
}

#[tokio::test]
async fn identity_issuer_sets_the_user_key_issuer() {
    let h = harness_with(BASE, |c| {
        c.identity_issuer = Some("https://old-name.example".into())
    })
    .await;
    let res = web_login(&h).await;
    assert_eq!(res.status(), StatusCode::FOUND);
    let old =
        h.db.get_user_by_oidc("https://old-name.example", "alice")
            .await
            .unwrap();
    assert!(old.is_some());
    let real =
        h.db.get_user_by_oidc(&h.issuer.issuer(), "alice")
            .await
            .unwrap();
    assert!(real.is_none());
}

#[tokio::test]
async fn only_the_hash_of_a_session_token_is_stored() {
    let h = harness().await;
    let res = web_login(&h).await;
    let pair = cookie_pair(&res, "perry_session").unwrap();
    let raw = pair.strip_prefix("perry_session=").unwrap();
    assert!(raw.starts_with(TOKEN_PREFIX));
    let user =
        h.db.get_user_by_oidc(&h.issuer.issuer(), "alice")
            .await
            .unwrap()
            .unwrap();
    let rows = h.db.list_api_tokens(&user.id, None).await.unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].kind, TokenKind::WebSession);
    assert_eq!(rows[0].token_hash, hash_secret(raw));
    assert!(rows[0].expires_at.is_some());
    assert!(!String::from_utf8_lossy(&rows[0].token_hash).contains(raw));
}

#[tokio::test]
async fn web_login_returns_to_a_local_path() {
    let h = harness().await;
    let s = start_login(&h, "client=web&redirect=/workspaces/1%3Fa%3Db").await;
    let cb = at_provider(&h, &s.authorize_url).await;
    let res = callback(&h, &cb, Some(&s.binder)).await;
    assert_eq!(location(&res), "/workspaces/1?a=b");
}

#[tokio::test]
async fn web_login_rejects_an_open_redirect() {
    let h = harness().await;
    for bad in [
        "https%3A%2F%2Fevil.example%2F",
        "%2F%2Fevil.example",
        "%2F%5Cevil.example",
        "evil",
    ] {
        let res = send(
            &h.app,
            req(
                Method::GET,
                &format!("/api/v1/auth/login?client=web&redirect={bad}"),
                &[],
            ),
        )
        .await;
        assert_eq!(res.status(), StatusCode::BAD_REQUEST, "{bad}");
        assert_eq!(json_body(res).await["code"], "invalid_request");
    }
    assert_eq!(h.svc.pending_len(), 0);
}

// ---- state and login CSRF ----

#[tokio::test]
async fn callback_rejects_a_bad_state() {
    let h = harness().await;
    let res = callback(&h, "/api/v1/auth/callback?code=x&state=nope", None).await;
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    let res = callback(&h, "/api/v1/auth/callback?code=x", None).await;
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn callback_state_is_single_use() {
    let h = harness().await;
    let s = start_login(&h, "client=web").await;
    let cb = at_provider(&h, &s.authorize_url).await;
    assert_eq!(
        callback(&h, &cb, Some(&s.binder)).await.status(),
        StatusCode::FOUND
    );
    assert_eq!(
        callback(&h, &cb, Some(&s.binder)).await.status(),
        StatusCode::BAD_REQUEST
    );
}

#[tokio::test]
async fn callback_needs_the_cookie_of_the_same_browser() {
    let h = harness().await;
    let s = start_login(&h, "client=web").await;
    let cb = at_provider(&h, &s.authorize_url).await;
    // No cookie: the attacker gave the victim a callback URL of the attacker.
    let res = callback(&h, &cb, None).await;
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    assert!(cookie_pair(&res, "perry_session").is_none());
    // The state is used up, even when the check failed.
    assert_eq!(
        callback(&h, &cb, Some(&s.binder)).await.status(),
        StatusCode::BAD_REQUEST
    );
    // A cookie from another login does not work either.
    let other = start_login(&h, "client=web").await;
    let s = start_login(&h, "client=web").await;
    let cb = at_provider(&h, &s.authorize_url).await;
    assert_eq!(
        callback(&h, &cb, Some(&other.binder)).await.status(),
        StatusCode::BAD_REQUEST
    );
}

#[tokio::test]
async fn two_logins_at_once_do_not_cancel_each_other() {
    let h = harness().await;
    let first = start_login(&h, "client=web").await;
    let second = start_login(&h, "client=web").await;
    assert_ne!(
        first.binder.split('=').next(),
        second.binder.split('=').next()
    );
    // The browser sends both cookies. Each login finds its own.
    let both = format!("{}; {}", first.binder, second.binder);
    let cb1 = at_provider(&h, &first.authorize_url).await;
    let cb2 = at_provider(&h, &second.authorize_url).await;
    assert_eq!(
        callback(&h, &cb2, Some(&both)).await.status(),
        StatusCode::FOUND
    );
    assert_eq!(
        callback(&h, &cb1, Some(&both)).await.status(),
        StatusCode::FOUND
    );
}

#[tokio::test]
async fn callback_with_a_provider_error_fails() {
    let h = harness().await;
    let s = start_login(&h, "client=web").await;
    let state = query_of(&s.authorize_url, "state").unwrap();
    let res = callback(
        &h,
        &format!("/api/v1/auth/callback?error=access_denied&state={state}"),
        Some(&s.binder),
    )
    .await;
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn expired_login_is_rejected() {
    let h = harness_with(BASE, |c| c.login_ttl_secs = 0).await;
    let s = start_login(&h, "client=web").await;
    let cb = at_provider(&h, &s.authorize_url).await;
    assert_eq!(
        callback(&h, &cb, Some(&s.binder)).await.status(),
        StatusCode::BAD_REQUEST
    );
}

#[tokio::test]
async fn bad_id_tokens_are_rejected() {
    for tweaks in [
        Tweaks {
            bad_signature: true,
            ..Tweaks::default()
        },
        Tweaks {
            nonce: Some("other".into()),
            ..Tweaks::default()
        },
        Tweaks {
            audience: Some("other-client".into()),
            ..Tweaks::default()
        },
        Tweaks {
            expired: true,
            ..Tweaks::default()
        },
    ] {
        let h = harness().await;
        h.issuer.set_tweaks(tweaks.clone());
        let res = web_login(&h).await;
        assert_eq!(res.status(), StatusCode::UNAUTHORIZED, "{tweaks:?}");
        assert!(cookie_pair(&res, "perry_session").is_none());
        assert!(h.db.list_users().await.unwrap().is_empty(), "{tweaks:?}");
    }
}

// ---- desktop flow ----

#[tokio::test]
async fn desktop_login_and_code_exchange() {
    let h = harness().await;
    let code = desktop_code(&h).await;
    let res = exchange(&h, &code).await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(
        res.headers().get(header::CACHE_CONTROL).unwrap(),
        "no-store"
    );
    let body = json_body(res).await;
    let token = body["token"].as_str().unwrap();
    assert!(token.starts_with(TOKEN_PREFIX));
    assert!(body["expires_at"].is_string());
    assert_eq!(body["user"]["email"], "alice@example.com");

    let me = send(
        &h.app,
        req(
            Method::GET,
            "/api/v1/me",
            &[("authorization", &bearer(token))],
        ),
    )
    .await;
    assert_eq!(me.status(), StatusCode::OK);
    // The token is a `desktop` token with the requested name.
    let user =
        h.db.get_user_by_oidc(&h.issuer.issuer(), "alice")
            .await
            .unwrap()
            .unwrap();
    let rows =
        h.db.list_api_tokens(&user.id, Some(TokenKind::Desktop))
            .await
            .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].name.as_deref(), Some("my-laptop"));
    assert!(rows[0].last_used_at.is_some());
}

#[tokio::test]
async fn desktop_code_works_once() {
    let h = harness().await;
    let code = desktop_code(&h).await;
    assert_eq!(exchange(&h, &code).await.status(), StatusCode::OK);
    let again = exchange(&h, &code).await;
    assert_eq!(again.status(), StatusCode::BAD_REQUEST);
    assert_eq!(json_body(again).await["code"], "invalid_request");
}

#[tokio::test]
async fn desktop_code_works_once_with_parallel_requests() {
    let h = harness().await;
    let code = desktop_code(&h).await;
    let mut tasks = Vec::new();
    for _ in 0..8 {
        let app = h.app.clone();
        let body = json!({"code": code}).to_string();
        tasks.push(tokio::spawn(async move {
            let r = Request::builder()
                .method(Method::POST)
                .uri("/api/v1/auth/token")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body))
                .unwrap();
            app.oneshot(r).await.unwrap().status()
        }));
    }
    let mut ok = 0;
    for t in tasks {
        if t.await.unwrap() == StatusCode::OK {
            ok += 1;
        }
    }
    assert_eq!(ok, 1);
}

#[tokio::test]
async fn expired_desktop_code_is_rejected() {
    let h = harness_with(BASE, |c| c.code_ttl_secs = 0).await;
    let code = desktop_code(&h).await;
    assert_eq!(exchange(&h, &code).await.status(), StatusCode::BAD_REQUEST);
    let user =
        h.db.get_user_by_oidc(&h.issuer.issuer(), "alice")
            .await
            .unwrap()
            .unwrap();
    assert!(
        h.db.list_api_tokens(&user.id, None)
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn unknown_desktop_code_is_rejected() {
    let h = harness().await;
    assert_eq!(
        exchange(&h, "made-up").await.status(),
        StatusCode::BAD_REQUEST
    );
    // A web login does not make a desktop code.
    let _ = web_login(&h).await;
    assert_eq!(exchange(&h, "").await.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn desktop_login_needs_a_loopback_redirect_and_state() {
    let h = harness().await;
    for bad in [
        "client=desktop&state=s",
        "client=desktop&redirect=https%3A%2F%2Fevil.example%2Fcb&state=s",
        "client=desktop&redirect=http%3A%2F%2Fevil.example%3A80%2Fcb&state=s",
        "client=desktop&redirect=http%3A%2F%2F127.0.0.1%2Fcb&state=s",
        "client=desktop&redirect=http%3A%2F%2F127.0.0.1%3A1%40evil.example%2Fcb&state=s",
        "client=desktop&redirect=http%3A%2F%2Flocalhost.evil.example%3A1%2Fcb&state=s",
        "client=desktop&redirect=http%3A%2F%2F127.0.0.1%3A1%2Fcb",
        "client=desktop&redirect=http%3A%2F%2F127.0.0.1%3A1%2Fcb&state=",
    ] {
        let res = send(
            &h.app,
            req(Method::GET, &format!("/api/v1/auth/login?{bad}"), &[]),
        )
        .await;
        assert_eq!(res.status(), StatusCode::BAD_REQUEST, "{bad}");
    }
    assert_eq!(h.svc.pending_len(), 0);
    // localhost is allowed.
    let res = send(
        &h.app,
        req(
            Method::GET,
            "/api/v1/auth/login?client=desktop&redirect=http%3A%2F%2Flocalhost%3A9%2Fcb&state=s",
            &[],
        ),
    )
    .await;
    assert_eq!(res.status(), StatusCode::FOUND);
}

#[tokio::test]
async fn desktop_state_is_echoed_with_special_characters() {
    let h = harness().await;
    let s = start_login(
        &h,
        &format!("client=desktop&redirect={DESKTOP_REDIRECT}%3Fx%3D1&state=a%26b%3Dc"),
    )
    .await;
    let cb = at_provider(&h, &s.authorize_url).await;
    let res = callback(&h, &cb, Some(&s.binder)).await;
    let loc = location(&res);
    assert!(loc.starts_with("http://127.0.0.1:45678/cb?x=1&"), "{loc}");
    assert_eq!(query_of(&loc, "state").as_deref(), Some("a&b=c"));
    assert_eq!(query_of(&loc, "x").as_deref(), Some("1"));
    // The desktop flow sets no session cookie.
    assert!(cookie_pair(&res, "perry_session").is_none());
}

// ---- tokens: expiry, revoke, kinds ----

#[tokio::test]
async fn logout_revokes_the_token() {
    let h = harness().await;
    let token = desktop_token(&h).await;
    let auth = bearer(&token);
    let res = send(
        &h.app,
        req(
            Method::POST,
            "/api/v1/auth/logout",
            &[("authorization", &auth)],
        ),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    let me = send(
        &h.app,
        req(Method::GET, "/api/v1/me", &[("authorization", &auth)]),
    )
    .await;
    assert_eq!(me.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn logout_revokes_the_web_session_and_clears_the_cookie() {
    let h = harness().await;
    let session = cookie_pair(&web_login(&h).await, "perry_session").unwrap();
    let headers = [("cookie", session.as_str()), ("origin", BASE)];
    let res = send(&h.app, req(Method::POST, "/api/v1/auth/logout", &headers)).await;
    assert_eq!(res.status(), StatusCode::OK);
    assert!(set_cookie_line(&res, "perry_session").contains("Max-Age=0"));
    let me = send(
        &h.app,
        req(Method::GET, "/api/v1/me", &[("cookie", &session)]),
    )
    .await;
    assert_eq!(me.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn revoked_token_is_rejected() {
    let h = harness().await;
    let token = desktop_token(&h).await;
    let user =
        h.db.get_user_by_oidc(&h.issuer.issuer(), "alice")
            .await
            .unwrap()
            .unwrap();
    let row =
        h.db.list_api_tokens(&user.id, None)
            .await
            .unwrap()
            .remove(0);
    let auth = bearer(&token);
    let ok = send(
        &h.app,
        req(Method::GET, "/api/v1/me", &[("authorization", &auth)]),
    )
    .await;
    assert_eq!(ok.status(), StatusCode::OK);
    h.svc.revoke_token(&row.id).await.unwrap();
    let res = send(
        &h.app,
        req(Method::GET, "/api/v1/me", &[("authorization", &auth)]),
    )
    .await;
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn expired_token_is_rejected() {
    let h = harness().await;
    let user = make_user(&h, "bob").await;
    insert_token(
        &h,
        &user,
        TokenKind::Desktop,
        "pry_old",
        Some("2000-01-01T00:00:00.000Z"),
    )
    .await;
    insert_token(
        &h,
        &user,
        TokenKind::Desktop,
        "pry_new",
        Some("2999-01-01T00:00:00.000Z"),
    )
    .await;
    insert_token(&h, &user, TokenKind::Cli, "pry_cli", None).await;
    let get_me = |t: &'static str| {
        let app = h.app.clone();
        async move {
            app.oneshot(req(
                Method::GET,
                "/api/v1/ping",
                &[("authorization", &bearer(t))],
            ))
            .await
            .unwrap()
            .status()
        }
    };
    assert_eq!(get_me("pry_old").await, StatusCode::UNAUTHORIZED);
    assert_eq!(get_me("pry_new").await, StatusCode::OK);
    assert_eq!(get_me("pry_cli").await, StatusCode::OK);
}

#[tokio::test]
async fn token_kinds_do_not_mix() {
    let h = harness().await;
    let user = make_user(&h, "bob").await;
    insert_token(&h, &user, TokenKind::WebSession, "pry_web", None).await;
    insert_token(&h, &user, TokenKind::Desktop, "pry_desk", None).await;
    // A web session token is not a bearer token.
    let res = send(
        &h.app,
        req(
            Method::GET,
            "/api/v1/ping",
            &[("authorization", &bearer("pry_web"))],
        ),
    )
    .await;
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    // A desktop token is not a cookie.
    let res = send(
        &h.app,
        req(
            Method::GET,
            "/api/v1/ping",
            &[("cookie", "perry_session=pry_desk")],
        ),
    )
    .await;
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    // Each works in its place.
    let res = send(
        &h.app,
        req(
            Method::GET,
            "/api/v1/ping",
            &[("cookie", "perry_session=pry_web")],
        ),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
}

#[tokio::test]
async fn deleted_user_loses_the_token() {
    let h = harness().await;
    let user = make_user(&h, "bob").await;
    insert_token(&h, &user, TokenKind::Cli, "pry_cli", None).await;
    h.db.delete_user(&user).await.unwrap();
    let res = send(
        &h.app,
        req(
            Method::GET,
            "/api/v1/ping",
            &[("authorization", &bearer("pry_cli"))],
        ),
    )
    .await;
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
}

// ---- middleware ----

#[tokio::test]
async fn missing_credentials_give_a_protocol_error() {
    let h = harness().await;
    for uri in ["/api/v1/ping", "/api/v1/me"] {
        let res = send(&h.app, req(Method::GET, uri, &[])).await;
        assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(
            res.headers().get(header::WWW_AUTHENTICATE).unwrap(),
            "Bearer"
        );
        let body = json_body(res).await;
        assert_eq!(body["code"], "unauthorized");
        assert!(body["message"].is_string());
    }
    let res = send(&h.app, req(Method::POST, "/api/v1/auth/logout", &[])).await;
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
}

const HTML: &str = "text/html,application/xhtml+xml,*/*;q=0.8";

#[tokio::test]
async fn a_browser_without_a_session_goes_to_the_login() {
    let h = harness().await;
    let res = send(
        &h.app,
        req(Method::GET, "/api/v1/ping?a=b&c=d%26e", &[("accept", HTML)]),
    )
    .await;
    assert_eq!(res.status(), StatusCode::FOUND);
    let to = location(&res);
    assert!(
        to.starts_with("/api/v1/auth/login?client=web&redirect="),
        "{to}"
    );
    assert_eq!(
        query_of(&format!("{BASE}{to}"), "redirect").as_deref(),
        Some("/api/v1/ping?a=b&c=d%26e")
    );
    assert_eq!(
        res.headers().get(header::CACHE_CONTROL).unwrap(),
        "no-store"
    );
    // HEAD works the same way.
    let res = send(
        &h.app,
        req(Method::HEAD, "/api/v1/ping", &[("accept", HTML)]),
    )
    .await;
    assert_eq!(res.status(), StatusCode::FOUND);
}

#[tokio::test]
async fn the_login_redirect_leads_back_to_the_page() {
    let h = harness().await;
    let res = send(
        &h.app,
        req(
            Method::GET,
            "/api/v1/ping?a=b&c=d",
            &[("accept", "text/html")],
        ),
    )
    .await;
    let to = location(&res);
    // Follow the redirect to the login route, then the provider and the callback.
    let started = send(&h.app, req(Method::GET, &to, &[])).await;
    assert_eq!(started.status(), StatusCode::FOUND);
    let binder = cookie_pair_prefix(&started, "perry_login_").expect("binder cookie");
    let cb = at_provider(&h, &location(&started)).await;
    let done = callback(&h, &cb, Some(&binder)).await;
    assert_eq!(location(&done), "/api/v1/ping?a=b&c=d");
    // The session cookie now opens the page.
    let session = cookie_pair(&done, "perry_session").unwrap();
    let res = send(
        &h.app,
        req(
            Method::GET,
            "/api/v1/ping?a=b&c=d",
            &[("accept", "text/html"), ("cookie", &session)],
        ),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
}

#[tokio::test]
async fn the_proxy_grant_route_returns_after_the_login() {
    let h = harness().await;
    let grant =
        "/api/v1/proxy/authorize?host=3000--demo.apps.perry.test&return=%2Fa%3Fb%3D1&bind=abc";
    let res = send(&h.app, req(Method::GET, grant, &[("accept", HTML)])).await;
    assert_eq!(res.status(), StatusCode::FOUND);
    let started = send(&h.app, req(Method::GET, &location(&res), &[])).await;
    let binder = cookie_pair_prefix(&started, "perry_login_").expect("binder cookie");
    let cb = at_provider(&h, &location(&started)).await;
    let done = callback(&h, &cb, Some(&binder)).await;
    assert_eq!(location(&done), grant);
}

#[tokio::test]
async fn an_expired_session_cookie_goes_to_the_login_too() {
    let h = harness().await;
    let res = send(
        &h.app,
        req(
            Method::GET,
            "/api/v1/ping",
            &[
                ("accept", "text/html"),
                ("cookie", "perry_session=pry_unknown"),
            ],
        ),
    )
    .await;
    assert_eq!(res.status(), StatusCode::FOUND);
}

#[tokio::test]
async fn api_clients_get_the_json_error() {
    let h = harness().await;
    for accept in [
        None,
        Some("*/*"),
        Some("application/json"),
        Some("text/html;q=0"),
        Some("text/htmlx"),
    ] {
        let headers: Vec<(&str, &str)> = accept.map(|a| ("accept", a)).into_iter().collect();
        let res = send(&h.app, req(Method::GET, "/api/v1/ping", &headers)).await;
        assert_eq!(res.status(), StatusCode::UNAUTHORIZED, "{accept:?}");
        assert_eq!(json_body(res).await["code"], "unauthorized");
    }
    // A write, an upgrade and a bad bearer token are not page loads.
    for (method, extra) in [
        (Method::POST, ("accept", "text/html")),
        (Method::GET, ("upgrade", "websocket")),
        (Method::GET, ("authorization", "Bearer pry_unknown")),
    ] {
        let res = send(
            &h.app,
            req(method, "/api/v1/ping", &[("accept", "text/html"), extra]),
        )
        .await;
        assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    }
}

#[tokio::test]
async fn the_login_redirect_never_leaves_the_server() {
    let h = harness().await;
    // A request path that is not an accepted return path gets the JSON error.
    for uri in ["//evil.example/x", "/a%5Cb"] {
        let res = send(&h.app, req(Method::GET, uri, &[("accept", "text/html")])).await;
        assert_ne!(res.status(), StatusCode::FOUND, "{uri}");
    }
    // The redirect is relative and the login route checks the return path again.
    let res = send(
        &h.app,
        req(Method::GET, "/api/v1/ping", &[("accept", "text/html")]),
    )
    .await;
    assert!(location(&res).starts_with('/'));
    assert!(!location(&res).starts_with("//"));
}

#[tokio::test]
async fn dev_mode_has_no_login_redirect() {
    let h = harness_with(BASE, |c| {
        c.mode = crate::auth::AuthMode::Dev;
        c.issuer = None;
    })
    .await;
    let res = send(
        &h.app,
        req(Method::GET, "/api/v1/ping", &[("accept", "text/html")]),
    )
    .await;
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn bad_authorization_header_does_not_fall_back_to_the_cookie() {
    let h = harness().await;
    let session = cookie_pair(&web_login(&h).await, "perry_session").unwrap();
    for auth in ["Basic abc", "Bearer ", "Bearer pry_unknown", "pry_x"] {
        let res = send(
            &h.app,
            req(
                Method::GET,
                "/api/v1/ping",
                &[("authorization", auth), ("cookie", &session)],
            ),
        )
        .await;
        assert_eq!(res.status(), StatusCode::UNAUTHORIZED, "{auth}");
    }
}

#[tokio::test]
async fn the_middleware_sets_the_identity() {
    let h = harness().await;
    let session = cookie_pair(&web_login(&h).await, "perry_session").unwrap();
    let res = send(
        &h.app,
        req(Method::GET, "/api/v1/ping", &[("cookie", &session)]),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    let user =
        h.db.get_user_by_oidc(&h.issuer.issuer(), "alice")
            .await
            .unwrap()
            .unwrap();
    assert_eq!(text(res).await, format!("{}:false:Cookie", user.id));
}

#[tokio::test]
async fn the_middleware_reads_the_admin_flag_at_each_request() {
    let h = harness().await;
    let token = desktop_token(&h).await;
    let user =
        h.db.get_user_by_oidc(&h.issuer.issuer(), "alice")
            .await
            .unwrap()
            .unwrap();
    h.db.set_user_admin(&user.id, true).await.unwrap();
    let res = send(
        &h.app,
        req(
            Method::GET,
            "/api/v1/ping",
            &[("authorization", &bearer(&token))],
        ),
    )
    .await;
    assert_eq!(text(res).await, format!("{}:true:Bearer", user.id));
}

// ---- CSRF ----

#[tokio::test]
async fn cookie_requests_need_a_matching_origin() {
    let h = harness_with(BASE, |c| {
        c.allowed_origins = vec!["http://localhost:5173".into()]
    })
    .await;
    let session = cookie_pair(&web_login(&h).await, "perry_session").unwrap();
    let c = session.as_str();
    type Case<'a> = (Method, &'a [(&'a str, &'a str)], StatusCode);
    let cases: &[Case] = &[
        // Unsafe methods need a good Origin or Referer.
        (Method::POST, &[("cookie", c)], StatusCode::FORBIDDEN),
        (
            Method::POST,
            &[("cookie", c), ("origin", "http://evil.example")],
            StatusCode::FORBIDDEN,
        ),
        (
            Method::POST,
            &[("cookie", c), ("origin", "null")],
            StatusCode::FORBIDDEN,
        ),
        (
            Method::POST,
            &[("cookie", c), ("referer", "http://evil.example/x")],
            StatusCode::FORBIDDEN,
        ),
        (
            Method::POST,
            &[("cookie", c), ("origin", BASE)],
            StatusCode::OK,
        ),
        (
            Method::POST,
            &[("cookie", c), ("origin", "http://localhost:5173")],
            StatusCode::OK,
        ),
        (
            Method::POST,
            &[("cookie", c), ("referer", "http://127.0.0.1:8080/page")],
            StatusCode::OK,
        ),
        // Safe methods pass without Origin. A foreign Origin fails (for example a WebSocket).
        (Method::GET, &[("cookie", c)], StatusCode::OK),
        (
            Method::GET,
            &[("cookie", c), ("origin", "http://evil.example")],
            StatusCode::FORBIDDEN,
        ),
    ];
    for (method, headers, want) in cases {
        let res = send(&h.app, req(method.clone(), "/api/v1/ping", headers)).await;
        assert_eq!(res.status(), *want, "{method} {headers:?}");
    }
}

#[tokio::test]
async fn bearer_requests_need_no_origin() {
    let h = harness().await;
    let token = desktop_token(&h).await;
    let res = send(
        &h.app,
        req(
            Method::POST,
            "/api/v1/ping",
            &[("authorization", &bearer(&token))],
        ),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
}

// ---- admin group mapping ----

async fn login_as(h: &Harness, user: MockUser) -> crate::db::User {
    let sub = user.sub.clone();
    h.issuer.set_user(user);
    assert_eq!(web_login(h).await.status(), StatusCode::FOUND);
    h.db.get_user_by_oidc(&h.issuer.issuer(), &sub)
        .await
        .unwrap()
        .unwrap()
}

#[tokio::test]
async fn admin_group_in_the_id_token_gives_admin() {
    let h = harness().await;
    let mut u = MockUser::new("root");
    u.groups = vec!["dev".into(), "perry-admins".into()];
    assert!(login_as(&h, u).await.is_admin);
    let mut u = MockUser::new("plain");
    u.groups = vec!["dev".into(), "perry-admins-not".into()];
    assert!(!login_as(&h, u).await.is_admin);
    assert!(!login_as(&h, MockUser::new("nogroups")).await.is_admin);
}

#[tokio::test]
async fn admin_group_in_userinfo_gives_admin() {
    let h = harness().await;
    let mut u = MockUser::new("root");
    u.groups = vec!["perry-admins".into()];
    u.groups_in = GroupsIn::Userinfo;
    assert!(login_as(&h, u).await.is_admin);
    let mut u = MockUser::new("none");
    u.groups = vec!["perry-admins".into()];
    u.groups_in = GroupsIn::Nowhere;
    assert!(!login_as(&h, u).await.is_admin);
}

#[tokio::test]
async fn admin_flag_follows_the_group_at_each_login() {
    let h = harness().await;
    let mut u = MockUser::new("carol");
    u.groups = vec!["perry-admins".into()];
    assert!(login_as(&h, u).await.is_admin);
    assert!(!login_as(&h, MockUser::new("carol")).await.is_admin);
    assert_eq!(h.db.list_users().await.unwrap().len(), 1);
}

#[tokio::test]
async fn no_admin_group_in_config_means_no_admin() {
    let h = harness_with(BASE, |c| c.admin_group = None).await;
    let mut u = MockUser::new("root");
    u.groups = vec!["perry-admins".into()];
    assert!(!login_as(&h, u).await.is_admin);
}

// ---- dev mode ----

async fn dev_harness() -> Harness {
    harness_with(BASE, |c| {
        c.mode = AuthMode::Dev;
        c.issuer = None;
        c.client_id = None;
        c.client_secret = None;
    })
    .await
}

#[tokio::test]
async fn dev_header_creates_and_selects_users() {
    let h = dev_harness().await;
    let res = send(
        &h.app,
        req(Method::GET, "/api/v1/ping", &[("x-perry-dev-user", "dana")]),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    let user =
        h.db.get_user_by_oidc(DEV_ISSUER, "dana")
            .await
            .unwrap()
            .unwrap();
    assert_eq!(text(res).await, format!("{}:false:Dev", user.id));
    // The same name selects the same user. Another name makes another user.
    let _ = send(
        &h.app,
        req(Method::GET, "/api/v1/ping", &[("x-perry-dev-user", "dana")]),
    )
    .await;
    let _ = send(
        &h.app,
        req(Method::GET, "/api/v1/ping", &[("x-perry-dev-user", "erin")]),
    )
    .await;
    assert_eq!(h.db.list_users().await.unwrap().len(), 2);
    let me = send(
        &h.app,
        req(Method::GET, "/api/v1/me", &[("x-perry-dev-user", "dana")]),
    )
    .await;
    assert_eq!(json_body(me).await["user"]["display_name"], "dana");
}

#[tokio::test]
async fn dev_header_with_a_bad_name_is_rejected() {
    let h = dev_harness().await;
    for bad in ["", "a b", "a/b", &"x".repeat(65)] {
        let res = send(
            &h.app,
            req(Method::GET, "/api/v1/ping", &[("x-perry-dev-user", bad)]),
        )
        .await;
        assert_eq!(res.status(), StatusCode::UNAUTHORIZED, "{bad:?}");
    }
    assert!(h.db.list_users().await.unwrap().is_empty());
    let res = send(&h.app, req(Method::GET, "/api/v1/ping", &[])).await;
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn dev_header_is_ignored_in_oidc_mode() {
    let h = harness().await;
    let res = send(
        &h.app,
        req(
            Method::GET,
            "/api/v1/ping",
            &[("x-perry-dev-user", "mallory")],
        ),
    )
    .await;
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    assert!(h.db.list_users().await.unwrap().is_empty());
}

#[tokio::test]
async fn login_is_not_found_in_dev_mode() {
    let h = dev_harness().await;
    let res = send(
        &h.app,
        req(Method::GET, "/api/v1/auth/login?client=web", &[]),
    )
    .await;
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
    assert_eq!(json_body(res).await["code"], "not_found");
}

// ---- configuration ----

async fn build(base: &str, cfg: AuthConfig) -> Result<AuthService, AuthError> {
    let db = Db::open_memory(SecretsKey::from_slice(&[7u8; 32]).unwrap())
        .await
        .unwrap();
    AuthService::new(cfg, base, db).await
}

#[tokio::test]
async fn config_is_checked() {
    let issuer = MockIssuer::start().await;
    let ok = || AuthConfig {
        issuer: Some(issuer.issuer()),
        client_id: Some("perry".into()),
        client_secret: Some("s".into()),
        ..AuthConfig::default()
    };
    assert!(build(BASE, ok()).await.is_ok());
    // Missing fields.
    assert!(build(BASE, AuthConfig::default()).await.is_err());
    assert!(
        build(
            BASE,
            AuthConfig {
                client_secret: None,
                ..ok()
            }
        )
        .await
        .is_err()
    );
    assert!(
        build(
            BASE,
            AuthConfig {
                client_id: None,
                ..ok()
            }
        )
        .await
        .is_err()
    );
    // Both secret sources.
    let both = AuthConfig {
        client_secret_file: Some("/nonexistent".into()),
        ..ok()
    };
    assert!(build(BASE, both).await.is_err());
    // The base URL.
    assert!(build("not a url", ok()).await.is_err());
    assert!(build("ftp://perry.example", ok()).await.is_err());
    // An insecure cookie only on a loopback host.
    let insecure = AuthConfig {
        cookie_secure: Some(false),
        ..ok()
    };
    assert!(
        build("https://perry.example.com", insecure.clone())
            .await
            .is_err()
    );
    assert!(build("http://localhost:8080", insecure).await.is_ok());
    // Plain http on a public host would give a cookie without Secure. The server refuses it.
    assert!(build("http://perry.example.com", ok()).await.is_err());
    // Bad cookie name and origin.
    assert!(
        build(
            BASE,
            AuthConfig {
                cookie_name: "a b".into(),
                ..ok()
            }
        )
        .await
        .is_err()
    );
    let bad_origin = AuthConfig {
        allowed_origins: vec!["http://x.example/path".into()],
        ..ok()
    };
    assert!(build(BASE, bad_origin).await.is_err());
    // A provider that does not answer.
    let dead = AuthConfig {
        issuer: Some("http://127.0.0.1:1".into()),
        ..ok()
    };
    assert!(matches!(
        build(BASE, dead).await,
        Err(AuthError::Discovery(_))
    ));
}

#[tokio::test]
async fn client_secret_can_come_from_a_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("secret");
    std::fs::write(&path, format!("{CLIENT_SECRET}\n")).unwrap();
    let h = harness_with(BASE, |c| {
        c.client_secret = None;
        c.client_secret_file = Some(path);
    })
    .await;
    assert_eq!(web_login(&h).await.status(), StatusCode::FOUND);
    // A wrong secret fails at the token endpoint.
    let h = harness_with(BASE, |c| c.client_secret = Some("wrong".into())).await;
    assert_eq!(web_login(&h).await.status(), StatusCode::UNAUTHORIZED);
}

#[test]
fn config_parses_from_toml_and_hides_the_secret() {
    let cfg: AuthConfig = toml_like(json!({
        "issuer": "https://auth.example.com",
        "client_id": "perry",
        "client_secret": "super-secret-value",
        "admin_group": "perry-admins",
    }));
    assert_eq!(cfg.mode, AuthMode::Oidc);
    assert_eq!(cfg.scopes, ["profile", "email", "groups"]);
    assert_eq!(cfg.session_ttl_secs, 7 * 24 * 3600);
    assert!(!format!("{cfg:?}").contains("super-secret-value"));
    assert!(serde_json::from_value::<AuthConfig>(json!({"typo": 1})).is_err());
}

fn toml_like(v: Value) -> AuthConfig {
    serde_json::from_value(v).unwrap()
}

#[tokio::test]
async fn pending_logins_are_bounded_and_cleaned() {
    use super::state::Store;
    use std::time::Duration;
    let store: Store<u8> = Store::new(2);
    store
        .insert(b"a".to_vec(), 1, Duration::from_secs(60))
        .unwrap();
    store.insert(b"b".to_vec(), 2, Duration::ZERO).unwrap();
    // The store is full. The expired entry makes room.
    store
        .insert(b"c".to_vec(), 3, Duration::from_secs(60))
        .unwrap();
    assert_eq!(store.len(), 2);
    assert!(matches!(
        store.insert(b"d".to_vec(), 4, Duration::from_secs(60)),
        Err(AuthError::TooManyPending)
    ));
    assert_eq!(store.take(b"a"), Some(1));
    assert_eq!(store.take(b"a"), None);
}

#[tokio::test]
async fn method_checks() {
    let h = harness().await;
    let res = send(
        &h.app,
        req(Method::POST, "/api/v1/auth/login?client=web", &[]),
    )
    .await;
    assert_eq!(res.status(), StatusCode::METHOD_NOT_ALLOWED);
    let res = send(&h.app, req(Method::GET, "/api/v1/auth/token", &[])).await;
    assert_eq!(res.status(), StatusCode::METHOD_NOT_ALLOWED);
}

#[tokio::test]
async fn the_web_app_index_sends_a_browser_to_the_login() {
    let h = harness().await;
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("index.html"), "<html>perry app</html>").unwrap();
    std::fs::write(dir.path().join("app.js"), "export {}").unwrap();
    let web = crate::web::prepare(&crate::web::WebConfig {
        dir: Some(dir.path().to_owned()),
        ..Default::default()
    })
    .unwrap();
    let app = h
        .app
        .clone()
        .fallback_service(crate::web::router(web, h.svc.clone()));
    let user = make_user(&h, "bob").await;
    insert_token(&h, &user, TokenKind::WebSession, "pry_web", None).await;
    let session = "perry_session=pry_web";

    // A page load without a session goes to the login with a local return path.
    for (uri, back) in [("/", "%2F"), ("/sessions/1?x=y", "%2Fsessions%2F1%3Fx%3Dy")] {
        let res = send(&app, req(Method::GET, uri, &[("accept", "text/html")])).await;
        assert_eq!(res.status(), StatusCode::FOUND, "{uri}");
        assert_eq!(
            location(&res),
            format!("/api/v1/auth/login?client=web&redirect={back}")
        );
    }
    // A script request without a session is not redirected: the asset is public.
    let res = send(&app, req(Method::GET, "/app.js", &[("accept", "*/*")])).await;
    assert_eq!(res.status(), StatusCode::OK);
    // With the session cookie the page opens.
    let res = send(
        &app,
        req(
            Method::GET,
            "/",
            &[("accept", "text/html"), ("cookie", session)],
        ),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(text(res).await, "<html>perry app</html>");
    // Same-origin API calls of the page work with the cookie. A foreign origin does not.
    let res = send(
        &app,
        req(
            Method::POST,
            "/api/v1/ping",
            &[("cookie", session), ("origin", BASE)],
        ),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    let res = send(
        &app,
        req(
            Method::GET,
            "/api/v1/ping",
            &[("cookie", session), ("origin", "https://evil.example")],
        ),
    )
    .await;
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
    // An unknown API path is not the index, even for a browser.
    let res = send(
        &app,
        req(
            Method::GET,
            "/api/v1/nope",
            &[("accept", "text/html"), ("cookie", session)],
        ),
    )
    .await;
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
}

/// A browser that keeps no cookies must not loop between the page and the login. The callback
/// needs the binder cookie of the login start. Without it the callback gives a 400 page, and
/// the browser stops. This test follows the redirects by hand, like such a browser, and sends
/// no cookie at all.
#[tokio::test]
async fn a_browser_without_cookies_cannot_loop_between_the_page_and_the_login() {
    let h = harness().await;
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("index.html"), "<html>perry app</html>").unwrap();
    let web = crate::web::prepare(&crate::web::WebConfig {
        dir: Some(dir.path().to_owned()),
        ..Default::default()
    })
    .unwrap();
    let app = h
        .app
        .clone()
        .fallback_service(crate::web::router(web, h.svc.clone()));

    // Round 1: the page sends the browser to the login.
    let res = send(&app, req(Method::GET, "/", &[("accept", "text/html")])).await;
    assert_eq!(res.status(), StatusCode::FOUND);
    let login = location(&res);
    assert_eq!(login, "/api/v1/auth/login?client=web&redirect=%2F");
    // The login redirects to the provider. The browser drops the binder cookie.
    let res = send(&app, req(Method::GET, &login, &[])).await;
    assert_eq!(res.status(), StatusCode::FOUND);
    assert!(cookie_pair_prefix(&res, "perry_login_").is_some());
    let authorize_url = location(&res);
    // The provider sends the browser back to the callback. The browser sends no cookie.
    let cb = at_provider(&h, &authorize_url).await;
    let res = callback(&h, &cb, None).await;
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    // The answer is an error and not a redirect. There is no session and no way back.
    assert!(res.headers().get(header::LOCATION).is_none());
    assert!(cookie_pair(&res, "perry_session").is_none());

    // The state is used up. A second callback with the same URL fails the same way.
    let res = callback(&h, &cb, None).await;
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    assert!(res.headers().get(header::LOCATION).is_none());

    // A cookie that belongs to another login does not help.
    let other = start_login(&h, "client=web").await;
    let s = start_login(&h, "client=web").await;
    let cb = at_provider(&h, &s.authorize_url).await;
    let res = callback(&h, &cb, Some(&other.binder)).await;
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    assert!(res.headers().get(header::LOCATION).is_none());
    assert!(cookie_pair(&res, "perry_session").is_none());
}

// ---- hosted client (design-v7 section 7) ----

const VERIFIER: &str = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
const CHALLENGE: &str = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";

fn hosted_query(redirect: &str, state: &str, challenge: &str) -> String {
    format!(
        "client=hosted&redirect={}&state={state}&code_challenge={challenge}",
        url::form_urlencoded::byte_serialize(redirect.as_bytes()).collect::<String>()
    )
}

async fn hosted_code(h: &Harness) -> String {
    let s = start_login(h, &hosted_query(HOSTED_REDIRECT, "n-1", CHALLENGE)).await;
    let cb = at_provider(h, &s.authorize_url).await;
    let res = callback(h, &cb, Some(&s.binder)).await;
    assert_eq!(res.status(), StatusCode::FOUND);
    let loc = location(&res);
    assert!(loc.starts_with(HOSTED_REDIRECT), "{loc}");
    assert_eq!(query_of(&loc, "state").as_deref(), Some("n-1"));
    query_of(&loc, "code").expect("code in redirect")
}

async fn exchange_with(h: &Harness, body: Value) -> Response {
    let r = Request::builder()
        .method(Method::POST)
        .uri("/api/v1/auth/token")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    send(&h.app, r).await
}

#[tokio::test]
async fn hosted_login_needs_a_trusted_redirect() {
    let h = harness().await;
    let login = |q: String| {
        let h = &h;
        async move {
            send(
                &h.app,
                req(Method::GET, &format!("/api/v1/auth/login?{q}"), &[]),
            )
            .await
        }
    };
    for bad in [
        "https://evil.example/cb",
        "https://app.example:8443/cb",
        "http://app.example/cb",
        "https://app.example/cb#x",
        "https://app.example/cb?code=1",
        "https://user@app.example/cb",
        "http://127.0.0.1:5173/cb",
        "",
    ] {
        let res = login(hosted_query(bad, "n", CHALLENGE)).await;
        assert_eq!(res.status(), StatusCode::BAD_REQUEST, "{bad}");
    }
    // The state and the challenge are required.
    for q in [
        format!("client=hosted&redirect={HOSTED_REDIRECT}&code_challenge={CHALLENGE}"),
        format!("client=hosted&redirect={HOSTED_REDIRECT}&state=n"),
        hosted_query(HOSTED_REDIRECT, "n", "short"),
        hosted_query(HOSTED_REDIRECT, "n", &"!".repeat(43)),
    ] {
        assert_eq!(login(q).await.status(), StatusCode::BAD_REQUEST);
    }
    // localhost over http is allowed when the list has it.
    let res = login(hosted_query("http://localhost:5173/cb", "n", CHALLENGE)).await;
    assert_eq!(res.status(), StatusCode::FOUND);
    // The origin of the served client is trusted too.
    let res = login(hosted_query("http://127.0.0.1:8080/cb", "n", CHALLENGE)).await;
    assert_eq!(
        res.status(),
        StatusCode::BAD_REQUEST,
        "http only for localhost"
    );
}

#[tokio::test]
async fn hosted_code_needs_the_verifier() {
    let h = harness().await;
    let code = hosted_code(&h).await;
    let res = exchange_with(&h, json!({"code": code, "code_verifier": VERIFIER})).await;
    assert_eq!(res.status(), StatusCode::OK);
    let body = json_body(res).await;
    let token = body["token"].as_str().unwrap().to_owned();
    assert!(token.starts_with(TOKEN_PREFIX));
    let me = send(
        &h.app,
        req(
            Method::GET,
            "/api/v1/me",
            &[("authorization", &bearer(&token))],
        ),
    )
    .await;
    assert_eq!(me.status(), StatusCode::OK);
}

#[tokio::test]
async fn hosted_code_with_a_missing_or_wrong_verifier_fails_and_is_used_up() {
    let h = harness().await;
    for body in [
        json!({}),
        json!({"code_verifier": "short"}),
        json!({"code_verifier": "x".repeat(43)}),
    ] {
        let code = hosted_code(&h).await;
        let mut body = body;
        body["code"] = json!(code);
        let res = exchange_with(&h, body).await;
        assert_eq!(res.status(), StatusCode::BAD_REQUEST);
        // The code is gone, also for the right verifier.
        let again = exchange_with(&h, json!({"code": code, "code_verifier": VERIFIER})).await;
        assert_eq!(again.status(), StatusCode::BAD_REQUEST);
    }
}

#[tokio::test]
async fn hosted_code_works_once() {
    let h = harness().await;
    let code = hosted_code(&h).await;
    let ok = exchange_with(&h, json!({"code": code, "code_verifier": VERIFIER})).await;
    assert_eq!(ok.status(), StatusCode::OK);
    let again = exchange_with(&h, json!({"code": code, "code_verifier": VERIFIER})).await;
    assert_eq!(again.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn desktop_code_needs_no_verifier() {
    let h = harness().await;
    let code = desktop_code(&h).await;
    let res = exchange_with(&h, json!({"code": code})).await;
    assert_eq!(res.status(), StatusCode::OK);
}

fn with_origin(method: Method, uri: &str, origin: &str, extra: &[(&str, &str)]) -> Request<Body> {
    let mut headers = vec![("origin", origin)];
    headers.extend_from_slice(extra);
    req(method, uri, &headers)
}

fn header_str(res: &Response, name: &str) -> Option<String> {
    res.headers()
        .get(name)
        .map(|v| v.to_str().unwrap().to_owned())
}

#[tokio::test]
async fn cors_preflight_for_a_trusted_origin() {
    let h = harness().await;
    let res = send(
        &h.app,
        with_origin(
            Method::OPTIONS,
            "/api/v1/ping",
            HOSTED,
            &[
                ("access-control-request-method", "POST"),
                (
                    "access-control-request-headers",
                    "authorization,content-type",
                ),
            ],
        ),
    )
    .await;
    assert_eq!(res.status(), StatusCode::NO_CONTENT);
    assert_eq!(
        header_str(&res, "access-control-allow-origin").as_deref(),
        Some(HOSTED)
    );
    let headers = header_str(&res, "access-control-allow-headers").unwrap();
    assert!(headers.contains("Authorization") && headers.contains("Content-Type"));
    assert!(headers.contains("If-None-Match"));
    assert!(
        header_str(&res, "access-control-allow-methods")
            .unwrap()
            .contains("POST")
    );
    assert!(header_str(&res, "access-control-allow-credentials").is_none());
    assert!(header_str(&res, "vary").unwrap().contains("Origin"));
}

#[tokio::test]
async fn cors_preflight_for_an_untrusted_origin_has_no_headers() {
    let h = harness().await;
    let res = send(
        &h.app,
        with_origin(
            Method::OPTIONS,
            "/api/v1/ping",
            "https://evil.example",
            &[("access-control-request-method", "GET")],
        ),
    )
    .await;
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
    assert!(header_str(&res, "access-control-allow-origin").is_none());
    assert!(header_str(&res, "vary").unwrap().contains("Origin"));
}

#[tokio::test]
async fn cors_headers_on_answers_and_errors() {
    let h = harness().await;
    // A trusted origin gets the header on a 401 too.
    let res = send(
        &h.app,
        with_origin(Method::GET, "/api/v1/ping", HOSTED, &[]),
    )
    .await;
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(
        header_str(&res, "access-control-allow-origin").as_deref(),
        Some(HOSTED)
    );
    assert!(header_str(&res, "access-control-allow-credentials").is_none());
    // The served origin is trusted.
    let res = send(&h.app, with_origin(Method::GET, "/api/v1/ping", BASE, &[])).await;
    assert_eq!(
        header_str(&res, "access-control-allow-origin").as_deref(),
        Some(BASE)
    );
    // An untrusted origin gets none, but `Vary`.
    let res = send(
        &h.app,
        with_origin(Method::GET, "/api/v1/ping", "https://evil.example", &[]),
    )
    .await;
    assert!(header_str(&res, "access-control-allow-origin").is_none());
    assert!(header_str(&res, "vary").unwrap().contains("Origin"));
    // No `Origin`: no CORS headers.
    let res = send(&h.app, req(Method::GET, "/api/v1/ping", &[])).await;
    assert!(header_str(&res, "access-control-allow-origin").is_none());
    // The token route is in the API: a trusted origin can read the answer.
    let res = send(
        &h.app,
        with_origin(Method::POST, "/api/v1/auth/token", HOSTED, &[]),
    )
    .await;
    assert_eq!(
        header_str(&res, "access-control-allow-origin").as_deref(),
        Some(HOSTED)
    );
    // Paths outside `/api/v1` are not touched.
    let res = send(&h.app, with_origin(Method::GET, "/other", HOSTED, &[])).await;
    assert!(header_str(&res, "access-control-allow-origin").is_none());
}

// ---- WebSocket auth of a browser ----

fn ws_headers<'a>(origin: Option<&'a str>, protocols: &'a str) -> Vec<(&'a str, &'a str)> {
    let mut h = vec![
        ("upgrade", "websocket"),
        ("connection", "upgrade"),
        ("sec-websocket-protocol", protocols),
    ];
    if let Some(o) = origin {
        h.push(("origin", o));
    }
    h
}

#[tokio::test]
async fn websocket_accepts_a_bearer_subprotocol_from_a_trusted_origin() {
    let h = harness().await;
    let token = desktop_token(&h).await;
    let proto = format!("perry.v1, perry.bearer.{token}");
    for origin in [Some(HOSTED), Some(BASE), None] {
        let res = send(
            &h.app,
            req(Method::GET, "/api/v1/ping", &ws_headers(origin, &proto)),
        )
        .await;
        assert_eq!(res.status(), StatusCode::OK, "{origin:?}");
    }
}

#[tokio::test]
async fn websocket_subprotocol_errors() {
    let h = harness().await;
    let token = desktop_token(&h).await;
    let get = |origin: Option<&str>, proto: String| {
        let h = &h;
        let origin = origin.map(str::to_owned);
        async move {
            send(
                &h.app,
                req(
                    Method::GET,
                    "/api/v1/ping",
                    &ws_headers(origin.as_deref(), &proto),
                ),
            )
            .await
            .status()
        }
    };
    // An untrusted origin is refused, also with a good token.
    let good = format!("perry.v1, perry.bearer.{token}");
    assert_eq!(
        get(Some("https://evil.example"), good.clone()).await,
        StatusCode::FORBIDDEN
    );
    // A wrong token.
    assert_eq!(
        get(Some(HOSTED), "perry.v1, perry.bearer.pry_nope".into()).await,
        StatusCode::UNAUTHORIZED
    );
    // Two bearers.
    assert_eq!(
        get(Some(HOSTED), format!("{good}, perry.bearer.{token}")).await,
        StatusCode::UNAUTHORIZED
    );
    // No `perry.v1` next to the bearer.
    assert_eq!(
        get(Some(HOSTED), format!("perry.bearer.{token}")).await,
        StatusCode::BAD_REQUEST
    );
    // No credential.
    assert_eq!(
        get(Some(HOSTED), "perry.v1".into()).await,
        StatusCode::UNAUTHORIZED
    );
    // The subprotocol is not a credential outside a WebSocket upgrade.
    let res = send(
        &h.app,
        req(
            Method::GET,
            "/api/v1/ping",
            &[("origin", HOSTED), ("sec-websocket-protocol", &good)],
        ),
    )
    .await;
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
}
