# WI-021: Server wiring

- Status: done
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
- WI-019 merged after this item started. The orchestrator wires the proxy after the merge: `ProxyService::new(ProxyDeps{..})`, `authorize_router()` behind the auth layer, `proxy::dispatch` as the outermost layer, and `into_make_service_with_connect_info::<SocketAddr>()`. See the WI-019 Log.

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

### Hook for the orchestrator (WI-018 layer push, `sync_config`)

- The "runner connected" place is `app::RunnerConnectHook` (`src/app/pool.rs`). Set it in `AppDeps::on_runner_connected`. The hook gets the `WorkspaceId` and the pool as `Arc<dyn api::RunnerClient>`. Put the call `layers::push_workspace(&db, runner, workspace_id)` in it.
- First connect of a client: the pool awaits the hook inside the request that makes the client, before that request goes on. A parallel request of the same workspace can run before the hook ends (no per-workspace gate yet). Reconnect (a later `Connected` event): the pool runs the hook in a new task. The sessions of a reconnect are resynced by the client at the same time.
- The branch has no `sync_config` in the `RunnerClient` trait (it is on main). After the merge, add `write_layers` and `sync_config` forwarding to `RunnerPool` (`impl RunnerClient`): use `self.client(ws)` and map the error with `map_err`, like `write_layers`.
- Tests: the hook runs once at the first connect (`the_connect_hook_runs_once_at_the_first_connect`). The reconnect branch has no test: the fake host cannot close an open connection (`Daemon::serve` keeps its connection tasks when the accept loop stops).

### Code review (codex gpt-6.1-terra) and result

- Fixed: sessions that `restore` tracked did not resync on an open connection, so a quiet session that the runner forgot stayed `idle`. `restore` now calls `replay(session, u64::MAX)`. The runner answers with a gap and its newest `seq` (the client then tracks from there, so no old event goes out), or with `unknown_session` (the session becomes `stopped`). Test added.
- Fixed: a failed host startup (for example Docker is down) made the pool think that no runner runs, and it marked live sessions `stopped`. A failed startup now leaves the index alone (`restore` does not run). Test added.
- Fixed: the archive and delete hooks closed the client before they stopped the runner. They now stop or remove the runner first and close the client after it. A racing request then fails in `ensure_running` (the workspace is archived) or finds its client closed.
- Fixed: `restore` could overwrite newer state. It now marks a session `stopped` only when the row is still as `restore` read it (status and last activity).
- Added tests: restore with a running runner that forgot a session, reconcile failure, shutdown with an open WebSocket.
- Declined: an explicit "gap" message to subscribers when the pool sees `Gap`. The client WebSocket protocol has no such message. Subscribers find a gap with the `seq` jump or with a resync answer. See the follow-ups.
- Declined: barrier tests for the archive race, a test for reconnect replay during live traffic and a test for a failed first prompt. The race now rests on the order of operations. The first two are covered by the `daemon` and `client` tests of WI-012 only at the client level. The error state of a failed first prompt has no test.
- No second review: the fixes were small.

### Not done

- No live test with a real pi (`get_entries` shape is not checked against pi 1.7.0).
- No test of the real Docker path through `perry-server --config` (needs Docker and the server on `perry-net`, see WI-020).
- Tokens: no timer for `Db::delete_expired_api_tokens` (WI-011 follow-up).
- Pending UI requests after a server restart: the runner sends its open dialogs at each new connection, and the hub adds them. This is not tested through the app.

## Follow-ups

- Protocol: `remove_session` (or a `forget` flag on `stop_session`). Now an archived session stays in runner memory until the runner restarts.
- Protocol: `last_seq` on `session_started`, so a resumed session starts at the right `seq` without a resync from 0.
- Protocol: a runner epoch in session events. After a runner restart the `seq` numbers start at 1 again. A client that holds a higher `seq` drops the new events. The pool marks the session `stopped`, but the client WebSocket has no signal for the reset.
- Protocol: a "gap" message on the client WebSocket for the case that the pool sees `Gap` and no later event shows the jump.
- Idle stop of a runner container by the runtime (`idle_timeout_secs`) is not seen by the pool. The client keeps reconnecting with a capped backoff, and the sessions stay `idle` in the index until the next start or an `unknown_session` answer. Let `WorkspaceRuntime::stop_idle` call a callback, so the pool can evict the client and mark sessions `stopped`. Running sessions do not hold an `ActivityGuard`: the pool records activity on each event only.
- The start of a runner in the `created` hook runs in the background. No `workspace_updated` message follows when the runner is up. Publish it (the hook has no access to the hub).
- `deleted` hook: a request can still start the runner between `remove` and the row delete. Check the `removing` state in `ensure_running`.
- Serve the web app files from the server (WI-017) and the port proxy (WI-019): they merge into `app::router`.
- WI-020: the server must join `perry-net`. The sample config works without Docker (runner requests answer 503).
- Design: `api.ws_root` (default `/ws`) in the config section of section 14. The client WebSocket and `/version` rules: an anonymous request to an unknown path gets 401, not 404.
