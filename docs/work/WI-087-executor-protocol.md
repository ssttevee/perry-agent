# WI-087: Protocol for executors and remote commands

- Status: in-progress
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
