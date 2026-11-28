# WI-010: Server REST API and client WebSocket

- Status: in-progress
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

## Follow-ups
