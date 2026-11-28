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

## Follow-ups
