# WI-107: Web client: hosted mode, many servers and PWA

- Status: done
- Wave: 31
- Depends on: 106
- Path: `ui/web/`, the web host in `ui/perry-ui`, `crates/perry-client-core` (auth for the web), `scripts/release/web.sh`, `.github/workflows/web.yml`
- Branch: ssttevee/web-hosted-pwa

## Goal

See `docs/design-v7.md` sections 2, 7 and 8. One web bundle works when a Perry server serves it and when GitHub Pages serves it (the hosted client). It can be installed as a PWA on Android.

## Scope

- Mode check at start with `api/v1/version` on the own origin (relative URL). Served mode: the own server is always in the list and cannot be removed; it keeps the cookie session. Hosted mode: no built-in server.
- Many servers in the web client, as in the desktop app (the server list, Manage servers, add by URL). Sign-in to a server on another origin with the WI-106 flow (redirect to the server, back to the client page with the code, token exchange with PKCE). Keep the tokens in `localStorage`. The API and WebSocket calls use the bearer token for these servers.
- The add-server dialog explains a failed connection: HTTPS needed, the CA must be trusted on the device, the server must trust the origin of the client (`trusted_client_origins`).
- All URLs in the bundle are relative, so that it works at `https://ssttevee.github.io/perry-agent/`. Check this with a local static server under a path prefix.
- PWA: the manifest, the icons (from `assets/icon/` of WI-103; if WI-103 is not merged yet, use a placeholder and write it in the log), and a service worker as in design-v7 section 8.
- `scripts/release/web.sh`: build the bundle and make `perry-web-<version>.tar.gz`. `.github/workflows/web.yml` (`workflow_call` and `workflow_dispatch`): build it and upload it as an artifact.

## Acceptance criteria

- Tests for the mode check and the server list rules.
- Chrome check by the orchestrator: the bundle under a path prefix on a local static server (hosted mode) adds the live stack (`https://perry.192-0-2-10.sslip.io:9443`, which must have the local static origin in `trusted_client_origins`), signs in and shows sessions. The served mode on the live stack still works. Chrome shows the app as installable (manifest and service worker without errors).
- `actionlint` passes.
- `scripts/check-all.sh` passes.

## Log

### What I did

- `crates/perry-client-core`:
  - `mode.rs`: `detect_mode` asks the own origin for `api/v1/version` (5 second timeout). Only a Perry answer with `web_client: true` makes the *served* mode. Everything else is *hosted*. `reconcile_own_server` keeps the own server in the list in served mode (same ID, name and token). `can_remove_server` and `same_server_url` are the list rules.
  - `kv.rs`: a `KeyValue` trait, `PersistentCache` (the server list in a key-value store, with stable IDs) and `KeyValueCredentials` (one token key for each server). The data of the servers stays in memory, as before.
  - `pkce.rs`: the PKCE values, the hosted login URL, the pending sign-in, and the check of the callback (state, age, `error`). The code has no browser calls, so native tests run it.
  - `Options::cookie_origin`: only this server connects without a token. Every other server needs a token. This replaces the old rule "wasm needs no token".
  - Wasm: `fetch` now uses `credentials: same-origin` (it was `include`, which a cross-origin CORS answer without `Allow-Credentials` refuses). The WebSocket sends `["perry.v1", "perry.bearer.<token>"]` when it has a token. The `json` feature of `gloo-net` is on for this.
  - `ClientStore::finish_hosted_sign_in` (token exchange with `code_verifier`). `ClientStore::sign_out` now also calls `POST /auth/logout` in the background (also on the desktop).
- `ui/perry-ui`: `Host::single_server` is gone. `Host::can_remove_server(server)` and `Host::connection_help()` replace it. "Add server" and "Manage servers" show in all modes. The own server of a served client has no "Remove" and no "Sign out". The add-server dialog rejects a URL that is already in the list. On the web it checks the server with `api/v1/version` first, and shows the HTTPS, CA and `trusted_client_origins` help (also in the dialog text and under a server that is not connected).
- Review fixes (codex review): the last server ID is kept in its own key (a damaged list cannot bring old token keys to a new server); a refused `localStorage` delete is an error (sign out shows it); the offline start keeps the served mode when the saved list has the own origin; the worker cache name has the scope.
- `ui/web`: start is now async (mode check, store, callback, window). `signin.rs` starts the hosted sign-in (random bytes from `crypto.getRandomValues`, pending record in `localStorage`, redirect to the page itself without query and hash) and finishes it (reads `?code=&state=`, removes them from the URL with `replaceState` and keeps other keys, checks the state, exchanges the code). An error shows in a red banner. A code without a pending sign-in is ignored. The session redirect of the own server stays, and only the own server uses it.
- PWA: `ui/web/web/manifest.webmanifest`, `ui/web/web/sw.js`, icons in `ui/web/web/icons/`. `build-web.sh` copies them, makes the precache list and the version (a hash of all app files), and fills `sw.js`. All URLs are relative.
- `scripts/release/web.sh` makes `perry-web-<version>.tar.gz` (one top directory, same time stamps and owner on each run). `.github/workflows/web.yml` (`workflow_call`, `workflow_dispatch`) installs Zig 0.17 (with the SHA-256 check), runs the script and uploads the archive and the site directory. `actionlint` passes.

### Checks that I did

