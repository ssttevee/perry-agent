//! Workspace port proxy (WI-019, design section 8.3).
//!
//! A member opens `https://<port>--<workspace-slug>.<base-domain>` and the server proxies the
//! request to `perry-ws-<id>:<port>` on the Docker network. HTTP and WebSocket work.
//!
//! # Wiring (WI-021)
//!
//! 1. Set `[proxy] base_domain` in the config. Without it the proxy is off.
//! 2. Make the service: `ProxyService::new(ProxyDeps { .. })`. It returns `None` when off.
//!    Use [`DockerResolver`] as the resolver.
//! 3. Merge `service.authorize_router()` into the router that sits behind the auth layer. It
//!    serves `GET /api/v1/proxy/authorize` on the main origin and needs the session cookie.
//! 4. Wrap the whole app (outside the auth layer) with
//!    `axum::middleware::from_fn_with_state(service, proxy::dispatch)`. The middleware sends
//!    requests for proxy hosts to the proxy. It passes all other requests on.
//! 5. Serve with `into_make_service_with_connect_info::<SocketAddr>()` (for `X-Forwarded-For`)
//!    and with `axum::serve`, which supports upgrades.
//! 6. DNS and TLS: a wildcard record and a wildcard certificate for `*.<base-domain>` must
//!    reach the server. The base domain must not be the main host or a parent of the cookie
//!    scope of the main host.
//!
//! # Sign-in of the browser
//!
//! The Perry session cookie belongs to the main host only. A proxy host never gets it,
//! because code of the workspace runs on that origin. Instead:
//!
//! 1. A request without a valid proxy cookie gets a redirect to the main origin
//!    (`/api/v1/proxy/authorize?host=..&return=..&bind=..`). The same response sets a short
//!    host-only cookie with the value of `bind`. It ties the grant to this browser. Without
//!    it, an attacker could send a victim a link for a grant of the attacker.
//! 2. The main origin checks the session and the workspace access. It makes a single-use grant
//!    (30 s) and redirects to `/.perry-proxy/exchange?code=..` on the proxy host.
//! 3. The exchange sets a host-only cookie (`HttpOnly`, `SameSite=Lax`, `Secure` on https)
//!    and redirects to the first path.
//! 4. Each request checks the cookie, the host binding, the workspace and the access again.
//!
//! The path prefix `/.perry-proxy/` is reserved for Perry.

mod headers;
mod host;
mod service;
mod store;

#[cfg(test)]
mod tests;

use serde::Deserialize;

pub use host::{ProxyHost, match_host};
pub use service::{
    AUTHORIZE_PATH, DockerResolver, ProxyDeps, ProxyError, ProxyService, UpstreamResolver, dispatch,
};

/// Proxy settings (`[proxy]` in the server config).
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ProxyConfig {
    /// The base domain of proxy hosts, for example `ws.perry.example`. The proxy is off when
    /// this is not set.
    pub base_domain: Option<String>,
    /// The lifetime of a proxy session, in seconds. After this time the browser signs in again
    /// through the main origin. Open WebSockets end at this time.
    pub session_ttl_secs: u64,
    /// How long a grant is valid, in seconds.
    pub grant_ttl_secs: u64,
    /// The time to connect to the workspace, in seconds.
    pub connect_timeout_secs: u64,
    /// The time to wait for the response headers of the workspace, in seconds.
    pub header_timeout_secs: u64,
    /// Ports that the proxy never opens. The default has the runner port and the Docker ports.
    pub blocked_ports: Vec<u16>,
    /// The most grants and sessions that the server keeps in memory.
    pub max_entries: usize,
    /// The most grants and the most sessions of one user. A new one replaces the oldest.
    pub max_per_user: usize,
}

impl Default for ProxyConfig {
    fn default() -> Self {
        Self {
            base_domain: None,
            session_ttl_secs: 3600,
            grant_ttl_secs: 30,
            connect_timeout_secs: 5,
            header_timeout_secs: 60,
            blocked_ports: vec![7070, 2375, 2376],
            max_entries: 10_000,
            max_per_user: 200,
        }
    }
}
