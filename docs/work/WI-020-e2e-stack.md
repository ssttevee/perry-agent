# WI-020: End-to-end stack with Authelia

- Status: done
- Wave: 3
- Depends on: WI-010, WI-011, WI-012, WI-013
- Path: `deploy/`
- Branch: `ssttevee/authelia-e2e-stack`

## Goal

Give a `docker compose` stack for a home lab: perry-server, Authelia (file users), and a reverse proxy, plus an end-to-end test script.

## Notes from earlier items

- WI-005: add a live test that runs the generated agent dir through a real pi (behind `PERRY_PI_BIN`).
- WI-007: test the runner image on amd64 and on a native Linux host. Pin the base image digests and Docker apt versions.
- WI-013: run the server in a container on `perry-net`, or add a dev mode that reaches runners through published ports. A host process cannot resolve `perry-ws-<id>` on Docker Desktop.
- WI-013: add image-change detection and a `recreate` operation for runner containers, and an orphan clean-up command.
- WI-011: login state and desktop codes are in memory. A restart cancels sign-ins in progress. Run one server instance.
- WI-011: rate limit `/api/v1/auth/login` at the reverse proxy (see `docs/authelia.md`).
- WI-014: test that the client resyncs and shows the pending UI requests after a server restart.
- WI-019: the stack needs wildcard DNS and a wildcard TLS certificate for the proxy base domain, for example `*.apps.lab.example`. Test one proxied dev server through the stack.
- WI-021 and WI-023: run the server with `docs/perry-server.example.toml` as a base. `[proxy]` needs a resolver for Docker (`DockerResolver`) when `base_domain` is set.
- WI-023: test the `[proxy]` section through the real binary in the stack. No test did this yet.
- Add a server image (`docker/server/Dockerfile`), so that the server runs on `perry-net` and can reach `perry-ws-<id>` (WI-013 note). The server needs the Docker socket of the host to manage runner containers.

## Acceptance criteria

- The stack starts. A scripted test signs in, creates a workspace, starts a session with the fake pi or a real model key, and reads events.

## Log

### Plan (Codex plan review, accepted with changes)

- Images: the server image `docker/server/Dockerfile` (multi-stage like the runner image, Debian slim runtime with tini and curl). The e2e builds a test runner image (`deploy/e2e/Dockerfile.runner`): the runner image plus the `fake_pi` example of `perry-runner`, with `PERRY_PI_BIN` set. No model key is needed.
- Compose: `perry-server`, `authelia` (4.39.28, pinned) and `caddy` (2.11) on one named network. Runner containers are made by the server on the same network (`[docker] network`). The e2e uses a new network name and a new compose project in each run. An old `perry-net` on the host stays untouched.
- Host names: `perry.localhost`, `auth.perry.localhost`, `*.apps.perry.localhost`. `*.localhost` resolves to loopback in browsers and curl without `/etc/hosts`. The plan review said Authelia may reject it. A `validate-config` spike showed that Authelia accepts it. Declined: a wildcard DNS service (needs the internet).
- Port: Caddy listens on the published port inside the network too (`https_port`), and has the aliases for the main and Authelia hosts. So the server calls Authelia with the same URL (with port) as the browser. The e2e uses 18443 or the next free port.
- TLS: `setup.sh` makes a local CA and one certificate with the three SANs (not Caddy internal CA). Reason: the server needs the CA file at start, and a script CA is available before Caddy runs.
- CA trust: the crate uses reqwest `rustls-tls` (webpki roots only), so `SSL_CERT_FILE` has no effect. Workaround in the image build only: build arg `SERVER_NATIVE_ROOTS=1` swaps the feature to `rustls-tls-native-roots` with `sed` and builds without `--locked`. The repository is not changed. See Follow-ups.
- Authelia: the cookie domain is the Authelia host, not the main domain, so that the Authelia cookie never goes to workspace proxy hosts. `consent_mode: implicit` and `one_factor` make the scripted login simple (sample only, noted in the README). The signing key and the hashes come from the Authelia image (no host install). Everything generated is in `deploy/.generated` (ignored by git and Docker).
- Scripted login: Perry login redirect, Authelia authorization (flow id in the portal redirect), `POST /api/firstfactor` with `flowID` and `flow: openid_connect`, then follow `data.redirect` to the Perry callback. All with one curl cookie jar and `--resolve`.
- Events: a Node 22 probe (`deploy/e2e/ws-probe.mjs`) runs in a container of the test runner image on the stack network. It uses the WebSocket with the session cookie, and waits for `agent_settled`. The entries API is read too.
- Proxy test: `python3 -m http.server 3000` in the runner (`docker exec -d`), then `curl -L` through `3000--<slug>.apps.perry.localhost:<port>` (grant redirects included).
- Clean-up: delete the workspace through the API (tests that path), then a sweep by label and network (only if this run made the network), `compose down -v`, remove images and the scratch directory, then a leak check.

