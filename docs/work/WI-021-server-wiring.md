# WI-021: Server wiring

- Status: in-progress
- Wave: 3
- Depends on: WI-010, WI-011, WI-012, WI-013
- Path: `crates/perry-server` (`main.rs`, a new `app` module)
- Branch: ssttevee/server-wiring

## Goal

Join the server parts into one working `perry-server` binary.

## Scope

- Build the app in a testable function (for example `app::build(config) -> Router` plus a background task set), and keep `main.rs` small.
- Wire the auth layer from WI-011 (`AuthService`, `auth::authenticate`, `auth::router`) around the API router from WI-010. Put `/ws` behind the auth layer. Do not define `/me` twice. Add a JSON 404 fallback.
- Implement the WI-010 `RunnerClient` trait with the real runner client from WI-012 (`perry_runner::client`). Get the runner URL and token from `WorkspaceRuntime::runner_endpoint` (WI-013). Start the runner with `ensure_running` before the first call. Reconnect when the runner restarts.
- Implement `WorkspaceHooks` with `WorkspaceRuntime`: `created` and `restored` start, `archived` stops, `deleted` removes.
- Call `WorkspaceRuntime::startup()` once at server start.
- Feed runner events into the WebSocket hub, and update the `sessions` index (status, pi session file, last activity).
- Dev mode: `auth.mode = "dev"` works without OIDC.

## Notes from earlier items

- WI-011: the exact wiring is in the Log of `WI-011-oidc-auth.md`. `AuthService::new` is async and calls OIDC discovery.
- WI-010: `GET /entries` expects the pi answer `{success, data: {entries, cursor}}` from `get_entries`. Check this against WI-012 and pi 1.7.0.
- WI-010: a failed first prompt in session create is only logged. Return the error state on the session.
- WI-010: pending UI requests are in memory. Ask the runner for open UI requests after a reconnect, if the runner protocol allows it.
- Parallel items: WI-016 owns `src/scheduler/` and the schedule handlers. WI-018 owns the config and secrets handlers and the layer push. WI-021 owns `main.rs`, `src/app/` and the real `RunnerClient` adapter. A new `RunnerClient` trait method must have a default body that returns `RunnerError::Unavailable`, so that the parallel branches still build after the merge. The orchestrator connects the parts after the merges.
- WI-012: the real client is `perry_runner::client::RunnerClient` (feature `client`). Handle its errors `Gap`, `SessionUnknown` and `Disconnected` ("outcome unknown").
- WI-012: the runner has no `remove_session` message. An archived session stays in runner memory until the runner restarts. Add the message if archive needs it (small, additive protocol change).
- WI-012: `session_started` has no `last_seq`. Add it if the event pump needs it.

## Acceptance criteria

- An integration test starts the full app in dev mode with an in-process runner (fake pi) in place of Docker, and runs: create workspace, create project, start session, prompt, receive events over `/ws`, archive.
- `perry-server --config` starts with a sample config in `docs/` and answers `/api/v1/version`.

## Log

### Plan review (codex gpt-6.1-terra) and decisions

