# WI-010: Server REST API and client WebSocket

- Status: todo
- Wave: 2
- Depends on: WI-002, WI-009
- Path: `crates/perry-server`
- Branch: –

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

## Acceptance criteria

- Integration tests with dev auth and the fake runner: create a workspace, add a member, create a project and a session, send a prompt, receive events over the WebSocket, answer a UI request, role denials.

## Log

## Follow-ups