### Done

- `docker/server/Dockerfile`, `deploy/{compose.yaml,Caddyfile,setup.sh,e2e.sh,README.md}`, `deploy/authelia/*.tmpl`, `deploy/e2e/{Dockerfile.runner,ws-probe.mjs}`, ignore rules.
- `deploy/e2e.sh` passes on Docker Desktop (macOS arm64, Docker 29.8.2). Final run: 29 s warm (image build 8 s from cache, stack start 11 s, sign-in 2 s, workspace and runner up 1-2 s, delete 2 s). The checks: anonymous `/me` is 401; sign-in and `/me` is admin; runner container on the run network; `git init` in the project; events `agent_start ... agent_end, agent_settled` over the WebSocket; entries; `x-perry-sync: ok` and the file in the runner; proxied dev server content, and a 302 without cookie; a second user (bob) gets 404; workspace delete removes container and volumes; no leaks.
- The first run failed because the Authelia 4.39 image has no `authelia healthcheck` command. The health check uses `wget` on `/api/health`.
- I also ran the README steps by hand (`setup.sh`, `compose up --build`, curl to `/api/v1/version` with and without `--resolve`).

### Not done

- amd64 and a native Linux host were not tested. A cold build (no BuildKit cache) was not timed.
- No real model key test (the fake pi only). No browser test of the Authelia pages.
- No rate limit at the proxy (stock Caddy has none). The README says so.

### Review (Codex, `gpt-6.1-terra`)

- Fixed: `setup.sh` could delete any existing `PERRY_GEN_DIR` that had no `compose.env`. Now it refuses a non-empty directory that has no marker file.
- Fixed: a custom `PERRY_GEN_DIR` inside the repository would enter the Docker build context. Now `setup.sh` refuses it (the default and `.e2e-*` are ignored by `.dockerignore`).
- Fixed (partly): passwords were in the arguments of `docker run`. Now they go through the environment. Authelia has no stdin or file input, so they are still visible inside the container process list for a short time.
- Fixed: the e2e clean-up now touches the network and the containers on it only when this run made the network, and the script checks that the network name is free first. INT and TERM exit with 130 and 143.
- Fixed: the leak check also looks at the container name and the volume names of each workspace.
- Fixed: `tls.key` has mode 0600.
- Declined: dropping the `sed` build switch. It stays until the crate change (follow-up). `--locked` is off only for that switch.

## Follow-ups

- Server (needed by the stack): trust a configured CA. Add `auth.ca_file` (or the reqwest `rustls-tls-native-roots` feature) for the OIDC client in `auth/oidc.rs`, so that a private CA works with Authelia without the build switch. Then remove `SERVER_NATIVE_ROOTS` from `docker/server/Dockerfile`, `compose.yaml` and `setup.sh`.
- Server: an unauthenticated browser on a proxy host gets a redirect to the grant route and a JSON 401 there (WI-019 follow-up). The login page redirect is still open.
- Server and Docker: a `recreate` operation and image change detection for runner containers (WI-013), and an orphan clean-up command. The README tells the user to remove them by label.
- Stack: pin the base images by digest for release builds. Test on amd64 and on a native Linux host (the server container runs as root for the socket; use `group_add` with a non-root user).
- Stack: add a rate limit at the proxy for `/api/v1/auth/login` (Caddy needs a module).
- Stack: add a live test with a real model key (`PERRY_E2E_MODEL_KEY`) when a key is available.
- CI: run `deploy/e2e.sh` in CI on a Docker host that allows privileged containers.
