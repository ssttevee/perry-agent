# WI-019: Workspace port proxy

- Status: done
- Wave: 3
- Depends on: WI-010, WI-013
- Path: `crates/perry-server`
- Branch: ssttevee/workspace-port-proxy

## Goal

Expose ports of services in a workspace at `https://<port>--<workspace>.<base-domain>` for members of the workspace (design section 8.3).

## Notes from earlier items

- Own a new module `src/proxy/`. Expose a router or tower service and a host matcher. WI-021 wires it into the app. Do not edit `main.rs`.
- Resolve the upstream with `WorkspaceRuntime` (WI-013): the target is `perry-ws-<id>:<port>` on `perry-net`. Check membership with `Db::member_role` and the auth identity (`identity::AuthenticatedUser`).
- Add the base domain for proxy hosts to the config in a small, additive step.

## Acceptance criteria

- HTTP and WebSocket proxy with membership check. A test with a fake upstream.

## Log

### Plan review (Codex `gpt-6.1-terra`) and decisions

- Host: `<port>--<slug>.<base-domain>`. The label after `--` is the workspace slug, looked up with `Db::get_workspace_by_slug`. The upstream is only `perry-ws-<id>:<port>`, built from the stored workspace id and the parsed port. Port 1 to 65535, minus a block list (default: runner port 7070, Docker ports 2375 and 2376). The port in the `Host` header is ignored.
- Auth: accepted the grant exchange. A cookie with a `Domain` attribute is declined: it would send the Perry credential to code that runs on sibling hosts. Flow: unauthenticated `GET` on a proxy host redirects to `GET /api/v1/proxy/authorize` on the main origin. That route (behind the auth layer) checks `Db::can(View)`, makes a single-use grant (30 s) and redirects to `/.perry-proxy/exchange?code=` on the proxy host. The exchange sets a host-only cookie. The cookie value is a random token. The server keeps its hash in memory with user, workspace id, host and expiry.
- Each proxied request checks again: cookie, host binding, workspace id, expiry, `Db::can(View)` (members of any role and instance admins, as design section 7 says), and `runner_state == running`.
- Changed from the review: no check of the source web session on each request. The proxy session has a short life (default 1 hour). Reason: `AuthService` has no lookup by token id. Follow-up for the item.
- Changed from the review: WebSocket is a raw upgrade tunnel (hyper upgrade on both sides, `copy_bidirectional`). It needs no `tokio-tungstenite` in the normal dependencies, and it keeps sub-protocols and extensions intact. The tunnel ends when the proxy session expires.
- Changed from the review: the upstream gets the public `Host` header (like most dev-server proxies). Apps then build correct absolute URLs and WebSocket origins. The route never depends on it.
- Origin check: for unsafe methods and upgrades, `Origin` (or `Referer`) must be a proxy host of the same workspace. Safe methods have no check.
- Header rules: strip hop-by-hop headers and the ones named in `Connection`, the Perry proxy cookie, the Perry session cookie, `X-Perry-Dev-User` and a `Bearer perry_...` Authorization header. Set `X-Forwarded-Proto` and `X-Forwarded-Host`, append to `X-Forwarded-For`. From upstream `Set-Cookie`: drop the reserved cookie and remove the `Domain` attribute (stops cookie tossing onto the main host).
- Errors: 404 for an unknown, archived or forbidden workspace (same page), 503 not running, 502 connection refused or bad response, 504 timeouts. Static pages, no internal names. Redirects from upstream are not followed.
- Declined for now: starting a stopped workspace from a proxy request, closing open WebSockets at once when a member is removed (only at session expiry).

### Done

- New module `crates/perry-server/src/proxy/`: `host` (host parser), `headers` (header rules), `store` (grants and sessions in memory), `service` (`ProxyService`, `UpstreamResolver`, `DockerResolver`, `dispatch`, the authorize route), `tests`.
- HTTP proxy with streaming request and response bodies (hyper-util client, no redirect following). WebSocket proxy as a raw upgrade tunnel. Membership check with `Db::can(View)` on each request.
- Small changes outside `proxy`: `lib.rs` (`pub mod proxy;`), `config.rs` (field `proxy: ProxyConfig`), `Cargo.toml` of `perry-server` (`hyper`, `hyper-util`, `http-body-util` as normal dependencies, `io-util` feature for tokio, `futures-util` with `sink` as dev dependency). `Cargo.lock` changed. The root `Cargo.toml` is not changed.
- Config (`[proxy]`): `base_domain` (off when not set), `session_ttl_secs` (3600), `grant_ttl_secs` (30), `connect_timeout_secs` (5), `header_timeout_secs` (60), `blocked_ports` (7070, 2375, 2376), `max_entries` (10000), `max_per_user` (200).
- Tests: 29 in `proxy` (host parsing, header rules, grants, cookie flags, roles, revocation, errors 403/404/502/503/504, redirects, cookies, streaming, origin rules, WebSocket with sub-protocol, holds). `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings` and `cargo test -p perry-server` pass (153 passed, 1 ignored; 21 integration tests pass).

