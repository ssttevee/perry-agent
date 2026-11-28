//! Tests with a fake upstream on 127.0.0.1. No Docker and no network.

use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::Request;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::http::{HeaderMap, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::Response;
use axum::routing::{any, get};
use futures_util::{SinkExt, StreamExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::tungstenite::Message as WsMsg;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

use super::*;
use crate::db::{Db, NewWorkspace, OidcLogin, Role, SecretsKey, UpdateWorkspace};
use crate::identity::{AuthMethod, AuthenticatedUser};

const MAIN: &str = "perry.test";
const BASE: &str = "ws.perry.test";
const HOST: &str = "3000--demo.ws.perry.test";

struct TestResolver {
    target: Mutex<String>,
    seen: Mutex<Vec<(String, u16)>>,
    /// The number of live holds (open streams and tunnels).
    active: Arc<AtomicUsize>,
}

struct Hold(Arc<AtomicUsize>);

impl Drop for Hold {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

impl TestResolver {
    fn new(target: String) -> Self {
        Self {
            target: Mutex::new(target),
            seen: Mutex::default(),
            active: Arc::default(),
        }
    }

    /// Wait until the number of holds is `n`.
    async fn wait_active(&self, n: usize) {
        for _ in 0..100 {
            if self.active.load(Ordering::SeqCst) == n {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!(
            "active holds: {}, want {n}",
            self.active.load(Ordering::SeqCst)
        );
    }
}

impl UpstreamResolver for TestResolver {
    fn authority(&self, workspace_id: &str, port: u16) -> String {
        self.seen
            .lock()
            .unwrap()
            .push((workspace_id.to_owned(), port));
        self.target.lock().unwrap().clone()
    }
    fn hold(&self, _workspace_id: &str) -> Option<Box<dyn std::any::Any + Send>> {
        self.active.fetch_add(1, Ordering::SeqCst);
        Some(Box::new(Hold(self.active.clone())))
    }
}

// ----- the fake upstream -----

async fn echo(headers: HeaderMap, req: Request) -> String {
    let mut out = format!("{} {}\n", req.method(), req.uri());
    for (k, v) in &headers {
        out.push_str(&format!("{}: {}\n", k, v.to_str().unwrap_or("?")));
    }
    out
}

async fn upstream_app() -> Router {
    Router::new()
        .route("/echo", any(echo))
        .route(
            "/redirect",
            get(|| async {
                (
                    StatusCode::FOUND,
                    [(header::LOCATION, "http://perry-ws-x:3000/next")],
                )
            }),
        )
        .route(
            "/cookies",
            get(|| async {
                let mut r = Response::new(Body::from("ok"));
                let h = r.headers_mut();
                h.append(
                    header::SET_COOKIE,
                    "perry_proxy=evil; Path=/".parse().unwrap(),
                );
                h.append(
                    header::SET_COOKIE,
                    "a=1; Domain=perry.test; Path=/".parse().unwrap(),
                );
                h.append(header::SET_COOKIE, "b=2; Path=/; HttpOnly".parse().unwrap());
                h.insert("keep-alive", "timeout=5".parse().unwrap());
                h.insert("x-app", "yes".parse().unwrap());
                r
            }),
        )
        .route(
            "/stream",
            get(|| async {
                let s = futures_util::stream::iter(
                    (0..5).map(|i| Ok::<_, std::io::Error>(format!("chunk{i};"))),
                );
                Body::from_stream(s)
            }),
        )
        .route(
            "/slowstream",
            get(|| async {
                let s = futures_util::stream::unfold(0, |i| async move {
                    if i == 2 {
                        return None;
                    }
                    if i == 1 {
                        tokio::time::sleep(Duration::from_millis(800)).await;
                    }
                    Some((Ok::<_, std::io::Error>(format!("part{i};")), i + 1))
                });
                Body::from_stream(s)
            }),
        )
        .route(
            "/slow",
            get(|| async {
                tokio::time::sleep(Duration::from_secs(3)).await;
                "late"
            }),
        )
        .route(
            "/ws",
            get(|ws: WebSocketUpgrade| async move {
                ws.protocols(["chat"])
                    .on_upgrade(|mut s: WebSocket| async move {
                        while let Some(Ok(m)) = s.recv().await {
                            match m {
                                Message::Text(t) => {
                                    if s.send(Message::Text(format!("echo:{t}").into()))
                                        .await
                                        .is_err()
                                    {
                                        break;
                                    }
                                }
                                Message::Close(_) => break,
                                _ => {}
                            }
                        }
                    })
            }),
        )
}

async fn serve(app: Router) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap();
    });
    port
}

// ----- the environment -----

struct Env {
    db: Db,
    port: u16,
    upstream_port: u16,
    resolver: Arc<TestResolver>,
    ws_id: String,
    http: reqwest::Client,
}

async fn user(db: &Db, sub: &str, admin: bool) -> String {
    db.upsert_user_from_oidc(OidcLogin {
        issuer: "i".into(),
        sub: sub.into(),
        email: None,
        display_name: None,
        is_admin: admin,
    })
    .await
    .unwrap()
    .id
}

impl Env {
    async fn new() -> Self {
        Self::with(ProxyConfig::default(), "http://perry.test").await
    }

    async fn with(mut cfg: ProxyConfig, base_url: &str) -> Self {
        cfg.base_domain = Some(BASE.into());
        let db = Db::open_memory(SecretsKey::from_slice(&[7u8; 32]).unwrap())
            .await
            .unwrap();
        db.migrate().await.unwrap();
        let owner = user(&db, "owner", false).await;
        let ws = db
            .create_workspace(NewWorkspace {
                slug: "demo".into(),
                name: "Demo".into(),
                owner_id: owner,
                runner_image: None,
            })
            .await
            .unwrap();
        db.update_workspace(
            &ws.id,
            UpdateWorkspace {
                runner_state: Some("running".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        // A second workspace for cross checks.
        let other_owner = user(&db, "other-owner", false).await;
        db.create_workspace(NewWorkspace {
            slug: "other".into(),
            name: "Other".into(),
            owner_id: other_owner,
            runner_image: None,
        })
        .await
        .unwrap();

        let upstream_port = serve(upstream_app().await).await;
        let resolver = Arc::new(TestResolver::new(format!("127.0.0.1:{upstream_port}")));
        let svc = ProxyService::new(ProxyDeps {
            db: db.clone(),
            resolver: resolver.clone(),
            config: cfg,
            base_url: base_url.into(),
            session_cookie_name: "perry_session".into(),
        })
        .unwrap()
        .unwrap();
        // The test auth layer: `x-test-user` is the user id.
        let authed = svc.authorize_router().layer(middleware::from_fn(
            |mut req: Request, next: Next| async move {
                if let Some(id) = req
                    .headers()
                    .get("x-test-user")
                    .and_then(|v| v.to_str().ok())
                {
                    let user = AuthenticatedUser {
                        user_id: id.to_owned(),
                        is_admin: false,
                        method: AuthMethod::Dev,
                    };
                    req.extensions_mut().insert(user);
                }
                next.run(req).await
            },
        ));
        let app = Router::new()
            .merge(authed)
            .fallback(|| async { "main app" })
            .layer(middleware::from_fn_with_state(svc, dispatch));
        let port = serve(app).await;
        Self {
            db,
            port,
            upstream_port,
            resolver,
            ws_id: ws.id,
            http: reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .unwrap(),
        }
    }

    async fn user_with_role(&self, sub: &str, role: Option<Role>, admin: bool) -> String {
        let id = user(&self.db, sub, admin).await;
        if let Some(role) = role {
            self.db
                .add_member(&self.ws_id, &id, role, &id)
                .await
                .unwrap();
        }
        id
    }

    fn req(&self, method: reqwest::Method, host: &str, path: &str) -> reqwest::RequestBuilder {
        self.http
            .request(method, format!("http://127.0.0.1:{}{path}", self.port))
            .header("host", host)
    }

    async fn get(&self, host: &str, path: &str, cookie: Option<&str>) -> reqwest::Response {
        let mut r = self.req(reqwest::Method::GET, host, path);
        if let Some(c) = cookie {
            r = r.header("cookie", c);
        }
        r.send().await.unwrap()
    }

    /// Call the grant route as `user` with a fixed nonce.
    async fn authorize(&self, user: &str, host: &str, ret: &str) -> reqwest::Response {
        self.authorize_with(user, host, ret, "0123456789abcdef0123")
            .await
    }

    async fn authorize_with(
        &self,
        user: &str,
        host: &str,
        ret: &str,
        bind: &str,
    ) -> reqwest::Response {
        let url = url::Url::parse_with_params(
            &format!("http://{MAIN}{AUTHORIZE_PATH}"),
            [("host", host), ("return", ret), ("bind", bind)],
        )
        .unwrap();
        let q = url.query().unwrap();
        self.req(reqwest::Method::GET, MAIN, &format!("{AUTHORIZE_PATH}?{q}"))
            .header("x-test-user", user)
            .send()
            .await
            .unwrap()
    }

    /// Start a browser visit of a proxy host. Returns the nonce and the nonce cookie.
    async fn start(&self, host: &str) -> (String, String) {
        let r = self.get(host, "/", None).await;
        assert_eq!(r.status(), StatusCode::FOUND);
        let loc = url::Url::parse(r.headers()[header::LOCATION].to_str().unwrap()).unwrap();
        let bind = loc
            .query_pairs()
            .find(|(k, _)| k == "bind")
            .unwrap()
            .1
            .into_owned();
        let c = r.headers()[header::SET_COOKIE].to_str().unwrap();
        assert!(c.starts_with("perry_proxy_bind=") || c.starts_with("__Host-perry_proxy_bind="));
        assert!(c.contains("HttpOnly") && c.contains("Path=/") && !c.contains("Domain"));
        (bind, c.split(';').next().unwrap().to_owned())
    }

    /// Run the whole sign-in. Returns the value for the `Cookie` header.
    async fn login(&self, user: &str, host: &str) -> String {
        let (url, bind_cookie) = self.code_url(user, host, "/echo").await;
        let r = self.get(host, &url, Some(&bind_cookie)).await;
        assert_eq!(r.status(), StatusCode::FOUND);
        assert_eq!(r.headers()[header::LOCATION], "/echo");
        let cookies: Vec<_> = r
            .headers()
            .get_all(header::SET_COOKIE)
            .iter()
            .map(|v| v.to_str().unwrap().to_owned())
            .collect();
        assert_eq!(cookies.len(), 2);
        assert!(
            cookies[1].contains("Max-Age=0"),
            "the nonce cookie is cleared"
        );
        cookies[0].split(';').next().unwrap().to_owned()
    }

    /// Start a visit and make a grant. Returns the exchange URL and the nonce cookie.
    async fn code_url(&self, user: &str, host: &str, ret: &str) -> (String, String) {
        let (bind, bind_cookie) = self.start(host).await;
        let r = self.authorize_with(user, host, ret, &bind).await;
        let loc = url::Url::parse(r.headers()[header::LOCATION].to_str().unwrap()).unwrap();
        (
            format!("{}?{}", loc.path(), loc.query().unwrap()),
            bind_cookie,
        )
    }
}

// ----- tests -----

#[tokio::test]
async fn config_and_setup_errors() {
    let db = Db::open_memory(SecretsKey::from_slice(&[7u8; 32]).unwrap())
        .await
        .unwrap();
    let mk = |base: Option<&str>, url: &str| {
        ProxyService::new(ProxyDeps {
            db: db.clone(),
            resolver: Arc::new(TestResolver::new(String::new())),
            config: ProxyConfig {
                base_domain: base.map(str::to_owned),
                ..Default::default()
            },
            base_url: url.into(),
            session_cookie_name: "s".into(),
        })
    };
    assert!(mk(None, "https://perry.test").unwrap().is_none());
    assert!(
        mk(Some("ws.perry.test"), "https://perry.test")
            .unwrap()
            .is_some()
    );
    assert!(matches!(
        mk(Some("WS.perry.test"), "https://p.test"),
        Err(ProxyError::BadBaseDomain)
    ));
    assert!(matches!(
        mk(Some(".ws"), "https://p.test"),
        Err(ProxyError::BadBaseDomain)
    ));
    assert!(matches!(
        mk(Some("a b"), "https://p.test"),
        Err(ProxyError::BadBaseDomain)
    ));
    assert!(matches!(
        mk(Some("ws.test"), "ftp://p.test"),
        Err(ProxyError::BadBaseUrl)
    ));
    assert!(matches!(
        mk(Some("ws.test"), "nope"),
        Err(ProxyError::BadBaseUrl)
    ));
}

#[tokio::test]
async fn main_host_passes_through() {
    let env = Env::new().await;
    let r = env.get(MAIN, "/anything", None).await;
    assert_eq!(r.text().await.unwrap(), "main app");
    // The base domain itself and a host without `--` are not proxy hosts.
    let r = env.get(BASE, "/", None).await;
    assert_eq!(r.text().await.unwrap(), "main app");
}

#[tokio::test]
async fn unauthenticated_requests() {
    let env = Env::new().await;
    for host in [HOST, "3000--nothere.ws.perry.test"] {
        let r = env.get(host, "/a/b?x=1", None).await;
        assert_eq!(r.status(), StatusCode::FOUND, "{host}");
        let loc = url::Url::parse(r.headers()[header::LOCATION].to_str().unwrap()).unwrap();
        assert_eq!(loc.origin().ascii_serialization(), "http://perry.test");
        assert_eq!(loc.path(), AUTHORIZE_PATH);
        let q: std::collections::HashMap<_, _> = loc.query_pairs().into_owned().collect();
        assert_eq!(q["host"], host);
        assert_eq!(q["return"], "/a/b?x=1");
        assert_eq!(r.headers()[header::CACHE_CONTROL], "no-store");
    }
    let r = env
        .req(reqwest::Method::POST, HOST, "/x")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::UNAUTHORIZED);
    // A bad or foreign cookie is the same as no cookie.
    let r = env.get(HOST, "/", Some("perry_proxy=nonsense")).await;
    assert_eq!(r.status(), StatusCode::FOUND);
    assert_eq!(env.resolver.seen.lock().unwrap().len(), 0);
}

#[tokio::test]
async fn full_flow_and_header_rules() {
    let env = Env::new().await;
    let owner = env
        .db
        .get_workspace(&env.ws_id)
        .await
        .unwrap()
        .unwrap()
        .owner_id;
    let cookie = env.login(&owner, HOST).await;
    let r = env
        .req(reqwest::Method::GET, HOST, "/echo?q=1")
        .header(
            "cookie",
            format!("{cookie}; perry_session=SECRET; app=keep"),
        )
        .header("authorization", "Bearer pry_secret")
        .header("x-perry-dev-user", "admin")
        .header("x-forwarded-host", "evil.example")
        .header("forwarded", "host=evil.example")
        .header("x-forwarded-for", "9.9.9.9")
        .header("x-app-header", "kept")
        .header("connection", "x-hop")
        .header("x-hop", "1")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let body = r.text().await.unwrap().to_lowercase();
    assert!(body.starts_with("get /echo?q=1"), "{body}");
    assert!(body.contains(&format!("host: {HOST}")), "{body}");
    assert!(body.contains("cookie: app=keep\n"), "{body}");
    assert!(body.contains("x-app-header: kept"));
    assert!(body.contains("x-forwarded-host: 3000--demo.ws.perry.test\n"));
    assert!(body.contains("x-forwarded-proto: http"));
    assert!(body.contains("x-forwarded-for: 9.9.9.9, 127.0.0.1"));
    for bad in [
        "secret",
        "pry_",
        "authorization",
        "x-perry-dev-user",
        "evil",
        "forwarded:",
        "x-hop",
        "perry_proxy",
    ] {
        assert!(!body.contains(bad), "{bad} in {body}");
    }
    // The target comes only from the stored id and the host port.
    assert_eq!(
        env.resolver.seen.lock().unwrap().last().unwrap(),
        &(env.ws_id.clone(), 3000)
    );
    // An app token that is not a Perry token stays.
    let r = env
        .req(reqwest::Method::GET, HOST, "/echo")
        .header("cookie", &cookie)
        .header("authorization", "Bearer app-token")
        .send()
        .await
        .unwrap();
    assert!(
        r.text()
            .await
            .unwrap()
            .contains("authorization: Bearer app-token")
    );
}

#[tokio::test]
async fn cookie_flags() {
    let env = Env::new().await;
    let owner = env
        .db
        .get_workspace(&env.ws_id)
        .await
        .unwrap()
        .unwrap()
        .owner_id;
    let (url, bind) = env.code_url(&owner, HOST, "/").await;
    let r = env.get(HOST, &url, Some(&bind)).await;
    let c = r.headers()[header::SET_COOKIE].to_str().unwrap().to_owned();
    assert!(c.starts_with("perry_proxy="), "{c}");
    for f in ["Path=/", "HttpOnly", "SameSite=Lax", "Max-Age=3600"] {
        assert!(c.contains(f), "{c}");
    }
    assert!(!c.contains("Domain") && !c.contains("Secure"), "{c}");
    assert_eq!(r.headers()["referrer-policy"], "no-referrer");

    let env = Env::with(ProxyConfig::default(), "https://perry.test").await;
    let owner = env
        .db
        .get_workspace(&env.ws_id)
        .await
        .unwrap()
        .unwrap()
        .owner_id;
    let (url, bind) = env.code_url(&owner, HOST, "/").await;
    assert!(url.starts_with("/.perry-proxy/exchange?code="));
    let r = env.get(HOST, &url, Some(&bind)).await;
    let c = r.headers()[header::SET_COOKIE].to_str().unwrap();
    assert!(c.starts_with("__Host-perry_proxy="), "{c}");
    assert!(
        c.contains("; Secure") && c.contains("Path=/") && !c.contains("Domain"),
        "{c}"
    );
    // The grant redirect uses https.
    let r = env.authorize(&owner, HOST, "/").await;
    assert!(
        r.headers()[header::LOCATION]
            .to_str()
            .unwrap()
            .starts_with("https://3000--demo.ws.perry.test/")
    );
}

#[tokio::test]
async fn access_by_role() {
    let env = Env::new().await;
    for (sub, role, admin, ok) in [
        ("viewer", Some(Role::Viewer), false, true),
        ("editor", Some(Role::Editor), false, true),
        ("admin", None, true, true),
        ("stranger", None, false, false),
    ] {
        let id = env.user_with_role(sub, role, admin).await;
        let r = env.authorize(&id, HOST, "/").await;
        if ok {
            assert_eq!(r.status(), StatusCode::FOUND, "{sub}");
        } else {
            assert_eq!(r.status(), StatusCode::NOT_FOUND, "{sub}");
            assert!(r.headers().get(header::LOCATION).is_none());
        }
    }
    // An unknown workspace and an unknown user give the same answer as no access.
    let id = env.user_with_role("x", None, false).await;
    let unknown = env.authorize(&id, "3000--nothere.ws.perry.test", "/").await;
    assert_eq!(unknown.status(), StatusCode::NOT_FOUND);
    let r = env.authorize("no-such-user", HOST, "/").await;
    assert_eq!(r.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn authorize_validation() {
    let env = Env::new().await;
    let owner = env
        .db
        .get_workspace(&env.ws_id)
        .await
        .unwrap()
        .unwrap()
        .owner_id;
    for ret in [
        "//evil.example/x",
        "/\\evil.example",
        "https://evil.example/",
        "x",
        "/a\nb",
    ] {
        let r = env.authorize(&owner, HOST, ret).await;
        assert_eq!(r.status(), StatusCode::BAD_REQUEST, "{ret:?}");
    }
    for host in [
        MAIN,
        "evil.example",
        "3000--demo.evil.example",
        "3000--demo.ws.perry.test.evil.example",
    ] {
        let r = env.authorize(&owner, host, "/").await;
        assert_eq!(r.status(), StatusCode::BAD_REQUEST, "{host}");
    }
    // No user: 401.
    let r = env
        .req(
            reqwest::Method::GET,
            MAIN,
            &format!("{AUTHORIZE_PATH}?host={HOST}&return=/&bind=0123456789abcdef0123"),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::UNAUTHORIZED);
    // The redirect keeps the port of the public host.
    let r = env
        .authorize(&owner, "3000--demo.ws.perry.test:8443", "/")
        .await;
    assert!(
        r.headers()[header::LOCATION]
            .to_str()
            .unwrap()
            .starts_with("http://3000--demo.ws.perry.test:8443/.perry-proxy/exchange?code=")
    );
}

#[tokio::test]
async fn grant_is_single_use_and_host_bound() {
    let env = Env::new().await;
    let owner = env
        .db
        .get_workspace(&env.ws_id)
        .await
        .unwrap()
        .unwrap()
        .owner_id;
    let (url, bind) = env.code_url(&owner, HOST, "/").await;
    // Another port is another host.
    let r = env.get("3001--demo.ws.perry.test", &url, Some(&bind)).await;
    assert_eq!(r.status(), StatusCode::FORBIDDEN);
    // A wrong host also uses up the grant.
    assert_eq!(
        env.get(HOST, &url, Some(&bind)).await.status(),
        StatusCode::FORBIDDEN
    );
    let (url, bind) = env.code_url(&owner, HOST, "/").await;
    assert_eq!(
        env.get(HOST, &url, Some(&bind)).await.status(),
        StatusCode::FOUND
    );
    let replay = env.get(HOST, &url, Some(&bind)).await;
    assert_eq!(replay.status(), StatusCode::FORBIDDEN);
    assert!(replay.headers().get(header::SET_COOKIE).is_none());
    for bad in [
        "/.perry-proxy/exchange",
        "/.perry-proxy/exchange?code=",
        "/.perry-proxy/exchange?code=zzz",
    ] {
        assert_eq!(
            env.get(HOST, bad, None).await.status(),
            StatusCode::FORBIDDEN
        );
    }
    let r = env
        .req(reqwest::Method::POST, HOST, &url)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(
        env.get(HOST, "/.perry-proxy/other", None).await.status(),
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn expired_grant_and_session() {
    let env = Env::with(
        ProxyConfig {
            grant_ttl_secs: 0,
            ..Default::default()
        },
        "http://perry.test",
    )
    .await;
    let owner = env
        .db
        .get_workspace(&env.ws_id)
        .await
        .unwrap()
        .unwrap()
        .owner_id;
    let (url, bind) = env.code_url(&owner, HOST, "/").await;
    assert_eq!(
        env.get(HOST, &url, Some(&bind)).await.status(),
        StatusCode::FORBIDDEN
    );

    let env = Env::with(
        ProxyConfig {
            session_ttl_secs: 0,
            ..Default::default()
        },
        "http://perry.test",
    )
    .await;
    let owner = env
        .db
        .get_workspace(&env.ws_id)
        .await
        .unwrap()
        .unwrap()
        .owner_id;
    let cookie = env.login(&owner, HOST).await;
    assert_eq!(
        env.get(HOST, "/echo", Some(&cookie)).await.status(),
        StatusCode::FOUND
    );
}

#[tokio::test]
async fn cookie_is_bound_to_its_host() {
    let env = Env::new().await;
    let owner = env
        .db
        .get_workspace(&env.ws_id)
        .await
        .unwrap()
        .unwrap()
        .owner_id;
    let cookie = env.login(&owner, HOST).await;
    assert_eq!(
        env.get(HOST, "/echo", Some(&cookie)).await.status(),
        StatusCode::OK
    );
    for other in ["3001--demo.ws.perry.test", "3000--other.ws.perry.test"] {
        let r = env.get(other, "/echo", Some(&cookie)).await;
        assert_eq!(r.status(), StatusCode::FOUND, "{other}");
    }
}

#[tokio::test]
async fn access_is_checked_on_each_request() {
    let env = Env::new().await;
    let id = env
        .user_with_role("member", Some(Role::Editor), false)
        .await;
    let cookie = env.login(&id, HOST).await;
    assert_eq!(
        env.get(HOST, "/echo", Some(&cookie)).await.status(),
        StatusCode::OK
    );
    env.db.remove_member(&env.ws_id, &id).await.unwrap();
    assert_eq!(
        env.get(HOST, "/echo", Some(&cookie)).await.status(),
        StatusCode::NOT_FOUND
    );
    env.db
        .add_member(&env.ws_id, &id, Role::Viewer, &id)
        .await
        .unwrap();
    assert_eq!(
        env.get(HOST, "/echo", Some(&cookie)).await.status(),
        StatusCode::OK
    );
    env.db.archive_workspace(&env.ws_id).await.unwrap();
    assert_eq!(
        env.get(HOST, "/echo", Some(&cookie)).await.status(),
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn workspace_and_port_errors() {
    let env = Env::new().await;
    let owner = env
        .db
        .get_workspace(&env.ws_id)
        .await
        .unwrap()
        .unwrap()
        .owner_id;
    let cookie = env.login(&owner, HOST).await;

    // Not running.
    env.db
        .update_workspace(
            &env.ws_id,
            UpdateWorkspace {
                runner_state: Some("stopped".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let r = env.get(HOST, "/echo", Some(&cookie)).await;
    assert_eq!(r.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert!(r.text().await.unwrap().contains("not running"));
    env.db
        .update_workspace(
            &env.ws_id,
            UpdateWorkspace {
                runner_state: Some("running".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();

    // A blocked port.
    let blocked = "7070--demo.ws.perry.test";
    let cookie2 = env.login(&owner, blocked).await;
    let r = env.get(blocked, "/echo", Some(&cookie2)).await;
    assert_eq!(r.status(), StatusCode::FORBIDDEN);

    // A closed port. The page has no internal name.
    let closed = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let closed_port = closed.local_addr().unwrap().port();
    drop(closed);
    *env.resolver.target.lock().unwrap() = format!("127.0.0.1:{closed_port}");
    let r = env.get(HOST, "/echo", Some(&cookie)).await;
    assert_eq!(r.status(), StatusCode::BAD_GATEWAY);
    let text = r.text().await.unwrap();
    assert!(
        !text.contains("127.0.0.1") && !text.contains("perry-ws"),
        "{text}"
    );
}

#[tokio::test]
async fn upstream_timeout() {
    let env = Env::with(
        ProxyConfig {
            header_timeout_secs: 1,
            ..Default::default()
        },
        "http://perry.test",
    )
    .await;
    let owner = env
        .db
        .get_workspace(&env.ws_id)
        .await
        .unwrap()
        .unwrap()
        .owner_id;
    let cookie = env.login(&owner, HOST).await;
    let r = env.get(HOST, "/slow", Some(&cookie)).await;
    assert_eq!(r.status(), StatusCode::GATEWAY_TIMEOUT);
}

#[tokio::test]
async fn response_handling() {
    let env = Env::new().await;
    let owner = env
        .db
        .get_workspace(&env.ws_id)
        .await
        .unwrap()
        .unwrap()
        .owner_id;
    let cookie = env.login(&owner, HOST).await;

    // Redirects are passed on and not followed.
    let r = env.get(HOST, "/redirect", Some(&cookie)).await;
    assert_eq!(r.status(), StatusCode::FOUND);
    assert_eq!(r.headers()[header::LOCATION], "http://perry-ws-x:3000/next");

    // Cookies.
    let r = env.get(HOST, "/cookies", Some(&cookie)).await;
    let set: Vec<_> = r
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .map(|v| v.to_str().unwrap().to_owned())
        .collect();
    assert_eq!(set, ["a=1; Path=/", "b=2; Path=/; HttpOnly"]);
    assert_eq!(r.headers()["x-app"], "yes");
    assert!(r.headers().get("keep-alive").is_none());

    // A streamed body.
    let r = env.get(HOST, "/stream", Some(&cookie)).await;
    assert_eq!(
        r.text().await.unwrap(),
        "chunk0;chunk1;chunk2;chunk3;chunk4;"
    );
}

#[tokio::test]
async fn post_body_and_origin_rules() {
    let env = Env::new().await;
    let owner = env
        .db
        .get_workspace(&env.ws_id)
        .await
        .unwrap()
        .unwrap()
        .owner_id;
    let cookie = env.login(&owner, HOST).await;
    let post = |origin: Option<&str>| {
        let mut r = env
            .req(reqwest::Method::POST, HOST, "/echo")
            .header("cookie", &cookie)
            .body("payload");
        if let Some(o) = origin {
            r = r.header("origin", o);
        }
        r.send()
    };
    assert_eq!(post(None).await.unwrap().status(), StatusCode::FORBIDDEN);
    for bad in [
        "null",
        "http://evil.example",
        "http://3000--other.ws.perry.test",
        "https://3000--demo.ws.perry.test",
        "http://demo.ws.perry.test",
    ] {
        assert_eq!(
            post(Some(bad)).await.unwrap().status(),
            StatusCode::FORBIDDEN,
            "{bad}"
        );
    }
    for good in [
        "http://3000--demo.ws.perry.test",
        "http://4000--demo.ws.perry.test:8080",
        "http://perry.test",
    ] {
        let r = post(Some(good)).await.unwrap();
        assert_eq!(r.status(), StatusCode::OK, "{good}");
        assert!(r.text().await.unwrap().starts_with("POST /echo"));
    }
    // Referer is the fall back.
    let r = env
        .req(reqwest::Method::POST, HOST, "/echo")
        .header("cookie", &cookie)
        .header("referer", "http://3000--demo.ws.perry.test/page")
        .body("x")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    // Safe methods need no origin.
    assert_eq!(
        env.get(HOST, "/echo", Some(&cookie)).await.status(),
        StatusCode::OK
    );
}

async fn ws_connect(
    env: &Env,
    cookie: Option<&str>,
    origin: Option<&str>,
    protocol: Option<&str>,
) -> Result<
    (
        tokio_tungstenite::WebSocketStream<TcpStream>,
        tokio_tungstenite::tungstenite::handshake::client::Response,
    ),
    tokio_tungstenite::tungstenite::Error,
> {
    let mut req = format!("ws://{HOST}/ws").into_client_request().unwrap();
    let h = req.headers_mut();
    if let Some(c) = cookie {
        h.insert("cookie", c.parse().unwrap());
    }
    if let Some(o) = origin {
        h.insert("origin", o.parse().unwrap());
    }
    if let Some(p) = protocol {
        h.insert("sec-websocket-protocol", p.parse().unwrap());
    }
    let stream = TcpStream::connect(("127.0.0.1", env.port)).await.unwrap();
    tokio_tungstenite::client_async(req, stream).await
}

#[tokio::test]
async fn websocket_proxy() {
    let env = Env::new().await;
    let owner = env
        .db
        .get_workspace(&env.ws_id)
        .await
        .unwrap()
        .unwrap()
        .owner_id;
    let cookie = env.login(&owner, HOST).await;
    let origin = "http://3000--demo.ws.perry.test";

    let (mut ws, resp) = ws_connect(&env, Some(&cookie), Some(origin), Some("chat"))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::SWITCHING_PROTOCOLS);
    assert_eq!(resp.headers()["sec-websocket-protocol"], "chat");
    ws.send(WsMsg::text("hello")).await.unwrap();
    let m = ws.next().await.unwrap().unwrap();
    assert_eq!(m.into_text().unwrap().as_str(), "echo:hello");
    ws.send(WsMsg::text("again")).await.unwrap();
    let m = ws.next().await.unwrap().unwrap();
    assert_eq!(m.into_text().unwrap().as_str(), "echo:again");
    ws.close(None).await.unwrap();

    // No cookie: refused, no upgrade.
    let e = ws_connect(&env, None, Some(origin), None)
        .await
        .unwrap_err();
    assert!(e.to_string().contains("401"), "{e}");
    // A foreign origin or no origin: refused.
    for o in [
        Some("http://evil.example"),
        Some("http://3000--other.ws.perry.test"),
        None,
    ] {
        let e = ws_connect(&env, Some(&cookie), o, None).await.unwrap_err();
        assert!(e.to_string().contains("403"), "{o:?}: {e}");
    }
    let _ = env.upstream_port;
}

#[tokio::test]
async fn grant_needs_the_browser_that_started_it() {
    let env = Env::new().await;
    let owner = env
        .db
        .get_workspace(&env.ws_id)
        .await
        .unwrap()
        .unwrap()
        .owner_id;
    // The attacker makes a grant in the attacker browser.
    let (url, attacker_bind) = env.code_url(&owner, HOST, "/").await;
    // A victim browser has no nonce cookie, or another one.
    let r = env.get(HOST, &url, None).await;
    assert_eq!(r.status(), StatusCode::FORBIDDEN);
    assert!(r.headers().get(header::SET_COOKIE).is_none());
    let (url, _) = env.code_url(&owner, HOST, "/").await;
    let (_, victim_bind) = env.start(HOST).await;
    let r = env.get(HOST, &url, Some(&victim_bind)).await;
    assert_eq!(r.status(), StatusCode::FORBIDDEN);
    // The grant is gone, also for the real browser.
    let r = env.get(HOST, &url, Some(&attacker_bind)).await;
    assert_eq!(r.status(), StatusCode::FORBIDDEN);
    // A bad nonce in the grant request is refused.
    for bind in [
        "",
        "short",
        "has space has space has",
        "a/b/c/d/e/f/g/h/i/j/k/l",
    ] {
        let r = env.authorize_with(&owner, HOST, "/", bind).await;
        assert_eq!(r.status(), StatusCode::BAD_REQUEST, "{bind:?}");
    }
    // The nonce cookie never reaches the upstream.
    let cookie = env.login(&owner, HOST).await;
    let (_, bind_cookie) = env.start(HOST).await;
    let r = env
        .get(HOST, "/echo", Some(&format!("{cookie}; {bind_cookie}")))
        .await;
    assert!(!r.text().await.unwrap().contains("_bind"));
}

#[tokio::test]
async fn one_user_cannot_fill_the_stores() {
    let env = Env::with(
        ProxyConfig {
            max_per_user: 2,
            ..Default::default()
        },
        "http://perry.test",
    )
    .await;
    let a = env.user_with_role("a", Some(Role::Editor), false).await;
    let b = env.user_with_role("b", Some(Role::Editor), false).await;
    let mut links = Vec::new();
    for _ in 0..3 {
        links.push(env.code_url(&a, HOST, "/").await);
    }
    let link_b = env.code_url(&b, HOST, "/").await;
    // The oldest grant of A is gone. The others work, also the grant of B.
    let (url, bind) = &links[0];
    assert_eq!(
        env.get(HOST, url, Some(bind)).await.status(),
        StatusCode::FORBIDDEN
    );
    let (url, bind) = &link_b;
    assert_eq!(
        env.get(HOST, url, Some(bind)).await.status(),
        StatusCode::FOUND
    );
    // Sessions: A signs in three times. The first cookie stops working. B is not affected.
    let cookie_b = env.login(&b, HOST).await;
    let first = env.login(&a, HOST).await;
    env.login(&a, HOST).await;
    let last = env.login(&a, HOST).await;
    assert_eq!(
        env.get(HOST, "/echo", Some(&first)).await.status(),
        StatusCode::FOUND
    );
    assert_eq!(
        env.get(HOST, "/echo", Some(&last)).await.status(),
        StatusCode::OK
    );
    assert_eq!(
        env.get(HOST, "/echo", Some(&cookie_b)).await.status(),
        StatusCode::OK
    );
}

#[tokio::test]
async fn open_streams_and_tunnels_hold_the_workspace() {
    let env = Env::new().await;
    let owner = env
        .db
        .get_workspace(&env.ws_id)
        .await
        .unwrap()
        .unwrap()
        .owner_id;
    let cookie = env.login(&owner, HOST).await;
    env.resolver.wait_active(0).await;

    let mut r = env.get(HOST, "/slowstream", Some(&cookie)).await;
    assert_eq!(r.chunk().await.unwrap().unwrap(), "part0;");
    // The body is still open: the hold lives.
    assert_eq!(env.resolver.active.load(Ordering::SeqCst), 1);
    assert_eq!(r.chunk().await.unwrap().unwrap(), "part1;");
    assert!(r.chunk().await.unwrap().is_none());
    drop(r);
    env.resolver.wait_active(0).await;

    // A client that drops the body also ends the hold.
    let mut r = env.get(HOST, "/slowstream", Some(&cookie)).await;
    r.chunk().await.unwrap();
    drop(r);
    env.resolver.wait_active(0).await;

    // A tunnel.
    let origin = "http://3000--demo.ws.perry.test";
    let (mut ws, _) = ws_connect(&env, Some(&cookie), Some(origin), None)
        .await
        .unwrap();
    ws.send(WsMsg::text("x")).await.unwrap();
    ws.next().await.unwrap().unwrap();
    assert_eq!(env.resolver.active.load(Ordering::SeqCst), 1);
    ws.close(None).await.unwrap();
    drop(ws);
    env.resolver.wait_active(0).await;
}
