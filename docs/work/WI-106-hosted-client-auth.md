# WI-106: Server: hosted client sign-in, CORS and headless mode

- Status: in-progress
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

## Follow-ups