### How WI-021 must wire it

1. Build the service once: `ProxyService::new(ProxyDeps { db, resolver: Arc::new(DockerResolver::new(runtime)), config: cfg.proxy.clone(), base_url: cfg.base_url.clone(), session_cookie_name: cfg.auth.cookie_name.clone() })?`. It returns `Ok(None)` when `proxy.base_domain` is not set. Then skip the rest.
2. Merge `service.authorize_router()` into the router that sits behind `auth::authenticate`. It serves `GET /api/v1/proxy/authorize` on the main origin.
3. Add `axum::middleware::from_fn_with_state(service, proxy::dispatch)` as the outermost layer, outside the auth layer. It handles proxy hosts and passes all other requests on.
4. Serve with `into_make_service_with_connect_info::<SocketAddr>()` (for `X-Forwarded-For`) and `axum::serve` (upgrades).
5. Deployment: wildcard DNS and a wildcard certificate for `*.<base_domain>` must reach the server (a reverse proxy in front must pass `Host` and WebSocket upgrades). The server must join `perry-net` (same as WI-013). `base_url` must have the same scheme as the public proxy hosts (it sets the `Secure` flag and the `https` redirects). Use a `base_domain` that is not a parent of the main host, so the main host never shares a cookie scope with proxy hosts.

### Code review (Codex `gpt-6.1-terra`) and result

- Fixed (high): only the first `Authorization` header was checked for a Perry token. Now every value is checked, and one Perry token removes all of them. Test added.
- Fixed (high): login CSRF and session fixation. A grant was not tied to the browser that started it, so an attacker could send a victim an exchange link and the victim got the session of the attacker. Now the first redirect on the proxy host sets a host-only nonce cookie. The nonce goes to the authorize route in `bind=`. The exchange needs the same cookie (constant-time compare), then clears it. The nonce cookie is also removed from upstream requests. Tests added.
- Fixed (medium): `Domain =x` (space before `=`) passed the cookie filter. The filter now trims the attribute name. Tests added.
- Fixed (medium): one member could fill the grant and session stores. The limit is now per user (`max_per_user`). A new entry replaces the oldest entry of the same user. Test added.
- Fixed (medium): a long HTTP stream did not hold the idle timer. A hold (`UpstreamResolver::hold`) now lives from before the upstream request until the body ends or is dropped. Tunnels use the same hold. Test added.
- No second review: the nonce change was the largest fix and it has direct tests (cross-browser exchange, bad nonce, cookie not sent upstream).

### Not done

- No check of the source web session on each request (logout does not end a proxy session before `session_ttl_secs`). Membership and user removal take effect on the next request.
- No start of a stopped workspace from a proxy request (the answer is 503).
- Open WebSockets do not close at once when a member is removed. They end at session expiry.
- A browser without a main session gets the JSON 401 of the auth layer at `/api/v1/proxy/authorize`, not a login page.

## Follow-ups

- Auth (WI-011): add a lookup by token id, or an event on logout and revoke, so the proxy can end its sessions when the source web session ends.
- UX: when `/api/v1/proxy/authorize` has no session, redirect to `/api/v1/auth/login` with a `return_to` that comes back to the authorize URL (needs `redirect.rs` to allow this path).
- Policy: decide if a proxy request can start an idle workspace (`ensure_running`) instead of a 503 page.
- Workspace code can act as the user toward its own exposed services (same origin). This is by design: only members open the proxy. Say it in the user docs.
- Apps that make absolute redirects or check the `Host` header (for example Vite `allowedHosts`) need the public host name `<port>--<slug>.<base-domain>` in their config. The proxy sends the public `Host` to the upstream.
- Multiple server instances need shared grant and session stores (now in memory, a restart ends all proxy sessions).
- Design: add the proxy host format, the grant flow and the `[proxy]` config to `docs/design.md` section 8.3.
