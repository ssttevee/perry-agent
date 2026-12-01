# WI-106: Server: hosted client sign-in, CORS and headless mode

- Status: done
- Wave: 30
- Depends on: —
- Path: `crates/perry-server/src/auth/`, `crates/perry-server/src/web.rs`, the WebSocket upgrade auth, the `[web]` config, `docs/perry-server.example.toml`
- Branch: ssttevee/hosted-client-auth

## Goal

See `docs/design-v7.md` sections 2 and 7. A web client on another origin (the GitHub Pages hosted client) must be able to sign in to a Perry server, call the API and open the WebSocket. The server can run without the web client.

## Scope

- `[web] trusted_client_origins` (default `["https://ssttevee.github.io"]`) and `[web] enabled` (default true when `dir` is set). `PERRY_WEB_DIR` empty turns the web client off in the image.
- `client=hosted` in `GET /api/v1/auth/login` with a redirect on a trusted origin and PKCE (S256). `POST /api/v1/auth/token` checks the `code_verifier` for hosted codes. Reuse the desktop code path.
- CORS for trusted origins on `/api/v1/...`: preflight, `Allow-Origin` echo, `Authorization` and `Content-Type`, `Vary: Origin`, no credentials. Other origins get no CORS headers.
- WebSocket auth from a browser on another origin: choose the subprotocol bearer or a one-time ticket (design-v7 section 7), implement it, and check the `Origin` of the upgrade. Document the choice in design-v7 section 7 and in the protocol docs, so that WI-107 can use it.
- `GET /api/v1/version` must answer without auth and with CORS for any origin, so that a client can detect a Perry server (WI-107 uses it for the mode check). Add the server version and a `web_client` flag.
- Tests for each rule: an untrusted redirect, a missing or wrong verifier, a reused code, CORS for a trusted and an untrusted origin, the WebSocket auth and the `Origin` check, the headless mode.

## Acceptance criteria

- Server tests as in the scope.
- A manual check with `curl` against a local server: the login redirect for `client=hosted`, the CORS preflight and the token exchange. Write the commands in the log.
- `scripts/check-all.sh` passes.

## Log

### What I did

- Protocol: `ClientKind::Hosted`, `LoginQuery.code_challenge`, `TokenRequest.code_verifier`, `VersionResponse.web_client` (all optional, so old clients work). The wire test of `/version` now has `web_client`.
- `[web]` config: `trusted_client_origins` (default `["https://ssttevee.github.io"]`), `enabled` (default true when `dir` is set), `WebConfig::apply_env_dir`. `main.rs` reads `PERRY_WEB_DIR`: empty turns the client off, a value replaces `dir`. `enabled = false` skips the `dir` check.
- Hosted sign-in: `client=hosted` reuses the desktop code path (`Target::Desktop` with a `code_challenge`). The redirect must be `https` (or `http://localhost`) on a trusted origin. PKCE S256 is required. A missing or wrong verifier fails and uses up the code.
- CORS: new `auth/cors.rs`, a layer outside `json_errors` and the auth gates, inside the proxy layer. It covers `/api/v1/...` only.
- WebSocket: bearer subprotocol (`perry.v1` plus `perry.bearer.<token>`). The server selects only `perry.v1`. Every upgrade with an `Origin` header must come from a trusted origin, the server origin or `auth.allowed_origins`.
- `GET /api/v1/version` has `web_client` and answers any origin with CORS headers.
- Docs: design-v7 section 7 has the exact wire format for WI-107. `docs/design.md` section 13 has a pointer. `docs/perry-server.example.toml` had two `[web]` tables; I merged them into one and added the new keys.
- Tests: unit tests (redirect rules, PKCE, config), auth tests (hosted login, verifier, reuse, desktop unchanged, CORS, WebSocket subprotocol checks) and full-app tests (version and `web_client`, headless, default CORS, real WebSocket handshake with the subprotocol).
- Review by a codex child: it found a missing `If-None-Match` in the CORS allow list and a weak desktop test. Both fixed.

