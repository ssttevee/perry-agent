# Perry design, iteration 7: release v0.0.1

Status: plan (2026-11-30). This file adds to `docs/design.md` and `docs/design-v2.md` to `docs/design-v6.md`.

## 1. Goal

Perry is ready for a first public release, v0.0.1. The user wants these release assets:

- Native desktop packages for macOS, Windows and Linux. They are not signed (code signing and notarization are out of scope), but the GitHub release has prebuilt files for convenience.
- Android: no native app. The web client is a PWA, so Chrome on Android can install it. A shared public copy of the web client (a "hosted client") can connect to any Perry server.
- `perry-executor` binaries for Linux, macOS and Windows.
- An archive of the web client.
- Multi-arch OCI images (`linux/amd64`, `linux/arm64`) on GitHub Packages (`ghcr.io`).
- Build instructions for each asset in the README.

The user also wants clear requirements for each part (server host, workspace container, executor), and a setup that is hard to do wrong.

## 2. Decisions

- **Version:** `0.0.1` in both Cargo workspaces. The git tag is `v0.0.1`. The license is `MIT OR Apache-2.0` (files `LICENSE-MIT` and `LICENSE-APACHE`). Done in WI-101.
- **No signing:** the macOS app is ad-hoc signed only (`codesign -s -`), so it runs on Apple silicon after the user allows it. The README tells the user how to open an app that is not notarized. Windows files are not signed.
- **Build logic in scripts:** each asset has a script in `scripts/release/`. A script runs the same way on a developer machine and in CI. The GitHub Actions workflows only call the scripts. This makes local checks possible.
- **CI:** GitHub Actions. The repository is public, so the hosted runners are free, also `ubuntu-24.04-arm` and `macos-15`. Each asset group has a reusable workflow (`on: workflow_call` and `workflow_dispatch`). `release.yml` runs on a `v*` tag, calls them all, and makes a draft GitHub release with the files and `SHA256SUMS`. The user publishes the draft by hand.
- **Image names:** `ghcr.io/ssttevee/perry-server`, `ghcr.io/ssttevee/perry-workspace` (WI-110; it was `perry-runner`) and `ghcr.io/ssttevee/perry-executor`. Tags: `0.0.1`, `0.0` and `latest`. The images are built natively on an amd64 runner and on an arm64 runner (no QEMU for Rust builds), pushed by digest, and joined into one manifest list. The images have OCI labels (`org.opencontainers.image.source`, `version`, `licenses`, `revision`).
- **Default workspace image:** a release build of the server uses `ghcr.io/ssttevee/perry-workspace:<server version>` when `[docker] workspace_image` is not set, and pulls it when it is missing. A development build uses `perry-workspace:dev`. The old key `runner_image` stays as an alias (WI-110).
- **Hosted client:** the release deploys the web client to GitHub Pages: `https://ssttevee.github.io/perry-agent/`. The client must work under a path prefix (all URLs relative).
- **One web bundle, two modes:** at start, the web client asks its own origin for `api/v1/version`. If the answer is a Perry server, the client is *served* by that server: that server is always in the server list, it cannot be removed, and it uses the cookie session as today. If not, the client is *hosted*: the user adds servers by URL, as in the desktop app. In both modes the user can add more servers.
- **Headless server:** a server without `[web] dir` serves no client (it is already so). The server image sets the web directory by default. `PERRY_WEB_DIR=` (empty) or `[web] enabled = false` turns it off.

## 3. Names and requirements

The docs and the UI use these names. The user chose them on 2026-11-30, so that one word has one meaning. Do not use "runner" alone in the UI or the docs. The internal crate and binary `perry-runner` keep their name; `docs/concepts.md` says that it runs in the workspace container.

| Name | What it is | Where it runs | Requirements |
|---|---|---|---|
| Server | `perry-server`: the API, the web client, the sign-in, the database. | One host with Docker. | Docker Engine 24+ with Compose v2, 2 CPUs, 4 GB RAM, 20 GB disk. The Docker socket. Permission to run privileged containers (the workspace container runs Docker inside). An OIDC provider (the stack includes Authelia). |
| Workspace | A group of projects and sessions with its members. | — | — |
| Workspace container | One container for each workspace (`perry-ws-<id>`, image `perry-workspace`). It runs pi, the git worktrees and the terminals. The server makes it. | The server host. | Nothing more: the server pulls the image. |
| Executor | `perry-executor` on another machine. It runs commands and terminals for agents (`run_on`). It is shared by the whole instance. | Linux, macOS or Windows; a host or a container. | git 2.30+, a shell (bash, zsh, PowerShell or cmd), outbound HTTPS to the server, and the server CA if the CA is private. No Node, no pi, no model keys. |
| Client | The desktop app, the web client (also as a PWA), or the hosted client. | Any. | A browser with WebAssembly, or the desktop app. |

