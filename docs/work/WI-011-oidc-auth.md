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

## Follow-ups
