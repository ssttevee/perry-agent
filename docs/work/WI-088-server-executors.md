# WI-088: Server: executor registry, enrollment, connection and relay

- Status: in-progress
- Wave: 24
- Depends on: 087
- Path: `crates/perry-server`
- Branch: `ssttevee/server-executor-relay`

## Goal

The server side of executors: registry, enrollment, the connection with a signature check, the relay of remote commands and terminals, and the admin API. See `docs/design-v6.md` sections 4.1 to 4.3, 5.2 and 6.

## Scope

- DB migration: the executor table and the enrollment token table.
- REST (6.3): list, create enrollment, enroll, patch, revoke, the workspace list. Instance admin checks.
- `/executor/connect` on the public listener, and the optional private listener (`executor.listen` config, `PERRY_EXECUTOR_LISTEN` env). Challenge, ed25519 signature check, online and offline state, ping and timeout, `last_seen_at`, `last_address`, `version`, the reported labels.
- Relay: `RunnerRequest::ListExecutors` and `ExecStart` from a home runner, the target choice (name or label selector, workspace access, online), the bundle chunks, output, exit, result chunks and cancel. A lost executor or a lost home runner ends the exec with an error on the other side.
- Terminals on an executor: the optional `executor` in the terminal open request. Sync a snapshot first through the home runner (a request to the home runner; if WI-090 does not have it, leave a clear TODO and a follow-up), then relay the terminal messages.
- `checkout_remove` to the executors that ran commands for a session when the session is archived or deleted (keep a list of (session, executor) pairs).
- `executor_status` client events.

## Acceptance criteria

- Integration tests with a fake executor (in-process WebSocket client) and a fake home runner: enrollment, a bad signature, a revoked executor, a relay of an exec with chunks and cancel, access checks, the label selector.
- `scripts/check-all.sh` passes.

## Log
