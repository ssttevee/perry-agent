# WI-013: Workspace container lifecycle

- Status: in-progress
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

## Follow-ups
