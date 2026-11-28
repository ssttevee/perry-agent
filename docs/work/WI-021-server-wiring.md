# WI-021: Server wiring

- Status: todo
- Wave: 3
- Depends on: WI-010, WI-011, WI-012, WI-013
- Path: `crates/perry-server` (`main.rs`, a new `app` module)
- Branch: –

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

## Follow-ups
