# WI-011: OIDC auth and API tokens

- Status: in-progress
- Wave: 2
- Depends on: WI-009
- Path: `crates/perry-server` (module `auth`)
- Branch: `ssttevee/oidc-auth-api-tokens`

## Goal

Sign users in with OIDC (Authelia) and issue Perry tokens (design sections 6.1 and 6.2).

## Scope

- OIDC authorization code flow with PKCE (`openidconnect`), discovery from the issuer URL.
- User upsert on callback. Admin group mapping.
- Web: HTTP-only, `SameSite=Lax`, `Secure` cookie session.
- Desktop: loopback redirect with a one-time code, and `POST /auth/token` to exchange it for a bearer token. Only `http://127.0.0.1:<port>/...` and `http://localhost:<port>/...` redirects are allowed.
- Token storage as hashes. Expiry and revoke.
- An axum extractor `AuthUser` that accepts the cookie, the bearer token, or the dev header in dev mode.
- A sample Authelia client config in `docs/authelia.md`.

## Notes from earlier items

- WI-002: `perry-protocol` has draft auth query and token exchange types. Change them in this item if the OIDC flow needs it.
- Server module seams: `api` (WI-010), `auth` (WI-011), `docker` (WI-013), `db` (WI-009). `config.rs` and `identity.rs` are shared; change them only in small, additive steps. The auth layer puts `identity::AuthenticatedUser` into the request extensions, and the API handlers read it.
- WI-010 builds the router in parallel. Expose `auth::router()` for the `/api/v1/auth/*` routes and a middleware (or layer) that sets `AuthenticatedUser`. Dev mode (`AuthMode::Dev`) is also yours: the middleware reads `X-Perry-Dev-User`, and creates the user if it does not exist.

## Acceptance criteria

- Tests with a mock OIDC provider (a small in-process issuer, or a crate that provides one): web login, desktop code exchange, bad state, expired code, revoked token.

## Log

### Plan review (codex gpt-6.1-terra) and decisions

- Accepted: `AuthService` owns the OIDC client, the DB handle and two in-memory stores (pending logins, desktop codes). Stores have a TTL, a size cap and single-use `take`. They live in memory because the schema has no table for them. A restart cancels sign-ins in progress. One server instance must run the whole flow.
- Accepted: PKCE S256, independent random `state` and `nonce`. The ID token is verified by `openidconnect` (signature, issuer, audience, expiry, nonce).
- Accepted: a short-lived `perry_login` binder cookie ties a callback to the browser that started the login (login CSRF).
- Accepted: the session cookie is opaque, `HttpOnly`, `SameSite=Lax`, `Path=/`, `Secure` from `base_url`. An origin check (`Origin`, then `Referer`) protects cookie requests with unsafe methods. A foreign `Origin` also fails safe methods, which covers a WebSocket upgrade.
- Accepted: tokens are `pry_` plus 256 random bits, stored as SHA-256 hashes, one `kind` per credential type, `last_used_at` written at most every 5 minutes.
- Accepted: groups come from the ID token, then from the userinfo endpoint (same `sub`).
- Changed: no `cookie` crate. The server builds and parses the few cookie headers by hand.
- Changed: no `jsonwebtoken` in the mock. The mock signs RS256 with `rsa` and a fixed test key.
- Declined: a `subtle` compare for token lookup. Lookups use the hash as a database key. `subtle` is used for the binder compare only.
- Declined: PKCE for the desktop code (needs a protocol change). See Follow-ups.

## Follow-ups
