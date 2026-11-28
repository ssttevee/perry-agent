# WI-025: Server fixes for home-lab deployment

- Status: in-progress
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

## Follow-ups