### What I did not do

- No ticket route (`/api/v1/ws-ticket`): the bearer subprotocol was enough.
- No change to the docker files or the image for `PERRY_WEB_DIR`. The image owner (WI-102/105) must set the variable for the server image, or leave `[web] dir` in its config.
- The hosted client token has no extra hardening (out of scope, design-v7 section 10).
- The CORS layer covers `/api/v1` only. The proxy hosts and the executor listener have no CORS.

### Manual check

A real OIDC sign-in needs a provider. The mock provider exists only in unit tests, and dev mode has no login route (`404`). So the login redirect and the token exchange are covered by the tests `hosted_*` in `crates/perry-server/src/auth/tests.rs`. I ran a local `perry-server` in dev mode on port 18906 (config: `mode = "dev"`, `[web] enabled = false`) and these commands gave these results:

```
curl -si -H 'Origin: https://any.example' $B/api/v1/version
  -> 200, access-control-allow-origin: https://any.example, {"service":"perry",...,"web_client":false}
curl -si -X OPTIONS -H 'Origin: https://ssttevee.github.io' -H 'Access-Control-Request-Method: POST' \
  -H 'Access-Control-Request-Headers: authorization,content-type' $B/api/v1/workspaces
  -> 204, allow-origin: https://ssttevee.github.io, allow-headers: Authorization, Content-Type, If-Match, If-None-Match
curl -si -X OPTIONS -H 'Origin: https://evil.example' -H 'Access-Control-Request-Method: POST' $B/api/v1/workspaces
  -> 403, no allow-origin
curl -si -H 'Connection: Upgrade' -H 'Upgrade: websocket' -H 'Sec-WebSocket-Version: 13' \
  -H 'Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==' -H 'Origin: https://evil.example' \
  -H 'Sec-WebSocket-Protocol: perry.v1, perry.bearer.pry_x' $B/api/v1/ws   -> 403
  (same with Origin: https://ssttevee.github.io                           -> 401, bad token)
```

With an OIDC server the commands are: `curl -si "$B/api/v1/auth/login?client=hosted&redirect=https%3A%2F%2Fssttevee.github.io%2Fperry-agent%2F&state=a&code_challenge=E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"` (302 to the provider), then after the sign-in `curl -s -X POST $B/api/v1/auth/token -H 'Content-Type: application/json' -d '{"code":"<code>","code_verifier":"dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"}'`.

### What the orchestrator must check

- `terminal_input_over_the_rate_limit_gets_an_error_and_is_dropped` (`tests/terminals.rs`) failed when the machine had a load average above 100, because it depends on timing. It passes when the load is low. It is not related to this item. Add it to the list of flaky tests.
- WI-107 must follow the wire format in design-v7 section 7.
- Small changes outside the owned files: `perry-protocol` (`rest.rs`, `tests/wire.rs`), `perry-client-core/src/auth.rs` (`code_verifier: None`), `app/mod.rs` (the CORS layer, the trusted origins, the `web_client` flag), `api/meta.rs`, `api/ws.rs` (`protocols`), `main.rs` (`PERRY_WEB_DIR`). WI-104 only reads `/version`; the new field is additive.

### What the user must test

- With a real stack: open the hosted client, add the server by URL, sign in, and see that the API and the WebSocket work (after WI-107).
- Check that the served client (same origin, cookie) still signs in.
- Check a server with `PERRY_WEB_DIR=` (empty): `/` must answer the "not installed" page and `/api/v1/version` must say `web_client: false`.

## Follow-ups

- WI-102/105: set or clear `PERRY_WEB_DIR` in the server image and in `deploy/`.
- Rate limit the login route for hosted clients if the public hosted client gets abuse.
- Add a `Retry`/revoke list for hosted tokens in the settings UI (the tokens have the name that the client sends).
