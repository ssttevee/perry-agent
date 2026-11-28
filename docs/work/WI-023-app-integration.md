# WI-023: App integration of proxy, scheduler and config push

- Status: done
- Wave: 4
- Depends on: WI-016, WI-018, WI-019, WI-021
- Path: `crates/perry-server` (`app`, `main.rs`, small API changes)
- Branch: ssttevee/server-app-integration

## Goal

Connect the parts that merged after WI-021 started, so that one `perry-server` binary runs all of them.

## Scope

- Port proxy (WI-019): `ProxyService::new(ProxyDeps{..})`, `authorize_router()` behind the auth layer, `proxy::dispatch` as the outermost layer, `into_make_service_with_connect_info::<SocketAddr>()`. See the WI-019 Log.
- Scheduler (WI-016): `scheduler::spawn(state.clone(), &config.scheduler)` at start, abort on shutdown.
- Config push (WI-018): the real runner adapter forwards `write_layers` and `sync_config`. Call `layers::push_workspace` each time a runner connects, before sessions start.
- Schedules: reject a schedule without a project in the API (design section 12, v1 decision).
- Add `[proxy]` and `[scheduler]` to `docs/perry-server.example.toml`.

## Notes from earlier items

- WI-021: the connect hook is `RunnerConnectHook`, set through `AppDeps::on_runner_connected`. A parallel request on a new connection can run before the hook ends. Make sessions wait for the first push, or accept and document it.
- WI-021: `RunnerPool` must forward `write_layers` and `sync_config` to `perry_runner::client::RunnerClient`.
- WI-021: the pool does not see an idle stop of the runtime. Its client keeps reconnecting, and sessions stay `idle` in the index. Fix this here if it is small.
- WI-021: a request can restart the runner between `remove` and the row delete in the `deleted` hook. Fix this here if it is small.

## Acceptance criteria

- The full-app test from WI-021 also checks: a config write reaches the in-process runner (`sync_config`), a due schedule starts a session, and a proxy host request reaches a fake upstream.

## Log

### Plan review (codex gpt-6.1-terra) and decisions

- Proxy: `AppDeps.proxy_resolver` (a `UpstreamResolver`). `AppDeps::docker` builds a `DockerResolver` from the same runtime as the host. `authorize_router` joins the router that has the auth gate. `proxy::dispatch` is the outermost layer, outside `json_errors`. `main.rs` serves with connect info.
- Scheduler: starts after the startup restore ends. `App::shutdown` asks it to stop between ticks and aborts it after 5 s. `enabled = false` starts nothing.
- Config push: `RunnerPool` forwards `write_layers` and `sync_config`. The app always runs a default hook (`layers::push_workspace`). An explicit hook from `AppDeps` runs after it.
- First push: a readiness gate for each connection generation. The runner client gets a small counter `generation()` (set before the state turns `Connected`), so a request knows which connection it uses even when the pump lags. The pump runs the hook in a spawned task for each `Connected` event, and then marks that generation ready. A request waits (30 s limit) until a generation at least as new as its own is ready. The hook gets an adapter that is bound to the raw client, so it cannot wait for its own gate. I chose to open the gate after a failed push too: a push that always fails (for example a bad secret) must not block all sessions. The header `x-perry-sync` already tells the user.
- Idle stop: `WorkspaceHost::set_stop_listener`. `RuntimeHost` runs its own idle loop and calls the listener with the stopped ids. The pool evicts the client only when it is not connected (a racing start keeps its new connection), and publishes `stopped` states. No change of `WorkspaceRuntime` locks. Running sessions still hold no `ActivityGuard` (follow-up).
- Delete race: a per-workspace lifecycle `RwLock` in the pool. A request holds the read side from before `ensure_running` until it has the client. The `deleted` hook takes the write side, sets a deleted flag, and removes the runner. A failed removal clears the flag.
- Schedules: create needs a project. PATCH rejects `project_id: null`.
- Declined from the review: a task-local bypass (replaced by the adapter), unready gate after a failed push (see above), a lifecycle lock shared with `WorkspaceRuntime` (too large for this item).

### What I did