- `scripts/check-all.sh` passes on the final commit (after the merge of `main`). `actionlint .github/workflows/web.yml` passes. The first full run had two failures that I fixed: the add-server dialog needed a host (tests have none), and a `cargo fmt` difference.
- Chrome 158 (headless, own profile, port 9444) and a local static server under `/perry-agent/`, with the release bundle (`WASM_OPT=0`; the debug wasm imports `env.log`, as `main` does):
  - Hosted mode starts under the path prefix and shows "No server yet" with "Add server".
  - A server that is not reachable shows the error and the help. A reachable server (a local `perry-server` that trusts `http://localhost:8765`) is added. The server list is in `localStorage` and survives a reload.
  - "Add and sign in" goes to `<server>/api/v1/auth/login?client=hosted&redirect=<page>&state=...&code_challenge=...`. The local server uses dev mode, so it answers "OIDC sign-in is not enabled" (expected).
  - A return with a wrong state shows an error and removes `code` and `state` from the URL (other keys stay). A return with the right state reached the server over CORS (`POST /auth/token` answered 400 "code unknown": the browser could read the answer). A stray `?code=` without a pending sign-in is ignored.
  - Served mode (a local `perry-server` with `[web] dir`, and the `X-Perry-Dev-User` header set by CDP): the own server "Perry" is in the list, connected, and has no Remove and no Sign out.
  - PWA: `getInstallabilityErrors` is empty, the manifest has no errors, the worker is `activated` with the scope of the prefix, the cache has the 7 app files (with the placeholder icons), and a reload without network starts the app.

### What I did not do

- I could not check a real sign-in and a bearer WebSocket. A local server in dev mode has no OIDC login, and I must not use the live stack. The unit tests cover the token exchange and the cookie-or-token rule (`crates/perry-client-core/tests/auth.rs`). The bearer WebSocket subprotocol has no test here.
- The icons: I first made placeholders. `assets/icon/` of WI-103 came into `main` before the end, so after the merge `build-web.sh` copies `perry-180.png`, `perry-192.png`, `perry-512.png` and `perry-maskable-512.png` from `assets/icon/png/`. No placeholder stays in the tree. I did not look at the real icons in Chrome after this change; check them on the manifest page.
- No `wasm-opt` run (I used `WASM_OPT=0`). The normal release build runs it.
- I did not change `crates/perry-server`. The server already serves `sw.js`, the manifest and the icons as plain files (`sw.js` is not hashed, so it has `no-cache`, which the worker update check needs).

### What the orchestrator must check

1. Build the release bundle (`ui/web/build-web.sh release`, or `scripts/release/web.sh`).
2. Hosted mode: serve `ui/web/dist` under `/perry-agent/` on `http://localhost:<port>` (for example `python3 -m http.server` in a directory that has `dist` as `perry-agent`). Add `http://localhost:<port>` to `trusted_client_origins` of the live stack. Open the page, add `https://perry.192-0-2-10.sslip.io:9443`, sign in, and check that the sessions show (this proves the bearer REST calls and the bearer WebSocket subprotocol). Then sign out and check that the token is gone (`localStorage` key `perry.token.<id>` and the server side).
3. Served mode: open the live stack. The own server is in the list, has no Remove, and the cookie session works as before.
4. Chrome (DevTools, Application): the manifest and the worker show no errors, and "Installability" has no issue.
5. After a new build, the worker must replace the old cache (`perry-app:<scope>:<version>`): check that only one cache stays.

### What the user must test on the Pixel

1. Open the hosted client (GitHub Pages, after WI-108) in Chrome on Android. Add the server URL. The device must trust the CA of the live stack (Android: install the CA as a user certificate; Chrome then trusts it).
2. Sign in (the page goes to the server and back). Check that the sessions show and that a prompt streams.
3. Chrome menu: "Install app" (or "Add to Home screen"). Start the app from the icon: it must open without the Chrome bar.
4. Switch off the network and start the app: the shell must start, and the server must show "not connected".
5. Check that the keyboard and the touch input work in the installed app as in the browser.

### Orchestrator check (2026-11-30)

The orchestrator redeployed the live stack with WI-103, WI-104, WI-106 and WI-107, and added `http://localhost:8095` to `[web] trusted_client_origins`. The bundle (`WASM_OPT=0 scripts/release/web.sh`) was served by `python3 -m http.server` under `/perry-agent/`. Chrome at 1280x800:

- Hosted mode: "No server yet", then Add server with the live stack URL and "Add and sign in". The redirect went to Authelia. After the sign-in as `alice`, the client came back and showed the sessions of the Demo workspace. A session transcript loaded.
- The WebSocket opened with status 101 and the subprotocol `perry.v1` (CDP network events).
- Sign out removed `perry.token.1` from `localStorage`, and the old token then got 401 from the server.
- Served mode: App > Servers shows the own server with no Remove and no Sign out.
- Not checked: the PWA install prompt and the icons, a second build and the cache cleanup.

Problems found:

- A blank page after App > Servers, then Instance > Runners, in the served mode. This is WI-109.
- The served mode shows "Sign in" for the own server while it is connected (in WI-109).

## Follow-ups

- A hosted server that needs a sign-in shows no hint in the sidebar (the user must open the server switcher to find "Sign in"). Add a visible "Sign in" state on the empty sidebar.
- Tokens are in `localStorage` (design-v7 section 7: hardening is deferred). A short token life and a refresh would help.
- The cache keeps only the server list. Cache the sessions for an offline start (IndexedDB).
- The mode check: an outage of the served server at page load is covered only when the saved list has the own origin (first visit during an outage is hosted mode until the next load).
