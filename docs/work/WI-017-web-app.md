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

### Web client part (2026-11-28)

Plan (from the design agent, codex/gpt-6.1-terra, high):

1. Add the crate `ui/web` (`perry-web`, cdylib) to the UI workspace. It starts `gpui_web` with the `EmojiAndCjk` fallback, then calls `perry_ui::views::install` and `open_main_window`.
2. Make one store for the page origin: a `MemoryCache` with one server, `MemoryCredentials`. A web host sends sign-in to the login route. Add `Host::single_server` to hide the add and remove controls.
3. Handle an ended session. The browser WebSocket does not show an HTTP 401, so probe `/me` after a lost connection. Redirect to the login on `AuthRequired`, with a guard against loops.
4. Narrow layout in `views/app.rs`: under 700 px the sidebar is an overlay panel with a header button.
5. Paste: no key binding on wasm (already the case in `widgets/input.rs`).
6. Build script with a local tool directory, `wasm-opt` with an explicit feature list, a Docker build stage, `[web] dir` in the deploy files.

What I did:

- `client-core`: on wasm32, `recheck_auth` in `actor.rs` probes `/me` after a lost connection. A 401 gives `AuthRequired`, so the actor stops its retry loop. Native code does not change. The core tests and clippy pass.
- `ui`: `Host::single_server` (default `false`). The narrow layout (`is_narrow`, `NARROW_WIDTH = 700`): a "Menu" button in a header bar, the sidebar as an overlay with a scrim, closed after a session or settings selection. Two new tests.
- `ui/web`: the crate is empty on native targets. `WebHost` signs in by going to `/api/v1/auth/login?client=web&redirect=%2F`. The app goes to the login when a connection needs sign-in. A `sessionStorage` guard (15 s) stops a redirect loop.
- `ui/web/build-web.sh [release]` writes `ui/web/dist/` (`index.html`, `perry_web.js`, `perry_web_bg.wasm`). It installs `wasm-bindgen-cli` (the version in `ui/Cargo.lock`, now 0.2.130) and `wasm-opt` 0.133.0 in `ui/web/.tools`. `index.html` uses relative URLs with a `?v=<hash>` query, so a new build never mixes old and new files.
- Release build: the wasm file is 8.4 MB (after `wasm-opt -Oz`). It starts in Chromium with WebGPU and draws the phone layout at 412 px. The Menu button opens the panel.
- `docker/server/Dockerfile`: a `web` stage runs `ui/web/build-web.sh release` and the runtime image copies the files to `/usr/share/perry/web`. `deploy/setup.sh` and `docs/perry-server.example.toml` set `[web] dir`.
- Paste: nothing to change. `widgets/input.rs` already has no paste key binding on wasm, and the default `EntityInputHandler::paste` inserts the text from the DOM event.

What I did not do:

- No end-to-end test with the real server (the server part is a separate item). I did not test the cookie sign-in, a streamed reply or the settings in the browser. I did not test desktop Chrome with a session.
- I did not build the Docker image (a cold build needs the Zed fetch and about 5 minutes of compile time for the web stage). The stage uses the same script that I ran on the host.
- No test of a real phone or the virtual keyboard.

Review (codex/gpt-6.1-terra, high):

- Fixed: `build-web.sh` now uses `cargo install --force` for `wasm-bindgen-cli`, so a version change replaces the old tool.
- Not a bug in this part: `deploy/setup.sh` writes `[web] dir`, and the server config on this branch has no `web` field yet. The server part adds it. Merge both parts together.
- Open (server side): if the browser blocks the session cookie, the server redirects `/` to the login again before the app loads, so the app guard cannot stop that loop. The server login flow needs its own guard.

## Follow-ups

- Server: stop a redirect loop when the browser does not keep the session cookie.

- Run the acceptance checks with the real server: sign-in with the cookie, a streamed reply, settings, at desktop width and at 412 px.
- The tree arrows `▸` and `▾` show as a missing-glyph box on the web, because the bundled fonts do not have them (the browser fallback only covers CJK and emoji). Use text or a drawn shape instead.
- IME first-key bug: not investigated here (known limit).
- A Docker build check in CI.
