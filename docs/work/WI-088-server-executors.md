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

- Plan (codex design child): storage first, then REST and enrollment, then the connection, then an in-memory hub for the relay, then terminals and clean-up. A small additive change in the runner client (events for bundle chunks and cancel, a raw send, an `executor_sync` request). Early-chunk handling through a pending record. I took all of it.
- Done: migration `0015_executors.sql` (executors, enrollment tokens as SHA-256 hashes, `executor_checkouts` pairs) and `db/executors.rs`. A token is claimed with one `UPDATE ... RETURNING`, so two parallel uses cannot both win. A revoked executor keeps its row and frees its name.
- Done: REST in `api/executors.rs`: `GET/POST /executors...`, `PATCH` and `DELETE /executors/{id}` (both return the `ExecutorInfo`), `GET /workspaces/{ws}/executors`. Admin checks use `AuthenticatedUser.is_admin`. Names cannot have `=`, `,` or an `id:` prefix (these would make a selector or an id target). User labels cannot use the reported keys.
- Done: `/executor/connect` (`api/executor_conn.rs`). It does not need a session. Each failed handshake closes with the same reason `authentication failed` (a wrong protocol version has its own reason). The public router mounts it outside the auth layer. `POST /api/v1/executors/enroll` passes the auth gate in `app/mod.rs`. The private listener: `[executor] listen` in the config and the env `PERRY_EXECUTOR_LISTEN` (the env wins). It serves only the connect path. Ping every 20 s, offline after 60 s without a message.
- Done: the relay (`api/executor_hub.rs`). One `std::sync::Mutex`, only non-blocking sends under it. The pool calls new hooks of `RunnerRequestHandler` in frame order (`request_begin`, `exec_chunk`, `exec_cancel`, `exec_responded`, `runner_disconnected`), so a bundle chunk always finds its pending record even when the handler task runs later. Output waits in an outbox until the pool has queued `exec_accepted`. Lost executor: `exec_failed executor_lost` for each incomplete exec, also after an `exec_exit` with missing result chunks. Lost home runner: `exec_cancel` to the executors. A cancel before the accept gives `exec_failed cancelled` and the executor never sees the exec. The runner has 5 minutes after the accept to send all chunks (`bundle_incomplete`).
- Done: terminals on an executor. `POST .../terminals` with `executor`: the checks (404, 403, 409 `executor_offline`) run before the slot is taken, then `executor_sync` through the home runner (180 s; 504 `executor_sync_timeout`; `offline` and `executor_lost` give 409 `executor_offline`; `unsupported` gives 501), then `terminal_open` to the executor (`no_checkout` gives 409 `executor_no_checkout`). Input, resize, subscribe, unsubscribe and close go to the executor. When the connection closes (or a second one replaces it) all its terminals end with `executor_lost`. `Registry::executor_epoch` and `Reservation::commit_on_executor` close the race where the connection breaks between the ack and the commit.
- Done: `executor_status` events (online, offline) go to instance admins and to the users who are members of a workspace that can use the executor. A rename, a label change or an access change sends no event; I did not add `executor_updated`. The UI loads the list again after its own `PATCH`. WI-091: nothing to use besides `executor_status`.
- Done: `checkout_remove`. Each exec notes the pair (session, executor). Archive (and the delete retry) marks the pairs due and sends `checkout_remove` to online executors. The pair leaves the table when the executor answers `ack`. An offline executor gets the due removals when it connects. A pair that is current again (an exec after a restore) is not removed.
- Changed outside `crates/perry-server`: `crates/perry-runner/src/client.rs` (additive): `ClientEvent::ExecBundleChunk` and `ExecCancel` (they replace the no-op arms with `TODO(WI-090)`), `RunnerClient::send(ServerToRunner)` and `RunnerClient::executor_sync(session, executor, timeout)`. No change in `perry-protocol`.
- New dependency: `ed25519-dalek = "3.0"` in `perry-server`. WI-089 probably adds the same crate, so the `Cargo.lock` merge needs a look.
- Checks: `tests/executors.rs` has 15 integration tests with a fake executor (in-process WebSocket client with a real key) and the fake home runner: enrollment and rights, a bad signature, an unknown id, a wrong protocol, a replayed signature, a revoke (socket closes, no new connect), a replaced connection, status events, an exec with early and late chunks, output order, result chunks and completion, cancel (also before the accept), a lost executor (with missing result chunks), a lost home runner, bad bundles and bad requests, targets (name, id, selector, user labels, access list, online state, revoked), terminals (sync, open, replay, output, input, resize, loss, error codes) and the checkout clean-up (online and after a reconnect). Unit tests: the DB layer, the config and the epoch race.
- After the merge of `main` (WI-089 and WI-090): one more test, `the_real_executor_enrolls_connects_and_runs_a_command`. The real `perry-executor` library (a dev dependency of `perry-server`) enrolls over HTTP on the public router, connects with its own signature, builds a checkout from a real git bundle and runs `cat a.txt`. The output and the exit reach the fake home runner. I did not test the real `perry-runner` against the server (the runner exec tests use their own fake server).
- Not done: no test for the 20 s ping and the 60 s offline timeout (they use the real clock). No live check with a real executor (WI-092). Workspace delete does not send `checkout_remove` for the sessions of the workspace. The executor list does not send an event for a new enrollment (only `executor_status` offline at the enroll).
- Review (codex review child), three findings, all fixed:
  - High: a revoke between the handshake check and `connect` found no connection to close, so a revoked key stayed online. Fix: after `connect` the handler reads the row again and closes when it is revoked (the revoke writes the row first).
  - Medium: a runner that disconnected while the `exec_start` handler ran let `accept` start an exec with no runner. Fix: `accept` needs the pending record that `begin` made, and `runner_disconnected` removes it (test `bad_bundles_and_bad_requests_are_refused`).
  - Medium: the connection of an executor could break between the `ack` of `terminal_open` and the commit of the terminal, which left a live entry. Fix: the epoch check in `Reservation::commit_on_executor` (unit test in `api/terminals.rs`).

## Follow-ups

- WI-092: let `/executor/connect` and `POST /api/v1/executors/enroll` past Authelia in the proxy. Set `[executor] listen` or `PERRY_EXECUTOR_LISTEN` for the private listener.
- A workspace delete should send `checkout_remove` for all its sessions.
- Ping and offline timeout test with a fake clock (`tokio::time::pause`).
