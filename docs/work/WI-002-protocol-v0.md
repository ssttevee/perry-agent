# WI-002: Protocol types v0

- Status: done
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

Plan review (codex gpt-6.1-terra). Decisions:

- Modules: `ids`, `model`, `rest`, `client_ws`, `runner`, `patch`. `lib.rs` re-exports `ids` and `model`.
- IDs are `Copy` newtypes over `Uuid`. They serialize as hyphenated strings. Parsing checks version 7 and the RFC 4122 variant. ID generation is behind the `generate` feature, so the default build has no random source and compiles for wasm.
- Dependencies: `serde` 1.0, `serde_json` 1.0, `thiserror` 2.0, `uuid` 1.18 (`serde`, `std`; `v7` only with `generate`).
- Times are RFC 3339 `String` (`Timestamp`). The crate has no `chrono` or `time` dependency.
- Runner requests have a numeric `id` (`RequestId(u64)`) in the message body. The response echoes it. The design left the reply of each request open. The README has a response map.
- PATCH: `Option<Option<T>>` with the `patch` helper, only for the nullable schedule fields. Other PATCH fields use `Option<T>`.
- Entity types are the public view. They have no token hash and no secret value.
- Pi commands, events and UI requests stay `serde_json::Value`.

What I did:

- Added all types, 18 wire tests with JSON fixtures (every variant of the four message enums) and a README with example JSON.
- `Cargo.lock` changed because of the new dependencies. It is outside the item `Path`, but the build needs it.
- Checks: `cargo fmt --check`, `cargo clippy -p perry-protocol --all-targets -- -D warnings` (also with `--features generate`), `cargo test -p perry-protocol` and `cargo build -p perry-protocol --target wasm32-unknown-unknown` all pass.

Code review (codex gpt-6.1-terra), 3 findings:

1. Replayed events had no link to their `resync` request. Fixed: `RunnerToServer::SessionEvent` has an optional `replay_of`.
2. The ID check did not test the UUID variant. Fixed, with a test.
3. `hello` and `hello_ack` have no `id`. Declined. The handshake is the only exception. The module docs and the README say so.

I did not add a second review. The fixes were small.

Not done:

- I did not update the work item index. The orchestrator does that.
- I added `ServerMsg::ResyncResult` and `ServerMsg::Error`. The design does not list them.

## Follow-ups

- Design update (section 14): add `resync_result` and `error` to the client messages. Add `ack`, `session_started`, `rpc_result`, `resync_result`, `replay_of` and the `git` op shapes to the runner protocol. Add the response map from the crate README.
- Design update: define the REST error body (`{code, message}`), the list shape (`{items}`), and the `entries` cursor (opaque string). The crate uses these now.
- Design update: the image encoding in prompts is base64 data with `mime_type`. Confirm that this matches the pi RPC.
- Design update: define the auth login and callback query types and the token exchange (`code`, optional `name`) with the OIDC work (WI-011).
- Design update: define a `RunnerState` list (`stopped`, `starting`, `running`, `error`) and the `outcome` values of a schedule run. `outcome` is free text for now.
- Schedule `worktree_mode` (`fresh_worktree`, `fixed_branch`, `checkout`) and session `mode` (`checkout`, `worktree`) are separate enums. Describe how the scheduler maps one to the other (WI-016).
- `GET /workspaces/{ws}/secrets` (list names) is not in the design. `SecretInfo` is ready if the server adds it.
- WI-010 may want a `Box` for `Session` in `ServerMsg`. The enum has `#[allow(clippy::large_enum_variant)]` for now.
