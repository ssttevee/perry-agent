//! The proxy service: sign-in routes, access checks and forwarding.

use std::any::Any;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::{ConnectInfo, Extension, Query, Request, State};
use axum::http::header::{
    CACHE_CONTROL, CONNECTION, CONTENT_TYPE, HOST, LOCATION, ORIGIN, REFERER, SET_COOKIE, UPGRADE,
};
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, Uri, Version};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use hyper::upgrade::OnUpgrade;
use hyper_util::client::legacy::Client;
use hyper_util::client::legacy::connect::HttpConnector;
use hyper_util::rt::{TokioExecutor, TokioIo};
use serde::Deserialize;
use url::Url;

use super::ProxyConfig;
use super::headers::{clean_request, clean_response, get_cookie, is_upgrade};
use super::host::{match_host, request_authority, split_authority};
use super::store::Store;
use crate::auth::DEV_USER_HEADER;
use crate::db::{Action, Db, Workspace};
use crate::docker::{WorkspaceRuntime, container_name};
use crate::identity::AuthenticatedUser;

/// The path of the grant route on the main origin.
pub const AUTHORIZE_PATH: &str = "/api/v1/proxy/authorize";
/// The reserved path prefix on proxy hosts.
const RESERVED: &str = "/.perry-proxy/";
const EXCHANGE_PATH: &str = "/.perry-proxy/exchange";

/// An error when the proxy is set up.
#[derive(Debug, thiserror::Error)]
pub enum ProxyError {
    #[error("proxy.base_domain is not a valid lower case DNS name")]
    BadBaseDomain,
    #[error("base_url is not an http or https URL")]
    BadBaseUrl,
}

/// Where a workspace port lives. The proxy never builds a target from request data.
pub trait UpstreamResolver: Send + Sync + 'static {
    /// The `host:port` to connect to for a workspace id and a port.
    fn authority(&self, workspace_id: &str, port: u16) -> String;
    /// Called for each request. It can reset the idle timer of the workspace.
    fn touch(&self, _workspace_id: &str) {}
    /// Called for each open tunnel. The proxy drops the value when the tunnel ends.
    fn hold(&self, _workspace_id: &str) -> Option<Box<dyn Any + Send>> {
        None
    }
}

/// The resolver for production: the Docker alias `perry-ws-<id>` on the network of the runner.
pub struct DockerResolver {
    runtime: Arc<WorkspaceRuntime>,
}

impl DockerResolver {
    pub fn new(runtime: Arc<WorkspaceRuntime>) -> Self {
        Self { runtime }
    }
}

impl UpstreamResolver for DockerResolver {
    fn authority(&self, workspace_id: &str, port: u16) -> String {
        format!("{}:{port}", container_name(workspace_id))
    }
    fn touch(&self, workspace_id: &str) {
        self.runtime.record_activity(workspace_id);
    }
    fn hold(&self, workspace_id: &str) -> Option<Box<dyn Any + Send>> {
        Some(Box::new(self.runtime.activity_guard(workspace_id)))
    }
}

/// What the service needs.
pub struct ProxyDeps {
    pub db: Db,
    pub resolver: Arc<dyn UpstreamResolver>,
    pub config: ProxyConfig,
    /// `base_url` of the server config. It gives the main origin and the scheme.
    pub base_url: String,
    /// The name of the Perry session cookie (`auth.cookie_name`). The proxy removes it from
    /// upstream requests.
    pub session_cookie_name: String,
}

#[derive(Clone)]
struct Grant {
    user_id: String,
    host: String,
    workspace_id: String,
    return_to: String,
}

#[derive(Clone)]
struct Session {
    user_id: String,
    host: String,
    workspace_id: String,
}

struct Inner {
    db: Db,
    resolver: Arc<dyn UpstreamResolver>,
    cfg: ProxyConfig,
    base: String,
    main_origin: String,
    scheme: &'static str,
    cookie_name: String,
    session_cookie_name: String,
    client: Client<HttpConnector, Body>,
    grants: Store<Grant>,
    sessions: Store<Session>,
}

/// The port proxy. Cloning is cheap.
#[derive(Clone)]
pub struct ProxyService(Arc<Inner>);

