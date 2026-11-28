# WI-010: Server REST API and client WebSocket

- Status: done
- Wave: 2
- Depends on: WI-002, WI-009
- Path: `crates/perry-server`
- Branch: `ssttevee/server-rest-websocket`

## Goal

Serve the REST API and the client WebSocket (design section 14) with dev auth (design 6.3).

## Scope

- axum router for all REST paths, mapped to `perry-protocol` types, with role checks.
- A `RunnerClient` trait for session and git actions. A fake implementation for tests. WI-012 and WI-013 supply the real one.
- WebSocket hub: topic subscriptions, fan-out of runner events, `ui_request` and `ui_resolved`, resync requests.
- Config file (TOML) and CLI (`perry-server --config <path>`).
- `/version` endpoint.

## Notes from earlier items

- WI-002: `ServerMsg` has `#[allow(clippy::large_enum_variant)]`. Box `Session` in `ServerMsg` if it helps.
- WI-002: use the error body, list shape and cursor from the `perry-protocol` README.
- Server module seams: `api` (WI-010), `auth` (WI-011), `docker` (WI-013), `db` (WI-009). `config.rs` and `identity.rs` are shared; change them only in small, additive steps. The auth layer puts `identity::AuthenticatedUser` into the request extensions, and the API handlers read it.
- WI-009: `workspaces.owner_id` is the creator. The current owners are the members with role `owner`. The last owner cannot leave, be demoted or be deleted.
- WI-009: use `Db::member_role` and `Db::can` for the role checks in design section 7.
- WI-012: the runner client is `perry_runner::client` (cargo feature `client`). It is in progress. Code against your own `RunnerClient` trait and a fake, so you do not wait for it.

## Acceptance criteria

- Integration tests with dev auth and the fake runner: create a workspace, add a member, create a project and a session, send a prompt, receive events over the WebSocket, answer a UI request, role denials.

## Log

### What I did

- Added `crates/perry-server/src/api/`. `api::router(state)` gives all `/api/v1` routes. It has no fallback, so it can merge with the auth router. The caller applies the auth layer. A handler returns 401 when `AuthenticatedUser` is missing. `/version` is public.
- Modules: `state` (`AppState`, access checks, publishing, runner event pump), `runner` (`RunnerClient` trait, `UnavailableRunner`), `fake` (`FakeRunner` for tests, public), `hub` (WebSocket hub), `ws`, handlers (`workspaces`, `projects`, `sessions`, `schedules`, `meta`), `mapping`, `error`, `extract`.
- REST: workspaces, members, projects, sessions (create, list, get, patch, delete, entries, prompt, abort, model, ui-response), schedules (CRUD, runs list), `/version`, `GET /ws`.
- `main.rs`: `perry-server --config <path>`. It reads the TOML config and the secrets key file (64 hex characters or 32 raw bytes), opens and migrates `data_dir/perry.db` and serves. It uses `UnavailableRunner` and has no auth layer, so the orchestrator must wire both.
- `config.rs`: added `[api]` (`ws_queue`, `ws_resync_buffer`).
- `db`: added `unarchive_workspace` and `unarchive_project` (small, additive).
- Tests: 21 integration tests (`tests/api.rs`, in-memory database, fake runner, real 127.0.0.1 WebSocket, test-only auth layer) and 6 hub unit tests. The acceptance flow is in `acceptance_flow_with_websocket`.

### Plan review (codex gpt-6.1-terra) and decisions

- Accepted: one `AppState`; `Db::can` for all checks; 404 for a stranger and 403 for a member with a low role; load the child (project, session, schedule) first and check its own workspace; the hub records the workspace of each subscription and checks it at delivery; per-user `workspace_updated` with `my_role`; never retry an RPC that timed out; no database transaction across a runner call; replay and live events ordered by a per-session buffer during resync.
- Accepted with changes: slow clients. The queue is an unbounded channel with a counter. A live message at the limit removes the connection. The limit for replay is the larger `ws_resync_buffer`.
- Scope: schedules CRUD and runs list are in (validated with `perry-scheduler`, `next_run_at` set). `POST /schedules/{id}/run` returns 501 (WI-016). Config and secrets paths are not here (WI-018). Auth and `/me` are WI-011.
- Role for workspace settings (rename, image): owner level (`ManageMembers`). Archive and delete: `DeleteWorkspace`.
- `PATCH {archived:true}` archives. `DELETE` is a hard delete (all rows). The `WorkspaceHooks.deleted` hook runs first and a failure keeps the workspace.
- Orchestrator request: `WorkspaceHooks` trait (`created`, `archived`, `restored`, `deleted`) with `NoopHooks` as default. Use `AppState::with_hooks`. Wire `WorkspaceRuntime` there: start on `created` and `restored`, stop on `archived`, remove on `deleted`.
- Gaps handled by assumption: the `get_entries` pi command (`since` cursor; answer `{success, data: {entries, cursor}}`); `runner_state` values other than `starting`, `running`, `error` show as `stopped`; a missing `default_branch` shows as `main`.
- No protocol change.

### Code review (codex gpt-6.1-terra) and result

- Fixed: a resync in flight kept delivering after a member was removed. `revoke` and `drop_workspace` now cancel it, and `finish_resync` sends nothing for a cancelled resync.
- Fixed: repeated resyncs bypassed the queue limit. Replay now counts against the limit (`ws_resync_buffer`).
- Fixed: two concurrent resyncs of one session could break the order. The second gets the error `resync_in_progress`.
- Fixed: archive removed the worktree after a failed stop. Archive now fails when the stop times out or is rejected. It goes on when the runner is not available (the worktree removal fails too and the row stays open) or when the runner reports `unknown_session` or `not_running`.
- Fixed: a database error after pi accepted a prompt failed the request and invited a double send. The audit failure is now logged and the request succeeds.
- Fixed: a database error after `start_session` left pi running. The server now stops pi and rolls back the session and the worktree.
- Declined: project creation leaves a checkout when the database insert fails. The runner protocol has no "remove path" git operation. See the follow-ups.
- Declined: config and secrets paths and run-now. They belong to WI-018 and WI-016.
- Not tested: database failure after a successful runner call. The `Db` type has no fault injection.
- No second review: the fixes were small.

### Not done

- No pagination (session list is limited to 500).
- No usage (`cost_usd`, tokens) update from runner events.
- The first prompt of `POST /projects/{p}/sessions` can fail silently (logged only). The session exists and the client can send the prompt again.
- No JSON fallback for unknown paths. The default axum 404 and 405 have an empty body.

## Follow-ups

- Orchestrator: wire the auth layer and the real runner client in `main.rs`. Merge the auth router and `api::router` without a second `/me` or `/version`. Wire `WorkspaceRuntime` into `WorkspaceHooks`.
- Orchestrator: add a JSON fallback for unknown paths when the routers are merged.
- WI-012: the real `RunnerClient` must send `resync` events only through `resync()`, never as live events. It must answer `get_entries` as described above, and emit `UiRequest` for each new request. The runner should also send `session_state` when a UI request ends, so the server clears the pending request.
- WI-012 or protocol: add a git operation to remove a path (clean up a checkout after a failed project insert). Add a way to report which UI requests are still open after a server restart. The server keeps pending UI requests in memory only.
- WI-016: `POST /schedules/{id}/run` returns 501. Use `perry_scheduler` for the next run time.
- WI-018: config files and secrets paths (design section 14).
- Design: define `runner_state` values, the `get_entries` command and cursor, and whether `DELETE /workspaces/{ws}` is a hard delete (it is now).
- A background cleanup for worktrees that stay open after a failed archive, and for sessions that stay `running` after a runner restart.
