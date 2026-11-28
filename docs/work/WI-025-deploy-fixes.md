# WI-025: Server fixes for home-lab deployment

- Status: done
- Wave: 5
- Depends on: WI-020, WI-024
- Path: `crates/perry-server`, `docker/server`, `deploy/`
- Branch: ssttevee/server-home-lab-fixes

## Goal

Fix the server gaps that the end-to-end stack (WI-020) and the app integration (WI-023) found, so that a home-lab user can run the stack without build switches.

## Scope

- Auth: add `auth.ca_file` (a PEM bundle) for the OIDC client, and use the system roots plus that file. Then remove `SERVER_NATIVE_ROOTS` from `docker/server/Dockerfile`, `deploy/compose.yaml` and `deploy/setup.sh`.
- Login redirect: a browser without a session on the proxy grant route, or on the main host, goes to the login flow and back. API clients still get JSON 401 (decide by `Accept` header).
- Runner containers: detect an image change and recreate the container on the next start; add a `recreate` admin operation; add an orphan clean-up (containers and volumes with the `perry.workspace` label and no workspace row) as a CLI subcommand of `perry-server`.
- Idle stop: hold an `ActivityGuard` while a session runs, so that the idle stop does not stop a runner during a long tool call (WI-023 follow-up).

## Acceptance criteria

- `deploy/e2e.sh` passes without `SERVER_NATIVE_ROOTS`.
- Tests for the CA file, the redirect rules, image change detection (fake Docker), orphan clean-up (fake Docker) and the activity guard.

## Log

### Plan (from the plan review)

- CA file: `auth.ca_file` is a PEM bundle. Only the OIDC `reqwest` client trusts it, in addition to the system roots (`reqwest` feature `rustls-tls-native-roots`; the runtime image has `ca-certificates`). A missing, empty or invalid file stops the start. The tests use a local TLS server with a generated CA (`rcgen`, `tokio-rustls` as dev dependencies).
- Browser redirect: the auth middleware (`authenticate`) redirects only a `GET` or `HEAD` request that asks for `text/html` (quality above 0), has no `Authorization` header and no upgrade, and fails with "no valid session". `*/*` and a missing `Accept` get the JSON 401. The return path is the path and query of the request. The login route and `web_return_path` check it again, so no absolute URL and no `//` path can pass. The grant route of the proxy is on the main host, so the return path is `/api/v1/proxy/authorize?...`. The proxy flow then goes back to the proxy host as before.
- Image change: compare the image ID (`sha256:...`) of the container with the local image ID of `docker.runner_image`, not the tag text. A stopped container with another ID is removed and created again at the next start. A running container is never replaced by `ensure_running`. The volumes and the token stay. If the image is not present, the container stays.
- `recreate`: admin only, `POST /workspaces/{ws}/recreate`. The pool holds the lifecycle lock for writing, the runtime stops, removes and starts the container, and the pool closes the old connection. A stopped runner stays stopped.
- Orphan clean-up: `perry-server --config <file> cleanup-orphans [--apply]`. A candidate must have `perry.managed=true`, a workspace ID in `perry.workspace`, a `perry.kind` that fits, and the exact Perry name. The row and the labels are checked again before each removal. Containers go first. Volumes are never removed with force. A list error stops the run. The command needs an existing `perry.db`.
- Activity guard: one guard for each session in state `running` or `waiting_ui`, held by the connection of the pool. It is released on a state that is not working, on `SessionUnknown`, on evict, stop and shutdown, and when the connection ends. A session with no event for six hours loses its guard. `restore` takes a guard for sessions that the runner confirms and that the index shows as working.

### What I did