- `app/mod.rs`: `build` makes the `ProxyService` (needs `AppDeps.proxy_resolver` when `proxy.base_domain` is set), the default config push hook, and the scheduler. `router(state, auth, proxy)` puts the grant route inside the auth gate and `proxy::dispatch` outside `json_errors`. `main.rs` serves with connect info. `App::shutdown` stops the scheduler first (5 s grace, then abort).
- `app/pool.rs`: `write_layers` and `sync_config` forwarding. `sync_config` uses an existing connection only, so a config write never starts a runner (the answer is `Unavailable`, and the header is `pending`). Connect hook gate (see decisions). `PushLayersHook` and `ChainHook`. Lifecycle lock for delete. `runner_stopped` for idle stops. `start_runner` and `allow_starts`. Stopped sessions now also send a `SessionState` event, so clients see them.
- `app/host.rs`: `WorkspaceHost::set_stop_listener`. `RuntimeHost` runs its own idle loop and calls the listener.
- `scheduler`: `start` (waits for the restore), `SchedulerHandle::stop`, `Scheduler::run_until`.
- `api`: a schedule needs a project (create and PATCH). New `WorkspaceHooks::delete_failed`. Design section 12 says it.
- Small changes outside the owned area: `perry-runner` `client::RunnerClient::generation()`. `docker/runtime.rs`: `idle_check_interval`.
- `docs/perry-server.example.toml`: `[proxy]` and `[scheduler]`.
- Tests (`tests/app.rs`, 4 new): config push at first connect and by `sync_config`, a due schedule starts a session, a proxy host request reaches a fake upstream (full sign-in flow, grant route needs auth); push before requests after a reconnect (a TCP forwarder cuts the connection); idle stop marks sessions stopped; a turned-off scheduler. `tests/api.rs` has the project rule.
- Checks: `cargo fmt --check`, `cargo clippy --workspace --all-targets --all-features -- -D warnings` and `cargo test --workspace --all-features` pass. The real binary with the example config (dev mode) answers `/api/v1/version` (200) and `/api/v1/me` (200 with the dev header, 401 without), and stops on SIGTERM.

### Code review (codex gpt-6.1-terra) and result

- High, fixed: the pump read `generation()` when it handled a queued `Connected` event, so a late event could open the gate of a newer connection. The pump now counts its own events (one event for each connection). A request also checks that the generation did not change while it waited.
- High, fixed: the `created` and `restored` background starts did not use the lifecycle lock, so they could undo a delete. They now call `RunnerPool::start_runner`.
- Medium, fixed: a failed row delete left the deleted flag set. The handler calls the new hook `delete_failed`, and the pool clears the flag.
- Medium, fixed: an idle stop could mark the sessions of a new start as `stopped`. `runner_stopped` now reads the live sessions under the slot lock and marks only those, and only if they did not change.
- No second review: the fixes were small. They have no new direct tests (see the gaps below).

### Not done and test gaps

- No test for the delete race, for the lifecycle lock, for `delete_failed`, for the hook that hangs (30 s limit) and for a stale hook. The race fixes rest on the order of operations.
- No live Docker test, and no test of the `[proxy]` config through the real binary (needs a Docker network, see WI-020).
- The gate opens after a failed push. Sessions then start with an old config. The header `x-perry-sync` is the only signal.
- Running sessions hold no `ActivityGuard`, so the idle timer can stop a runner with a quiet long tool run.

## Follow-ups

- Runtime: add the `ActivityGuard` for a running session (the idle timer can stop a runner that runs a quiet long tool call). The pool knows the session states.
- Runtime: share one lifecycle lock between `WorkspaceRuntime` and the pool. Then idle stop and eviction need no `runner_stopped` check, and a delete needs no second lock.
- Push: a retry timer for a workspace with a failed connect push, and a stored pending flag (WI-018 follow-up). Now a failed push is only logged.
- Proxy: the grant route returns a JSON 401 for a browser with no session (WI-019 follow-up). Needs a login redirect.
- Pool tests: a barrier test for the delete race and for `runner_stopped` with a racing start.
- Docs: design section 14 should list `GET /proxy/authorize` and the `x-perry-sync` header. Section 8.3 should link `[proxy]` in the example config.