## 4. Asset list for v0.0.1

| Asset | Targets | Item |
|---|---|---|
| `perry-desktop-0.0.1-macos-arm64.dmg`, `...-macos-x86_64.dmg` | macOS 13+ | WI-103 |
| `perry-desktop-0.0.1-windows-x86_64.zip` (the `.exe` and its files) | Windows 10+ | WI-103 |
| `perry-desktop-0.0.1-linux-x86_64.tar.gz`, `...-linux-aarch64.tar.gz` | glibc Linux, X11 or Wayland | WI-103 |
| `perry-executor-0.0.1-<target>.tar.gz` (`.zip` on Windows) | `x86_64-unknown-linux-musl`, `aarch64-unknown-linux-musl`, `aarch64-apple-darwin`, `x86_64-apple-darwin`, `x86_64-pc-windows-msvc`, `aarch64-pc-windows-msvc` | WI-104 |
| `install-executor.sh`, `install-executor.ps1` | Linux and macOS; Windows | WI-104 |
| `perry-web-0.0.1.tar.gz` | The web client (also the PWA and the hosted client) | WI-107 |
| `perry-deploy-0.0.1.tar.gz` | The compose stack (`deploy/` without the test files) | WI-105 |
| `SHA256SUMS` | All files | WI-108 |
| Images | `perry-server`, `perry-runner`, `perry-executor` for `linux/amd64` and `linux/arm64` | WI-102 |

A target that cannot build in CI for a real reason (for example the desktop app on Windows arm64) is left out, and the item log says why.

## 5. Executor setup that is hard to do wrong (WI-104)

- `perry-executor install --url <server> --token <token> [--name ...] [--labels ...] [--ca-url ...]`: enroll, write the config, and install a service that starts at boot or at login, restarts on failure, and writes a log file. The service kinds: a launchd user agent on macOS, a systemd unit on Linux (system unit when root, else a user unit with linger), and a Scheduled Task at logon (or a Windows service when the shell is an administrator) on Windows. `perry-executor uninstall` removes the service and, with `--purge`, the data.
- `perry-executor doctor`: check git, the shell, the data directory, the server URL, TLS (with the CA hint of WI-093), the key and the connection. Each check prints OK or a fix in one line.
- `install-executor.sh` and `install-executor.ps1`: download the binary for the machine from the GitHub release, check the SHA-256, put it in a user directory, and run `perry-executor install` with the arguments.
- Settings > Instance > Runners > Add runner shows a copy-paste command for each OS (Linux and macOS, Windows PowerShell, Docker). The command has the server URL, the one-time token and the CA URL. The token is visible only in the dialog.

## 6. Server stack setup (WI-105)

- `deploy/` uses the release images by default (`PERRY_VERSION`, default the version of the checkout or the archive). `--build` stays possible for development.
- `deploy/setup.sh` checks the requirements first (Docker, Compose v2, `openssl`, `curl`, free ports, privileged containers allowed, disk space) and prints one fix for each failed check. It pulls the runner image, so that the first workspace starts fast.
- A short "first run" path: download `perry-deploy-0.0.1.tar.gz`, run `./setup.sh`, run `docker compose up -d`, open the URL, sign in as `alice`. LAN mode (`lan.sh`) and a real domain are in a second section.
- The server checks the runner image at start: when it is missing and it cannot pull it, the log and `GET /api/v1/admin/health` (or the instance settings) say so clearly.
- Docs: a `docs/concepts.md` with the names and the requirements of section 3, linked from the README.

## 7. Hosted client sign-in (WI-106, WI-107)

The desktop app signs in with a loopback redirect and a one-time code (`/api/v1/auth/login?client=desktop`, then `POST /api/v1/auth/token`). The hosted client uses the same flow with a web redirect:

- **Server config:** `[web] trusted_client_origins = ["https://ssttevee.github.io"]` (the default list has the official hosted client; the admin can change it or make it empty). The served client origin is always trusted.
- **Login:** `GET /api/v1/auth/login?client=hosted&redirect=<url>&state=<nonce>&code_challenge=<S256>`. The server accepts the redirect only when its origin is in the list (exact scheme, host and port; `https` only, except `http://localhost`). After the OIDC sign-in the server redirects to `<url>?code=...&state=...`.
- **Token:** `POST /api/v1/auth/token` with the code and the PKCE `code_verifier`. The answer is a bearer token, as for the desktop. PKCE is required for `client=hosted`.
- **CORS:** for a trusted origin, the API answers preflight requests and sets `Access-Control-Allow-Origin` to that origin, with `Authorization` and `Content-Type` allowed. No cookies cross origins (`Access-Control-Allow-Credentials` is not set).
- **WebSocket:** a browser cannot set headers on a WebSocket. WI-106 chose the **bearer subprotocol**. It needs no ticket route and no extra request. See "Wire format" below.
- **Token storage in the hosted client:** `localStorage` (security hardening is deferred). Sign-out deletes the token on the server and in the browser.
- **Version:** `GET /api/v1/version` needs no sign-in and answers any origin with CORS headers. It now has a `web_client` field.
- **Mixed content:** the hosted client is HTTPS, so it can only reach HTTPS servers. A server with a private CA works when the device trusts the CA. The add-server dialog explains this when a request fails.

### Wire format (WI-106, for WI-107)

All values below are implemented in `crates/perry-server`. The server code names the client kinds `web`, `desktop` and `hosted`.

**1. Detect a Perry server.** `GET <server>/api/v1/version`, without credentials. Any origin can read the answer.

```
200 {"service":"perry","version":"0.0.1","protocol":1,"web_client":true}
```

- `service` is `perry` for a Perry server. `web_client` is true when this server serves its own web client. Old servers do not send `web_client`; treat a missing value as false.

**2. Start the sign-in.** Open this URL in the browser (a full page navigation, not `fetch`):

```
GET <server>/api/v1/auth/login?client=hosted
    &redirect=<url-encoded redirect URL>
    &state=<random string, 1 to 2048 characters>
    &code_challenge=<BASE64URL(SHA256(code_verifier)), 43 characters, no padding>
```

- The client makes `code_verifier` (43 to 128 characters from `A-Z a-z 0-9 - . _ ~`) and keeps it. Use a random value with at least 32 bytes.
- The `redirect` origin (scheme, host and port) must be in `[web] trusted_client_origins` or be the origin of the server. The scheme must be `https`, or `http` with the host `localhost`. The URL must have no user info, no fragment and no query keys `code`, `state` or `error`.
- A bad `redirect`, a missing `state` or a bad `code_challenge` gives `400` with the JSON error body. The server does not redirect to the bad URL.
- After the OIDC sign-in, the server answers `302` to `<redirect>?code=<one-time code>&state=<state>`. Other query keys of `redirect` stay. The code works once, and for `code_ttl_secs` (default 60 seconds).

**3. Exchange the code.** The client checks that `state` is the value it sent. Then:

```
POST <server>/api/v1/auth/token
Content-Type: application/json

{"code":"<code>","code_verifier":"<code_verifier>","name":"<optional label>"}
```

```
200 {"token":"pry_...","expires_at":"2027-...Z"|null,"user":{...}}
```

- `code_verifier` is required. A missing or wrong verifier gives `400` and the code is used up: the client must start again at step 2.
- `token` is the same bearer token as for the desktop app (kind `desktop`, `desktop_token_ttl_secs` lifetime). Send `Authorization: Bearer <token>` on all API requests. `POST /api/v1/auth/logout` with the token deletes it on the server.

**4. CORS.** For an `Origin` in the trusted list (or the server origin), the server sets `Access-Control-Allow-Origin: <that origin>` and `Vary: Origin` on all `/api/v1/...` answers, also errors. A preflight (`OPTIONS` with `Access-Control-Request-Method`) gets `204` without a sign-in and with `Access-Control-Allow-Methods: GET, POST, PUT, PATCH, DELETE, OPTIONS`, `Access-Control-Allow-Headers: Authorization, Content-Type, If-Match, If-None-Match` and `Access-Control-Max-Age: 600`. `ETag` is exposed. `Access-Control-Allow-Credentials` is never set, so the client must not use `credentials: "include"`. Another origin gets no CORS headers (a preflight gets `403`). `GET /api/v1/version` answers any origin.

**5. WebSocket.** Open the socket with two subprotocols:

```js
new WebSocket("wss://<server>/api/v1/ws", ["perry.v1", "perry.bearer." + token])
```