- `auth.ca_file` (PEM bundle) for the OIDC client, with the system roots (`rustls-tls-native-roots`). Tests use a local TLS server with a generated CA: trusted file, bundle with many certificates, no file, wrong CA, no leak to other clients, bad files. Removed `SERVER_NATIVE_ROOTS` from the Dockerfile (it builds with `--locked` again), `compose.yaml`, `setup.sh`, `e2e.sh` and the README. `setup.sh` writes `ca_file = "/etc/perry/ca.crt"`.
- Login redirect in `auth::authenticate` (see the plan). Tests: redirect and return after the login, the proxy grant route, expired cookie, API clients, POST, upgrade, bad bearer, dev mode, path rules.
- Image change detection by image ID (`DockerApi::inspect_image`, `ContainerInfo::image_id`), replacement of a stopped container at the next start, `WorkspaceRuntime::recreate`, `POST /workspaces/{ws}/recreate` (admin), `RunnerPool::recreate_runner`. Fake Docker tests: changed ID, same ID, running container, missing image, same ID under another tag, failed start, recreate (running, stopped, no container, archived, failures, foreign container). API test for the admin rule and the 502.
- `perry-server --config <file> cleanup-orphans [--apply] [--allow-empty-database]` and `docker::cleanup_orphans`. Fake Docker tests: dry run, apply, live and archived workspaces, bad or foreign labels and names, volume in use, failed stop, list error, recheck of the row and the labels, empty database.
- Activity guard: `SessionGuards` in the pool (one guard for each running or `waiting_ui` session, `WorkspaceHost::activity_guard`). Unit tests with a counting host. Integration tests with the fake pi prompt `long`: two quiet sessions hold two guards, an abort releases one, an archive releases the rest, and a runner restart releases them.
- `deploy/e2e.sh`: login redirect checks (browser gets 302 to the login with the grant path as return path, API client gets JSON 401) and a `recreate` step (new container, the data volume keeps the config file).

### Results

- `cargo fmt --check`, `cargo clippy --workspace --all-targets --all-features -- -D warnings` and `cargo test --workspace --all-features`: pass (495 tests).
- `deploy/e2e.sh` on Docker Desktop without `SERVER_NATIVE_ROOTS`: pass (60 s), and nothing is left behind. Note: an old `perry-runner:dev` image that is older than WI-023 does not know `sync_config` (the config PUT times out). Build the runner image from the checkout (the script does this when `PERRY_E2E_RUNNER_BASE` is not set).

### Code review (Codex gpt-6.1-terra, high)

Three important findings. All fixed in the commit "server: fix the review findings of WI-025":

1. `recreate` left the state `stopping` after a failed stop or removal (reconcile would not start the runner after a restart), and the pool closed the connection after a failure. Now the state is `error` and the pool closes the connection only after a success.
2. `cleanup-orphans --apply` accepted an unrelated empty database. Now it refuses when the database has no workspace and orphans exist, unless `--allow-empty-database` is set.
3. A lost connection kept the session guards. Now `Disconnected` releases all guards. Declined: no rebuild of guards after a reconnect. A long quiet tool call during a network blip can lose its guard until the next state event of the session.

No second review (the fixes were small).

### Decisions and limits

- A running container with an old image is not replaced by `ensure_running`. Use `recreate` or stop the runner.
- `recreate` always keeps the volumes and the token. A stopped runner stays stopped.
- `cleanup-orphans` needs the server stopped (no shared lifecycle locks). The row and label checks make a run against a live server safe for resources of existing workspaces, but this is not supported.
- The guard cap is a constant (six hours). It is not in the config.

## Follow-ups

- Design 14 (API outline): add `POST /workspaces/{ws}/recreate    admin only; replace the runner container with a new one from the current runner image; the volumes stay; live sessions end`.
- Design 8.1: add this text: "At the next start of a stopped runner, the server compares the image ID of the container with the local image ID of `docker.runner_image`. If they differ, it creates the container again with the same volumes and token. A running runner is not replaced. An admin can use `POST /workspaces/{ws}/recreate`. `perry-server --config <file> cleanup-orphans [--apply]` removes containers and volumes with the `perry.workspace` label and no workspace row."
- Design 6: add this text: "`auth.ca_file` is a PEM bundle with extra CA certificates for the OIDC provider. The server trusts the system roots and this file. A browser page load without a session (`GET` or `HEAD` with `Accept: text/html`) goes to `/api/v1/auth/login?client=web&redirect=<path>`; other clients get the JSON 401."
- Rebuild the guards of running sessions after a reconnect (the runner sends no state again). Possible fix: ask the runner for the state of each tracked session on `Connected`.
- Make the guard cap (six hours) a `[docker]` setting if users need it.
- A periodic check or an admin API for image drift of running runners (today: only a warning in the log).
- Backlog entry "a login page in place of the JSON 401 on the authorize route (WI-019)" is done by the redirect.
