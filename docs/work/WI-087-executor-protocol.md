# WI-087: Protocol for executors and remote commands

- Status: done
- Wave: 23
- Depends on: —
- Path: `crates/perry-protocol`, a new empty `crates/perry-executor`, the root `Cargo.toml`
- Branch: `ssttevee/executor-protocol-types`

## Goal

Define all protocol types of iteration 6, so that the wave 24 items can work in parallel. See `docs/design-v6.md` section 6.

## Scope

- New module `perry_protocol::executor`: the executor messages (6.1), `ExecutorCapabilities`, `EXECUTOR_PROTOCOL_VERSION = 1`, the chunk size constant, the signing payload helper (what the executor signs: a fixed prefix plus the nonce).
- Runner protocol additions (6.2) and `PROTOCOL_VERSION` and `RUNNER_PROTOCOL_VERSION` raised to 6 (update `tests/wire.rs`, the README, `crates/perry-client-core/tests/common/mod.rs`, `ui/fixture/src/lib.rs` and other places that check the number).
- REST types (6.3): `ExecutorInfo`, enrollment request and response, the patch body, the `executor_status` client event, the optional `executor` in the terminal open body.
- `ExecutorInfo` and the label type are shared by the REST API and the runner protocol.
- A new crate `crates/perry-executor` (lib plus a bin that prints its version) in the root `Cargo.toml` members, with no logic yet.
- Serde round-trip tests for each new message, and the generated JSON Schema if the crate generates one for the other types.

## Acceptance criteria

- The protocol crate builds and its tests pass; `scripts/check-all.sh` passes.
- Every message of design section 6 exists with doc comments.

## Log

- Plan (codex design child): shared `ExecutorLabels` and `ExecutorInfo`; reuse the runner terminal shapes for executors; a sync-only `ExecStart` answered by `ExecExit`; a response `ExecAccepted` so that a request does not wait for the command; explicit rules for chunks, cancel, timeout and lost connections. I took all of it.
- Done: new module `perry_protocol::executor` with the two message enums, `ExecutorCapabilities`, `ExecutorInfo`, `ForcedFile`, the constants (`EXECUTOR_PROTOCOL_VERSION`, `CHUNK_SIZE`, limits, ping and offline times), `signing_payload`, chunk helpers and the label selector helpers (`parse_selector`, `selector_matches`). The module docs describe the full flows.
- Done: runner additions (6.2) in `runner.rs`, with the flows in the module docs. REST types in `rest.rs`, `ServerMsg::ExecutorStatus`, `ExecutorId` in `ids.rs`.
- Done: both protocol versions are 6 (`lib.rs`, `tests/wire.rs`, README, `perry-client-core` test helper, `ui/fixture`). New crate `crates/perry-executor` (lib and a bin that prints `perry-executor <version>`) in the root workspace.
- Done: round-trip tests for every new message in `tests/wire.rs`, and unit tests for the helpers.
- Decisions:
  - `ExecutorSync {id, session_id, executor_id}` is a server request that the runner answers with `ack` or `error`. The runner does the work with a sync-only `ExecStart` (no `command`) and a target `id:<uuid>`. The server opens the terminal after the `ack`.
  - `ExecExit.snapshot_applied` is the acknowledgement of a snapshot. The home runner uses only acknowledged snapshots as a bundle base.
  - `ExecStarted` is dropped. The response `ExecAccepted {executor}` replaces it. `ExecFailed` is for failures after the accept. I changed `docs/design-v6.md` section 6 to match.
  - Ids: the runner side `exec_id` is a runner text. The server side exec `id` is a `RequestId`. The server keeps the map.
  - `exec_output.seq` is a byte offset of one combined stdout and stderr stream.
  - `ExecutorInfo` has `labels` (all, for selectors) and `user_labels` (what PATCH sets). The reported keys `os`, `arch`, `docker`, `hostname` are reserved. `workspaces: null` means all workspaces.
  - Terminals: `Terminal` got `executor_id` and `executor_name`, `CreateTerminalRequest` got `executor`, and `TerminalExitReason::ExecutorLost` is new. `terminal_open` on an executor has `workspace_id` and no `cwd`.
  - Signing payload: `"perry-executor-hello-v1\0"`, then `u32` big endian length and the nonce bytes, then the same for the id text. No new dependency.
- Compile fixes outside the protocol crate (no logic): a no-op arm for the new `RunnerToServer` and `ServerMsg` variants and new fields in `perry-runner` and `perry-client-core`, each with a TODO for WI-090 or WI-091.
- Not done: no server, runner, executor or UI logic. No JSON Schema (the crate does not generate one for these types).

## Follow-ups

- WI-088: the server handles `ExecutorSync` timeouts, the 409 `executor_offline` of the terminal call, and sends `executor_status`. The server has to match `Terminal` and `TerminalExitReason::ExecutorLost` in its tests and code.
- WI-091: a rename or label change sends no client event. Add `executor_updated` if the UI needs it.
