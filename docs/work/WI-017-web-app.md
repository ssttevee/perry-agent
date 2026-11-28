# WI-017: Web app build

- Status: in-progress
- Wave: 3
- Depends on: WI-008, WI-015
- Path: `ui/web` (new crate in the `ui/` workspace), `crates/perry-server` (static files), `docker/server`
- Branch: `ssttevee/implement-wi-017-web-client`

## Goal

Build `perry-ui` for the web and serve it from the server (design section 13.3). If WI-008 says no-go, build the Leptos fallback.

## Gate

WI-008 gate passed on 2026-11-28 (see `spikes/gpui-web/REPORT.md`, "Gate result"). Build on GPUI, not Leptos.

## Scope

- A web entry crate for `perry-ui` (wasm32, `gpui_web`, WebGPU). Follow the spike build: Rust 1.100.0, `wasm-bindgen` CLI matching the crate version, `wasm-opt` with an explicit feature list (not `--all-features`), bundled fonts and the CJK and emoji canvas fallback.
- `perry-client-core` on wasm: same-origin requests with the cookie session (no bearer token), WebSocket through `gloo-net`. No SQLite cache and no keychain on the web.
- Server: serve the built files at `/` (with the right content types and caching, `index.html` without cache). A browser with no session goes to the login (WI-025 redirect).
- Docker: the server image builds the web files (a build stage with the wasm target and `wasm-bindgen-cli`), or the server reads them from a directory. Keep a server build without the web files possible for tests.
- Phone layout: at a narrow width (for example under 700 px), show the sidebar as a panel that the user opens and closes, not a fixed column. The user uses Chrome on mobile.
- Paste on the web: GPUI gets paste as a DOM event; do not bind a paste key in the prompt input on wasm (spike finding 1).

## Known limits (accepted)

- IME: the first key of a composition goes in as plain text (`n日本語`). Accepted for now. Record a follow-up if the cause is in `gpui_web`.
- No accessibility tree on the web (design 13.3). Firefox and iOS Safari are not tested.

## Acceptance criteria

- The server serves the web app at `/`. The web app signs in with the cookie session and shows sessions.
- The session view streams a reply, and the settings screens work, in desktop Chrome and at phone width (412 px) in Chromium.
- `ui/` passes fmt, clippy and tests. The root workspace passes too. A wasm build check runs in the tests or in a script.

## Log

## Follow-ups