- Accepted: `app::build(config, db, deps) -> App` with a `WorkspaceHost` trait as the test seam (`ensure_running`, `stop`, `remove`, `startup`, `record_activity`, `shutdown`). `RuntimeHost` wraps `WorkspaceRuntime` for production. Tests use a fake host that starts an in-process runner daemon.
- Accepted: the whole API router is behind `auth::authenticate`, `/ws` included. `/me` lives only in the auth router. `/version` stays public through a small `gate` middleware. A `json_errors` middleware gives 404 and 405 the JSON body.
- Accepted: one runner client for each workspace, created under a per-workspace lock. `ensure_running` runs before `start_session`, `rpc`, `git` and `write_layers`. A changed endpoint replaces the client. Errors: `Disconnected` and `Timeout` map to `RunnerError::Timeout` (outcome unknown, never retried), `NotConnected` and `Closed` to `Unavailable`, `Remote` to `Rejected`.
- Accepted with a change: the resync problem. The plan said to change `resync`. I added a new method `perry_runner::client::RunnerClient::replay`. It collects the replayed events by request ID in the connection task and returns them in the answer. It does not use the event channel and it does not move the tracked `seq`. The old `resync` stays as it was. Replays of an automatic resync (after a reconnect) are delivered as live events, in order.
- Accepted: `SessionUnknown` and `unknown_session` answers mark the session `stopped` in the index. The next prompt starts it again from the pi session file. At server start, `RunnerPool::restore` connects to the running runners, tracks the live-looking sessions, and marks the live-looking sessions of all other workspaces `stopped`.
- Accepted: `archived` and `deleted` hooks close the client first. `created` and `restored` start the runner in the background, so the request does not wait for an image pull.
- Declined for now: a `remove_session` protocol message and `last_seq` on `session_started`. The cost (protocol, daemon, client, tests) is larger than the gain. An archived session stays in runner memory until the runner restarts. After a server restart, the client resyncs a tracked session from `seq` 0 and the replay goes out as live events. Clients drop duplicates by `seq`. See the follow-ups.
- Declined: a runner epoch in session events (protocol change). See the follow-ups.

### What I did

- `crates/perry-server/src/app/`: `mod.rs` (`build`, `App`, `AppDeps`, `router`, `gate`, `json_errors`), `host.rs` (`WorkspaceHost`, `RuntimeHost`), `pool.rs` (`RunnerPool`, the real `api::RunnerClient`), `hooks.rs` (`RuntimeHooks`).
- `main.rs` is small: config, key, database, `AppDeps::docker`, `app::build`, listener. Shutdown on Ctrl-C or SIGTERM. Open WebSockets get 10 s to close. Then the app closes the runner connections. The runner containers keep running.
- Startup order in `build`: `AuthService::new`, `WorkspaceHost::startup` (reconcile and idle loop; a failure is logged and the server still starts), `RunnerPool`, `AppState::with_hooks` (starts the event pump), background `restore`.
- Event pump: one task for each runner client. Live events go to `RunnerClient::events()` and so to the existing `AppState` pump (hub, `sessions.status`). The pool writes `last_activity_at` at most once in 15 s for each session. It records activity for the idle timer on each event.
- `pi_session_id` and `pi_session_file` come from `start_session` (existing `sessions.rs` code).
- Notes of earlier items: a failed first prompt now sets the session status to `error` (it was only logged). `ensure_started` also starts a session in the `error` state, so a retry works. `get_entries` answer shape `{success, data: {entries, cursor}}` is now in the fake pi (`get_entries`), but it is not checked against a real pi 1.7.0 (no pi in this environment).
- Runner client: `replay` (see above), two tests in `tests/daemon.rs`. The fake pi has `get_entries`.
- `docs/perry-server.example.toml`: dev mode sample.
- Tests (`tests/app.rs`, 5 tests): auth layer and JSON errors on all route families (also the WebSocket upgrade), the full flow (workspace, project with real `git init`, session, prompt, ordered events over `/ws`, entries, resync, archive, workspace archive and delete hooks), runner restart (session becomes `stopped`, a prompt starts it again), host down (503 `runner_unavailable`, server starts), and start with a stale index.

### Changes outside the owned area

- `api/state.rs`: `ApiConfig.ws_root` (default `/ws`) and `StateInner.ws_root`. `api/projects.rs` and `api/sessions.rs` build project and worktree paths from it. Reason: the integration test cannot create `/ws` on the host. In production the value is `/ws`.
- `api/sessions.rs`: error state for a failed first prompt, `ensure_started` for `error`.
- `perry-runner`: `client::RunnerClient::replay`, `Replayed`. Fake pi: `get_entries`.
- `crates/perry-server/Cargo.toml`: dependency on `perry-runner` (feature `client`). `Cargo.lock` changed.
- `tests/api.rs`: one struct initializer got `..ApiConfig::default()`.

## Follow-ups