- The browser sends `Origin` itself. The server accepts the upgrade only when `Origin` is in the trusted list, is the server origin, or is in `auth.allowed_origins`. A native client sends no `Origin` and is accepted. Other origins get `403`.
- The server reads the token from the `perry.bearer.<token>` subprotocol and checks it as a bearer token. Exactly one bearer subprotocol is allowed, and `perry.v1` must be offered too (else `400`). A bad or missing token gives `401` before the upgrade, so the browser sees a failed connection.
- On success the server answers `101` with `Sec-WebSocket-Protocol: perry.v1`. It never sends the token back. The messages after the upgrade are the same as in `docs/design.md` section 14.
- Tokens are made of `pry_` and base64url characters, so they are valid subprotocol names. Reverse proxies can log the header; the server does not.
- The subprotocol is not a credential for the REST routes.

**6. Server config.**

```toml
[web]
trusted_client_origins = ["https://ssttevee.github.io"]  # default; [] turns the hosted client off
enabled = true                                           # default: true when dir is set
dir = "/usr/share/perry/web"                             # PERRY_WEB_DIR replaces it; empty = headless
```

## 8. PWA (WI-107)

- `manifest.webmanifest` (name "Perry", icons 192 and 512 px and a maskable icon, `display: standalone`, theme colors from the theme, `start_url` and `scope` relative).
- A service worker that caches the app files (the hashed JS and wasm files, the fonts, the icons). Navigation requests go to the network first, so the served mode still gets the sign-in redirect. Offline, it shows the cached shell with a "no connection" state.
- One icon set for all assets: `assets/icon/` (SVG source and PNG sizes). The desktop packages use the same icon (WI-103 makes it; WI-107 uses it).

## 9. Work items

| Item | Title | Wave | Depends on |
|---|---|---|---|
| WI-101 | Version 0.0.1 and license files | 30 | — (done by the orchestrator) |
| WI-102 | Multi-arch OCI images on ghcr.io | 30 | — |
| WI-103 | Desktop packages for macOS, Windows and Linux | 30 | — |
| WI-104 | Executor binaries and one-command install | 30 | — |
| WI-105 | Server stack setup and the requirements docs | 30 | — |
| WI-106 | Server: hosted client sign-in, CORS and headless mode | 30 | — |
| WI-107 | Web client: hosted mode, many servers and PWA | 31 | 106 |
| WI-108 | Release workflow, GitHub Pages and README | 32 | 102 to 107 |

Owners in wave 30:

- WI-102 owns `docker/` and `.github/workflows/images.yml`, `scripts/release/images.sh`.
- WI-103 owns `ui/desktop/` packaging files, `assets/icon/`, `scripts/release/desktop-*`, `.github/workflows/desktop.yml`.
- WI-104 owns `crates/perry-executor`, `scripts/release/executor*`, `scripts/install-executor.*`, `.github/workflows/executor.yml`, and the Add runner dialog in `ui/perry-ui/src/views/settings/`.
- WI-105 owns `deploy/`, `docs/concepts.md`, `docs/executors.md` text (WI-104 may add the install section), and the runner image default and the start check in `crates/perry-server` (`[docker]` config and the pool).
- WI-106 owns `crates/perry-server/src/auth/`, `crates/perry-server/src/web.rs`, the WebSocket upgrade auth, and the `[web]` config.

Only the orchestrator edits the root `Cargo.toml` and `docs/work/README.md`. No item pushes, makes tags or publishes images or releases. The user approves each push. The items check their workflows with `actionlint` (installed in a local directory) and run their scripts locally where the platform allows (this Mac is arm64 macOS with Docker).

## 10. Not in this release

- Code signing, notarization, an MSI installer, auto-update of the desktop app and of executors.
- An Android or iOS native app.
- A Homebrew tap, winget or apt repository.
- Hardening of the hosted client token storage.

## 11. Names (WI-110, after WI-109)

The user found the word "runner" ambiguous: the UI used it for the workspace container and for the executor machines. The user chose these names on 2026-11-30:

- **Workspace container:** the container of a workspace. UI examples: "Workspace container" (state row), "Recreate container", "Container image", "The workspace container restarted."
- **Executor:** a machine that runs `perry-executor`. UI examples: Settings > Instance > "Executors", "Add executor", "Terminal on <executor name>", "The executor lost its connection." The `run_on` tool text for the agent says "executor".
- **Image:** `ghcr.io/ssttevee/perry-workspace` replaces `perry-runner` before the first release. The dev tag is `perry-workspace:dev`.
- **Config:** `[docker] workspace_image` replaces `runner_image`; the old key stays as an alias with a warning in the log. The deploy setting `PERRY_WORKSPACE_IMAGE` replaces `PERRY_RUNNER_IMAGE`, and the old name still works.
- **Not renamed:** the crate, binary and protocol names (`perry-runner`, `RunnerRequest`, `runner_state` in the API JSON), and the `docker/runner/` directory. They are not visible to users.

