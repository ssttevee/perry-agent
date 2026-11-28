# WI-019: Workspace port proxy

- Status: in-progress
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

## Follow-ups
