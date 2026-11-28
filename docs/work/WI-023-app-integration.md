# WI-023: App integration of proxy, scheduler and config push

- Status: in-progress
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

## Follow-ups
