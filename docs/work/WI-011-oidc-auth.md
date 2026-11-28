# WI-011: OIDC auth and API tokens

- Status: done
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

### What I did

- `crates/perry-server/src/auth/`: `config.rs` (`AuthConfig`, `AuthMode`), `service.rs` (`AuthService`), `oidc.rs` (discovery, PKCE, code exchange, groups), `routes.rs`, `middleware.rs`, `state.rs` (TTL stores), `redirect.rs`, `cookie.rs`, `token.rs`, `error.rs`.
- Routes (all in `auth::router`): `GET /api/v1/auth/login`, `GET /api/v1/auth/callback`, `POST /api/v1/auth/token`, `POST /api/v1/auth/logout` (needs auth), `GET /api/v1/me` (needs auth). WI-010 must not add `/api/v1/me`.
- Middleware `auth::authenticate`. Order: dev header (dev mode only), `Authorization: Bearer` (`desktop` or `cli` tokens), session cookie (`web_session` tokens, with the origin check). A bad `Authorization` header is a 401. It never falls back to the cookie. Failures answer 401 with the `ApiError` body and `WWW-Authenticate: Bearer`.
- It puts `identity::AuthenticatedUser` and `auth::AuthSession { token_id }` into the request extensions. It reads the user row at each request, so admin changes apply at once.
- Dev mode: the header `X-Perry-Dev-User` creates a user with issuer `perry:dev` (name rules in `docs/authelia.md`). The login routes answer 404 in dev mode.
- `docs/authelia.md`: Authelia client, Perry config, flows, limits.
- 51 new tests (71 in the crate). They use an in-process mock issuer (`mock_oidc.rs`: discovery, JWKS, authorize, token with PKCE and client secret, userinfo; RS256 with a fixed test key in `test_key.pem`). They cover web login, cookie flags, desktop code exchange, code replay (also parallel), expired code, bad state, login CSRF binder, open redirect, loopback redirect bypasses, bad ID tokens (signature, nonce, audience, expiry), revoked and expired tokens, kind mix-up, CSRF origin rules, admin group mapping (ID token and userinfo), dev mode and config checks.
- Result: `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings` and `cargo test -p perry-server` pass.

### Wiring for `main.rs` (orchestrator, after WI-010 merges)

```rust
let auth = perry_server::auth::AuthService::new(config.auth.clone(), &config.base_url, db.clone()).await?;
let protected = api_router /* WI-010 routes, including the /ws upgrade */
    .route_layer(axum::middleware::from_fn_with_state(auth.clone(), perry_server::auth::authenticate));
let app = axum::Router::new()
    .merge(perry_server::auth::router(auth))   // /api/v1/auth/* and /api/v1/me
    .merge(protected);                          // keep /api/v1/version public if wanted
```

- `AuthService::new` is async and calls the OIDC provider (discovery). It fails on a bad config (`AuthError::Config`) or if the provider does not answer.
- Handlers read `Extension<AuthenticatedUser>`. The `/ws` upgrade must also sit behind the layer. The layer then checks `Origin` for cookie requests, which blocks cross-site WebSocket hijack.
- `auth::protocol_user(&db::User)` maps a stored user to the protocol `User`.

### Changes outside `src/auth/`

- `crates/perry-server/Cargo.toml`: new dependencies `axum`, `base64`, `openidconnect`, `perry-protocol` (path), `rand`, `reqwest`, `serde_json`, `sha2`, `subtle`, `tracing`, `url`. `tokio` gets `net` and `time`. Dev: `axum` `form`, `rsa`, `tower`. `Cargo.lock` changes. Expect a merge conflict in `Cargo.toml` and `Cargo.lock` with WI-010 and WI-013. Merge the dependency lists by hand.
- `config.rs`, `identity.rs` and the db repositories: no change. `AuthConfig` now has many fields and `deny_unknown_fields`.

### Code review (codex gpt-6.1-terra) and result

- Fixed (medium): one binder cookie for all logins made two sign-ins in two tabs cancel each other. Each login now has its own cookie `perry_login_<hash of state>`. Test added.
- Fixed (low): the token endpoint error text could carry secrets into the log. The log now has a fixed category only.
- Declined (medium): a flood of `/auth/login` calls can fill the 10 000 entry store. A rate limit belongs in the reverse proxy. It is documented in `docs/authelia.md`.
- Declined for now (medium): no proof of possession for the desktop code. It needs new fields in the protocol (see Follow-ups).
- The reviewer found no issue in redirect validation, origin checks, token kinds, store locking, ID token checks, userinfo subject check, binder compare or panics. No second review: the fixes were small.

### Not done

- No rate limit, no token list or revoke API for users (`GET/DELETE /auth/tokens`), no CLI token creation. The `cli` kind works in the middleware only.
- No cleanup job for expired token rows. Call `Db::delete_expired_api_tokens` from a timer.

## Follow-ups

- Protocol and design: add a PKCE-style binding for the desktop code. `LoginQuery` gets an optional `code_challenge`. `TokenRequest` gets `code_verifier`. The server then rejects an exchange without the verifier when a challenge was set. This stops a local process that reads the loopback redirect.
- Design section 6.2: it should say that `state` is required, that the port is required in the redirect, and that one server instance runs the whole sign-in (state is in memory). Section 14 should list `POST /auth/logout` as authenticated.
- WI-010: put `/ws` behind `auth::authenticate`. Do not define `/api/v1/me`.
- Add `GET/DELETE /api/v1/auth/tokens` (list and revoke own tokens) and a way to create `cli` tokens.
- Add a periodic call of `Db::delete_expired_api_tokens`.
- Move pending logins and codes to the database if the server must run with more than one instance. This needs a new migration.
- A rate limit for `/auth/login` and `/auth/token` in the server, if no reverse proxy exists.
- Use `cargo fetch` before the first offline build: `openidconnect` is a new dependency.