impl ProxyService {
    /// Make the service. It returns `Ok(None)` when `base_domain` is not set.
    pub fn new(deps: ProxyDeps) -> Result<Option<Self>, ProxyError> {
        let Some(base) = deps.config.base_domain.as_deref() else {
            return Ok(None);
        };
        let base = base.strip_suffix('.').unwrap_or(base);
        let valid = !base.is_empty()
            && base.split('.').all(|l| {
                !l.is_empty()
                    && !l.starts_with('-')
                    && !l.ends_with('-')
                    && l.bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
            });
        if !valid {
            return Err(ProxyError::BadBaseDomain);
        }
        let url = Url::parse(&deps.base_url).map_err(|_| ProxyError::BadBaseUrl)?;
        let scheme = match url.scheme() {
            "https" => "https",
            "http" => "http",
            _ => return Err(ProxyError::BadBaseUrl),
        };
        let mut connector = HttpConnector::new();
        connector.set_connect_timeout(Some(Duration::from_secs(deps.config.connect_timeout_secs)));
        connector.set_nodelay(true);
        let client = Client::builder(TokioExecutor::new()).build(connector);
        let cookie_name = if scheme == "https" {
            "__Host-perry_proxy"
        } else {
            "perry_proxy"
        };
        let max = deps.config.max_entries;
        Ok(Some(Self(Arc::new(Inner {
            db: deps.db,
            resolver: deps.resolver,
            base: base.to_owned(),
            main_origin: url.origin().ascii_serialization(),
            scheme,
            cookie_name: cookie_name.to_owned(),
            session_cookie_name: deps.session_cookie_name,
            client,
            grants: Store::new(max),
            sessions: Store::new(max),
            cfg: deps.config,
        }))))
    }

    /// The router for `GET /api/v1/proxy/authorize`. Put it behind the auth layer.
    pub fn authorize_router(&self) -> Router {
        Router::new()
            .route(AUTHORIZE_PATH, get(authorize))
            .with_state(self.clone())
    }

    /// True when the host of the request is a proxy host.
    fn is_proxy_request(&self, req: &Request) -> Result<bool, ()> {
        let authority =
            request_authority(req.headers(), req.uri().authority().map(|a| a.as_str()))?;
        Ok(authority.is_some_and(|a| match_host(&a, &self.0.base).is_some()))
    }

    fn secret_cookies(&self) -> [&str; 2] {
        [&self.0.cookie_name, &self.0.session_cookie_name]
    }

