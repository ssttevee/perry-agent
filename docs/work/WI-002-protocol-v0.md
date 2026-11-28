# WI-002: Protocol types v0

- Status: in-progress
- Wave: 1
- Depends on: WI-001
- Path: `crates/perry-protocol`
- Branch: `ssttevee/protocol-types-v0`

## Goal

Define the shared serde types for the REST API, the client WebSocket and the runner protocol (design sections 5, 9, 14).

## Scope

- ID newtypes (`WorkspaceId`, `ProjectId`, `SessionId`, `UserId`, `ScheduleId`, ...) as UUID v7 strings with serde.
- REST request and response types for all paths in design section 14.
- Enums: `Role`, `SessionStatus`, `SessionTrigger`, `SessionMode` (`checkout`, `worktree`), `PromptBehavior`, `WorktreeMode`, `OverlapPolicy`, `CatchUpPolicy`.
- Client WebSocket messages (`ClientMsg`, `ServerMsg`) with `#[serde(tag = "type", rename_all = "snake_case")]`.
- Runner protocol messages (`ServerToRunner`, `RunnerToServer`) with request `id` correlation.
- The pi event payload is `serde_json::Value` (design 9.2). Do not depend on `pi-codes` here.
- Constants: `PROTOCOL_VERSION`, `RUNNER_PROTOCOL_VERSION`.
- The crate must compile for `wasm32-unknown-unknown` (no tokio, no std-only I/O).

## Out of scope

- HTTP clients and servers.

## Acceptance criteria

- Round-trip serde tests for each message enum, with JSON fixtures that show the wire format.
- `cargo build -p perry-protocol --target wasm32-unknown-unknown` passes.
- A short `README.md` in the crate shows example JSON for the main messages.

## Log

## Follow-ups
