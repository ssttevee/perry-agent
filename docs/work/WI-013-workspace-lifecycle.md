# WI-013: Workspace container lifecycle

- Status: done
- Wave: 2
- Depends on: WI-007, WI-009
- Path: `crates/perry-server` (module `docker`)
- Branch: `ssttevee/workspace-container-lifecycle`

## Goal

Create, start, stop and remove the runner container of each workspace with `bollard` (design section 8.1).

## Scope

- Create the `perry-net` network if it does not exist.
- Create the container with the runner image, `--privileged`, the two named volumes, the network alias `perry-ws-<id>`, and a random runner token in env.
- Start on workspace create and on server start (for workspaces that should run). Stop after a configurable idle time (default off). Remove with volumes on workspace delete.
- Update the `runner_state` column. Health check through the runner `/healthz` or the WebSocket hello.

## Notes from earlier items

- WI-007: set the container stop timeout to 45 s or more. The runner entrypoint needs up to 40 s (`PERRY_STOP_TIMEOUT`) for a clean shutdown.
- WI-007: the image tag for local builds is `perry-runner:dev`. Make the image name a server config value.
- Server module seams: `api` (WI-010), `auth` (WI-011), `docker` (WI-013), `db` (WI-009). `config.rs` and `identity.rs` are shared; change them only in small, additive steps. The auth layer puts `identity::AuthenticatedUser` into the request extensions, and the API handlers read it.
- WI-012 (runner daemon, in progress) gives the runner WebSocket and hello. Use a `RunnerHealth` trait for the health check, with a simple TCP connect as the first implementation.

## Acceptance criteria

- Unit tests with a mocked Docker trait.
- One `#[ignore]` test against the local Docker that creates and removes a workspace container.

## Log

### Plan review (Codex `gpt-6.1-terra`) and decisions

- Accepted: a `DockerApi` trait with own types (`async-trait`, `Arc<dyn DockerApi>`), a `bollard` 0.21 implementation, a keyed lock for each workspace (all operations of one workspace run one at a time), a `RunnerEndpoint` whose `Debug` hides the token, labels on all containers and volumes, a stop timeout check (at least 45 s), reconcile that only reports orphans, and reconcile that makes no change when Docker is not reachable.
- Token storage: an encrypted workspace secret (`perry.runner_token`, scope `workspace`) through the db secrets repository. Reason: it reuses the AEAD and the delete triggers, and it needs no migration. The server writes the token before it creates the container, so a crash cannot lose it. The name is reserved: WI-018 must hide it from the user secrets API.
- Declined: a new `runner_desired_state` column and migration. The existing `runner_state` text holds both the intent and the observed state. `starting`, `running` and `error` mean "should run" (reconcile starts them). `stopping`, `stopped` and `removing` mean "do not start". `none` means "never started". This needs no db change, and WI-010 does not need to change anything.
- Declined: a typed state enum in the db layer. `RunnerState` lives in `docker`. Only the runtime writes `runner_state`.
- Idle stop: `idle_timeout_secs` (default off), `record_activity`, `activity_guard` and `stop_idle`. The check runs again under the workspace lock before it stops. The timer starts at the first check after a server restart.
- Declined: a `RunnerHealth` WebSocket hello now. WI-012 can add one. `TcpHealth` is the first one.

### Done

- Module `docker` in `perry-server`: `DockerApi` trait, `BollardDocker` (bollard 0.21), `RunnerHealth` and `TcpHealth`, and `WorkspaceRuntime`.
- Service API for WI-010: `ensure_running(id) -> RunnerEndpoint {url, token}`, `stop`, `remove`, `runner_endpoint`, `reconcile`, `startup`, `stop_idle`, `spawn_idle_loop`, `record_activity` and `activity_guard`. `RunnerEndpoint` hides the token in `Debug`.
- Container: name and alias `perry-ws-<id>`, `--privileged`, binds `perry-ws-<id>-data:/ws` and `perry-ws-<id>-docker:/var/lib/docker`, stop timeout 45 s (the runtime rejects less), labels `perry.managed`, `perry.workspace`, `perry.kind`. The network is created if missing.
- Env for the runner: `PERRY_RUNNER_TOKEN`, `PERRY_RUNNER_LISTEN=0.0.0.0:7070`, `PERRY_WORKSPACE_ID`. WI-012 must read these names (or tell us the names it uses).
- `DockerConfig` has new fields: `runner_port`, `health_timeout_secs`, `health_interval_ms`, `idle_timeout_secs` (default off).
- Small change outside `docker`: the doc comment of `Workspace.runner_state` in `db/models.rs`. `Cargo.lock` changed (new dependencies: `async-trait`, `bollard`, `tracing`; tokio features `sync`, `time`, `net`).
- Tests: 45 unit tests with a fake Docker and a fake health check (spec, token, concurrency, reconcile cases, idle, errors, foreign resources). One `#[ignore]` live test (`docker::live_tests`).
- Result: `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings` and `cargo test -p perry-server` pass (65 passed, 1 ignored). The live test passes on Docker Desktop 29.8.2 with `perry-runner:dev` (stub mode). It left no container, volume or network.

### Code review (Codex `gpt-6.1-terra`) and result

- Fixed: a volume with a foreign owner could be mounted and deleted. The runtime now checks the labels before it uses or removes a volume (`Conflict` error).
- Fixed: a failed stop wrote `error`, and reconcile starts `error` workspaces. A failed stop now leaves `stopping`, and reconcile stops again.
- Fixed: reconcile did not finish an interrupted removal. It now does (`ReconcileReport.removed`).
- Fixed: HTTP 304 from Docker start or stop was an error. It is now success.
- Partly fixed: nothing called reconcile or the idle loop. Added `startup()`. The call itself belongs to WI-010 (`main.rs`), see the follow-ups.
- Declined: an activity guard that takes the workspace lock. The guard is not async. The doc says to call `ensure_running` before a guard. A race with an idle stop then ends in a restart, never in a lost client.
- No second review (the fixes were small and have tests).

### Not done

- The WebSocket hello health check (WI-012).
- Image change detection. A running container keeps its old image. The runtime logs a warning. Remove the container to change it.
- Orphan cleanup (reported only).
- A test for HTTP 304 against real Docker. The mapping has no unit test.
- amd64 and native Linux.

## Follow-ups
- WI-010: call `WorkspaceRuntime::startup()` once at server start. Call `ensure_running` after a workspace is created and before each runner request. Call `remove` before or after `delete_workspace`. Archive: call `stop`.
- WI-010 and deployment: the server must join the Docker network `perry-net` (or run in Docker on it). From a host process, the alias `perry-ws-<id>` does not resolve (Docker Desktop). The e2e stack (WI-020) must handle this.
- WI-012: read `PERRY_RUNNER_TOKEN`, `PERRY_RUNNER_LISTEN` and `PERRY_WORKSPACE_ID`. Remove `PERRY_RUNNER_STUB=1` from the image. Add a `RunnerHealth` that waits for the WebSocket hello.
- WI-018: the secret name `perry.runner_token` is reserved. Hide it from the user secrets API.
- Add an explicit "recreate container" operation (keeps volumes). It fixes `TokenMissing`, `TokenMismatch` and a changed image.
- Design: add the `runner_state` values and the rule "starting, running and error mean should run" to `docs/design.md`.