    /// Handle a request for a proxy host.
    pub async fn handle(&self, req: Request) -> Response {
        let Ok(Some(authority)) =
            request_authority(req.headers(), req.uri().authority().map(|a| a.as_str()))
        else {
            return page(StatusCode::BAD_REQUEST, "The request has no valid host.");
        };
        let (Some(target), Some((host, port))) = (
            match_host(&authority, &self.0.base),
            split_authority(&authority),
        ) else {
            return not_found();
        };
        let public = match port {
            Some(p) => format!("{host}:{p}"),
            None => host.clone(),
        };
        let path = req.uri().path();
        if path == EXCHANGE_PATH {
            return self.exchange(&req, &host, &public);
        }
        if path.starts_with(RESERVED) {
            return not_found();
        }

        // 1. The proxy cookie. Without it, every workspace looks the same.
        let session = get_cookie(req.headers(), &self.0.cookie_name)
            .and_then(|t| self.0.sessions.get(&t))
            .filter(|(s, _)| s.host == host);
        let Some((session, time_left)) = session else {
            return self.unauthenticated(&req, &public);
        };

        // 2. The workspace and the access. All failures look the same.
        let ws = match self.0.db.get_workspace_by_slug(&target.slug).await {
            Ok(Some(w)) if w.archived_at.is_none() && w.id == session.workspace_id => w,
            Ok(_) => return not_found(),
            Err(e) => return internal(e),
        };
        match self
            .0
            .db
            .can(&session.user_id, Action::View, Some(&ws.id))
            .await
        {
            Ok(true) => {}
            Ok(false) => return not_found(),
            Err(e) => return internal(e),
        }

        // 3. The port, the state and the origin.
        if self.0.cfg.blocked_ports.contains(&target.port) {
            return page(StatusCode::FORBIDDEN, "This port is not available.");
        }
        if ws.runner_state != "running" {
            return page(
                StatusCode::SERVICE_UNAVAILABLE,
                "The workspace is not running.",
            );
        }
        let upgrade = is_upgrade(req.headers());
        let safe = matches!(*req.method(), Method::GET | Method::HEAD | Method::OPTIONS);
        if (!safe || upgrade) && !self.origin_allowed(req.headers(), &target.slug) {
            return page(StatusCode::FORBIDDEN, "The request origin is not allowed.");
        }
        if !ws
            .id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            return internal("the workspace id has unexpected characters");
        }
        self.forward(req, &ws, target.port, &public, time_left)
            .await
    }

    fn unauthenticated(&self, req: &Request, public: &str) -> Response {
        let navigation =
            matches!(*req.method(), Method::GET | Method::HEAD) && !is_upgrade(req.headers());
        if !navigation {
            return page(StatusCode::UNAUTHORIZED, "Sign in is required.");
        }
        let back = req
            .uri()
            .path_and_query()
            .map_or("/", |p| p.as_str())
            .to_owned();
        let mut url = Url::parse(&format!("{}{AUTHORIZE_PATH}", self.0.main_origin))
            .expect("the main origin is a valid URL");
        url.query_pairs_mut()
            .append_pair("host", public)
            .append_pair("return", &back);
        redirect(url.as_str(), None)
    }

    /// Trade a grant for a proxy cookie.
    fn exchange(&self, req: &Request, host: &str, public: &str) -> Response {
        if req.method() != Method::GET {
            return page(StatusCode::METHOD_NOT_ALLOWED, "Use GET.");
        }
        let code = req.uri().query().and_then(|q| {
            url::form_urlencoded::parse(q.as_bytes())
                .find(|(k, _)| k == "code")
                .map(|(_, v)| v.into_owned())
        });
        let grant = code
            .and_then(|c| self.0.grants.take(&c))
            .filter(|g| g.host == host);
        let Some(grant) = grant else {
            return page(
                StatusCode::FORBIDDEN,
                "The sign-in link is not valid. Open the address again.",
            );
        };
        let ttl = Duration::from_secs(self.0.cfg.session_ttl_secs);
        let Some(token) = self.0.sessions.insert(
            Session {
                user_id: grant.user_id,
                host: host.to_owned(),
                workspace_id: grant.workspace_id,
            },
            ttl,
        ) else {
            return page(StatusCode::SERVICE_UNAVAILABLE, "The server is busy.");
        };
        let _ = public;
        let mut cookie = format!(
            "{}={token}; Path=/; Max-Age={}; HttpOnly; SameSite=Lax",
            self.0.cookie_name,
            ttl.as_secs()
        );
        if self.0.scheme == "https" {
            cookie.push_str("; Secure");
        }
        redirect(&grant.return_to, Some(&cookie))
    }

    /// Check `Origin` (or `Referer`). It must be a proxy host of the same workspace or the
    /// main origin. A foreign sibling host is the same site, so `SameSite` does not help.
    fn origin_allowed(&self, headers: &HeaderMap, slug: &str) -> bool {
        let Some(raw) = headers
            .get(ORIGIN)
            .or_else(|| headers.get(REFERER))
            .and_then(|v| v.to_str().ok())
        else {
            return false;
        };
        let Ok(url) = Url::parse(raw) else {
            return false;
        };
        if url.origin().ascii_serialization() == self.0.main_origin {
            return true;
        }
        url.scheme() == self.0.scheme
            && url
                .host_str()
                .and_then(|h| match_host(h, &self.0.base))
                .is_some_and(|p| p.slug == slug)
    }

    async fn forward(
        &self,
        req: Request,
        ws: &Workspace,
        port: u16,
        public: &str,
        time_left: Duration,
    ) -> Response {
        let peer = req
            .extensions()
            .get::<ConnectInfo<SocketAddr>>()
            .map(|c| c.0.ip().to_string());
        let (mut parts, body) = req.into_parts();
        let upgrade = is_upgrade(&parts.headers);
        let upgrade_proto = parts.headers.get(UPGRADE).cloned();
        let client_upgrade = if upgrade {
            let Some(on) = parts.extensions.remove::<OnUpgrade>() else {
                return page(StatusCode::BAD_REQUEST, "The upgrade is not possible.");
            };
            Some(on)
        } else {
            None
        };

        self.0.resolver.touch(&ws.id);
        let target = self.0.resolver.authority(&ws.id, port);
        let path = parts.uri.path_and_query().map_or("/", |p| p.as_str());
        let Ok(uri) = format!("http://{target}{path}").parse::<Uri>() else {
            return page(StatusCode::BAD_REQUEST, "The request path is not valid.");
        };

        let mut headers = parts.headers;
        clean_request(&mut headers, &self.secret_cookies());
        headers.remove(DEV_USER_HEADER);
        let mut forwarded_for: Vec<String> = headers
            .get_all("x-forwarded-for")
            .iter()
            .filter_map(|v| v.to_str().ok())
            .map(str::to_owned)
            .collect();
        forwarded_for.extend(peer);
        headers.remove("x-forwarded-for");
        if !forwarded_for.is_empty()
            && let Ok(v) = HeaderValue::from_str(&forwarded_for.join(", "))
        {
            headers.insert(HeaderName::from_static("x-forwarded-for"), v);
        }
        if let Ok(v) = HeaderValue::from_str(public) {
            headers.insert(HOST, v.clone());
            headers.insert(HeaderName::from_static("x-forwarded-host"), v);
        }
        headers.insert(
            HeaderName::from_static("x-forwarded-proto"),
            HeaderValue::from_static(self.0.scheme),
        );
        if upgrade {
            headers.insert(CONNECTION, HeaderValue::from_static("upgrade"));
            if let Some(v) = upgrade_proto {
                headers.insert(UPGRADE, v);
            }
        }

        let mut upstream = Request::new(if upgrade { Body::empty() } else { body });
        *upstream.method_mut() = parts.method;
        *upstream.uri_mut() = uri;
        *upstream.version_mut() = Version::HTTP_11;
        *upstream.headers_mut() = headers;

        let wait = Duration::from_secs(self.0.cfg.header_timeout_secs);
        let mut resp = match tokio::time::timeout(wait, self.0.client.request(upstream)).await {
            Err(_) => {
                return page(
                    StatusCode::GATEWAY_TIMEOUT,
                    "The service did not answer in time.",
                );
            }
            Ok(Err(e)) => {
                tracing::debug!(workspace = %ws.id, port, error = %e, "proxy upstream failed");
                return page(
                    StatusCode::BAD_GATEWAY,
                    "The service in the workspace did not accept the connection.",
                );
            }
            Ok(Ok(r)) => r,
        };

        if let Some(client_upgrade) = client_upgrade
            && resp.status() == StatusCode::SWITCHING_PROTOCOLS
        {
            let upstream_upgrade = hyper::upgrade::on(&mut resp);
            let proto = resp.headers().get(UPGRADE).cloned();
            let mut out_headers = std::mem::take(resp.headers_mut());
            clean_response(&mut out_headers, &self.secret_cookies());
            out_headers.insert(CONNECTION, HeaderValue::from_static("upgrade"));
            if let Some(p) = proto {
                out_headers.insert(UPGRADE, p);
            }
            let hold = self.0.resolver.hold(&ws.id);
            tokio::spawn(async move {
                let _hold = hold;
                let (Ok(client), Ok(upstream)) = tokio::join!(client_upgrade, upstream_upgrade)
                else {
                    return;
                };
                let mut client = TokioIo::new(client);
                let mut upstream = TokioIo::new(upstream);
                // The tunnel ends when the proxy session ends.
                let _ = tokio::time::timeout(
                    time_left,
                    tokio::io::copy_bidirectional(&mut client, &mut upstream),
                )
                .await;
            });
            let mut out = Response::new(Body::empty());
            *out.status_mut() = StatusCode::SWITCHING_PROTOCOLS;
            *out.headers_mut() = out_headers;
            return out;
        }

        let (mut rparts, rbody) = resp.into_parts();
        clean_response(&mut rparts.headers, &self.secret_cookies());
        rparts.extensions = Default::default();
        Response::from_parts(rparts, Body::new(rbody))
    }
}

