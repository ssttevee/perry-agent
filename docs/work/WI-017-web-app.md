# WI-017: Web app build

- Status: done
- Wave: 3
- Depends on: WI-008, WI-015
- Path: `ui/web` (new crate in the `ui/` workspace), `crates/perry-server` (static files), `docker/server`
- Branch: `ssttevee/implement-wi-017-web-client` (web client), `ssttevee/server-web-app-static-serving` (server)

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

### Server part

Branch `ssttevee/server-web-app-static-serving`. Scope: `crates/perry-server` and its docs.

Plan (from the design delegate, codex gpt-6.1-terra, high):
- Add `web` module and `tower-http` (`fs` feature) for file semantics. Wrap it for path checks, the HTML fall back and cache headers.
- `[web] dir` is optional. `web::prepare` runs at the start of `app::build`. A missing directory or `index.html` stops the start with an error that names the path.
- No `dir`: `/` gives a short 404 HTML page. No login for this page.
- `index.html` and the HTML fall back need a session (`auth::authenticate`, with the WI-025 login redirect). Other files are public.
- An unknown non-API path gets `index.html` only if `Accept` has `text/html`. Else 404.
- Check the path after percent-decoding. Refuse `..`. Keep `/api` out of the file handler.
- The web router is the `fallback_service` of the app router. `proxy::dispatch` stays the outermost layer.

What I did:
- `[web] dir` config, `web::prepare`, `AppError::Web`, `web::router` (new `web` module). `app::router` takes the checked `Web`.
- Content types come from `mime_guess` through `tower-http` (`application/wasm`, `text/javascript`, `font/woff2`). All files have `Cache-Control: no-cache` and `Last-Modified` (304 works). `.br` and `.gz` siblings are served when accepted, with `Vary: Accept-Encoding`.
- Review by codex gpt-6.1-terra (high) found three problems. I fixed all three:
  - High: `/%69ndex.html` and `index.html.br/.gz` skipped the session check. The path is now decoded and classified first (`web::classify`). The compressed index copies are never served as files.
  - Medium: `/%61pi/x.js` could reach the file handler. The decoded path is now checked.
  - Medium: the SPA fall back changed by `Accept` without `Vary: Accept`. Index and 404 answers now have `Vary: Accept`. The 404 has a text body type, so `json_errors` keeps the header.
- Unknown `/api/...` paths still go through the auth gate (anonymous gets 401, a member gets the JSON 404). `app::api_gate` does this for the web fall back. The test `routes_are_behind_the_auth_layer_and_errors_are_json` found the regression.
- Tests: unit tests in `web.rs` (temp dir, fake files), one OIDC test in `auth/tests.rs` (login redirect, cookie opens the page, same-origin and foreign-origin API calls), two tests in `tests/app.rs` (real socket, bad dir stops the start).
- Docs: `docs/perry-server.example.toml` and design section 13.3.

Checks (all pass): `cargo fmt --check`, `cargo clippy --all-targets --all-features -- -D warnings`, `cargo test --all-features`.

What I did not do:
- No symlink escape check. The directory is trusted deployment content (documented in `web.rs`).
- No `Range` tests. `tower-http` handles ranges for files.
- Dev mode (`auth.mode = "dev"`) has no browser login. The web app needs OIDC mode. A dev tool can set the dev header.
- No cache-busting names. The client build does not hash file names, so all files use `no-cache` with `Last-Modified`.
- The WebSocket upgrade with the cookie is not tested end to end here. The origin check is the same code that the REST test covers (`check_origin` runs for every cookie request).

Follow-ups:
- If the client build hashes file names, use `Cache-Control: public, max-age=31536000, immutable` for those files.
- Add an `ETag` if a build tool does not keep file times (Docker `COPY` keeps them).
- Set the public origin equal to `base_url`, or add it to `auth.allowed_origins` in `deploy/` config.

### Orchestrator check after the merge (2026-11-28)

- Built the server image with the web stage (about 6.5 min with warm caches) and restarted the local stack. The image has `/usr/share/perry/web` (index.html, JS glue, 8.4 MB wasm).
- A browser with no session goes from `/` to the login. Sign-in through Authelia returns to `/`, and the app loads with the cookie session.
- Desktop Chrome (1280 px): the tree, a worktree session, and a streamed reply from the real model (screenshots at 4 s showed a partial line and status `running` with Abort and Steer; the end showed 30 lines and status `idle`).
- Phone width (412 px, Chrome device emulation): the Menu button opens the sidebar as an overlay; picking Settings closes it; the settings screens fit the width.
- The T3 browser preview timed out on the self-signed site twice, so the check used Chrome through `puppeteer-core` with `--ignore-certificate-errors`.

## Follow-ups

- Server: stop a redirect loop when the browser does not keep the session cookie.

- Run the acceptance checks with the real server: sign-in with the cookie, a streamed reply, settings, at desktop width and at 412 px.
- The tree arrows `▸` and `▾` show as a missing-glyph box on the web, because the bundled fonts do not have them (the browser fallback only covers CJK and emoji). Use text or a drawn shape instead.
- IME first-key bug: not investigated here (known limit).
- A Docker build check in CI.