/// The middleware for the whole app. It handles proxy hosts and passes other requests on.
pub async fn dispatch(State(service): State<ProxyService>, req: Request, next: Next) -> Response {
    match service.is_proxy_request(&req) {
        Err(()) => page(StatusCode::BAD_REQUEST, "The request has no valid host."),
        Ok(true) => service.handle(req).await,
        Ok(false) => next.run(req).await,
    }
}

#[derive(Deserialize)]
struct AuthorizeQuery {
    host: String,
    #[serde(rename = "return")]
    return_to: String,
}

/// `GET /api/v1/proxy/authorize`: make a grant for a proxy host of a workspace.
async fn authorize(
    State(svc): State<ProxyService>,
    user: Option<Extension<AuthenticatedUser>>,
    Query(q): Query<AuthorizeQuery>,
) -> Response {
    let Some(Extension(user)) = user else {
        return page(StatusCode::UNAUTHORIZED, "Sign in is required.");
    };
    let (Some(target), Some((host, port))) =
        (match_host(&q.host, &svc.0.base), split_authority(&q.host))
    else {
        return page(StatusCode::BAD_REQUEST, "The host is not a workspace host.");
    };
    if !safe_return(&q.return_to) {
        return page(StatusCode::BAD_REQUEST, "The return path is not valid.");
    }
    let ws = match svc.0.db.get_workspace_by_slug(&target.slug).await {
        Ok(Some(w)) if w.archived_at.is_none() => w,
        Ok(_) => return not_found(),
        Err(e) => return internal(e),
    };
    match svc
        .0
        .db
        .can(&user.user_id, Action::View, Some(&ws.id))
        .await
    {
        Ok(true) => {}
        Ok(false) => return not_found(),
        Err(e) => return internal(e),
    }
    let Some(code) = svc.0.grants.insert(
        Grant {
            user_id: user.user_id,
            host: host.clone(),
            workspace_id: ws.id,
            return_to: q.return_to,
        },
        Duration::from_secs(svc.0.cfg.grant_ttl_secs),
    ) else {
        return page(StatusCode::SERVICE_UNAVAILABLE, "The server is busy.");
    };
    let port = port.map_or(String::new(), |p| format!(":{p}"));
    redirect(
        &format!("{}://{host}{port}{EXCHANGE_PATH}?code={code}", svc.0.scheme),
        None,
    )
}

/// A return path must stay on the proxy host.
fn safe_return(path: &str) -> bool {
    path.starts_with('/')
        && !path.starts_with("//")
        && !path.starts_with("/\\")
        && path.len() <= 2048
        && !path.chars().any(char::is_control)
}

fn redirect(location: &str, cookie: Option<&str>) -> Response {
    let mut r = Response::new(Body::empty());
    *r.status_mut() = StatusCode::FOUND;
    let h = r.headers_mut();
    if let Ok(v) = HeaderValue::from_str(location) {
        h.insert(LOCATION, v);
    }
    if let Some(c) = cookie
        && let Ok(v) = HeaderValue::from_str(c)
    {
        h.insert(SET_COOKIE, v);
    }
    h.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    h.insert("referrer-policy", HeaderValue::from_static("no-referrer"));
    r
}

/// A small static page. It never has an internal name or an address.
fn page(status: StatusCode, message: &str) -> Response {
    let body = format!(
        "<!doctype html><meta charset=\"utf-8\"><title>{code}</title><h1>{code}</h1><p>{message}</p>",
        code = status.as_u16()
    );
    (
        status,
        [
            (CONTENT_TYPE, "text/html; charset=utf-8"),
            (CACHE_CONTROL, "no-store"),
        ],
        body,
    )
        .into_response()
}

fn not_found() -> Response {
    page(StatusCode::NOT_FOUND, "There is no such workspace service.")
}

fn internal(e: impl std::fmt::Display) -> Response {
    tracing::error!(error = %e, "proxy internal error");
    page(
        StatusCode::INTERNAL_SERVER_ERROR,
        "An internal error occurred.",
    )
}
