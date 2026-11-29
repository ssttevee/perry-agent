# WI-039: Terminal backend (runner PTY and relay)

- Status: done
- Wave: 8
- Depends on: —
- Path: `crates/perry-runner`, `crates/perry-protocol`, `crates/perry-server`, `crates/perry-client-core`, `ui/fixture`
- Branch: ssttevee/implement-terminal-backend

## Goal

Run shells on a PTY in the runner and relay them to clients. See `docs/design-v2.md` section 8.3.

## Scope

- Runner: PTY shells in the session `cwd` (select a maintained PTY crate and check it in the runner image), the 512 KiB replay buffer with byte offsets, the replay start rule, the replay/subscribe handoff under one lock, `SIGWINCH` after replay, resize with limits, close, exit, end on session archive, and the 24 h timeout without a watcher. See `docs/design-v2.md` section 8.3.
- Protocol: the runner messages, the REST types, the client WebSocket messages and the topic `terminal:<id>`.
- Server: the REST endpoints in a new module `api/terminals.rs`, the relay of input, resize and output, replay on subscribe, `terminal_gap` for slow clients, `terminal_exited` after a runner restart, the activity guard for watched terminals, the rights (`Edit` to type and resize, `View` to watch).
- Client core: the calls, the topic subscription, and a stream of terminal events for the UI (no terminal emulation here).
- UI fixture: a fake terminal that echoes input.
- Docs: `docs/design.md` sections 8 and 14, and the protocol README.

## Acceptance criteria

- Runner tests with a real PTY: echo, resize (`stty size`) and the limits, exit code, replay after the buffer wraps (starts after a new line), no lost or double bytes across the replay handoff.
- Server tests: rights (a viewer cannot type or resize), replay then live output in order, two subscribers, a slow client gets `terminal_gap`, input relay, close, runner restart → `terminal_exited`, the guard with and without watchers.
- Root and `ui/` pass fmt, clippy and tests. The runner image builds.

## Log

### Plan (planner: codex gpt-6.1-terra, effort high)

- PTY crate. The planner proposed `nix` `openpty` with a small child setup. I chose `portable-pty` 0.9 instead, because the workspace forbids `unsafe` code and `openpty` needs `pre_exec`. The crate builds on Linux and macOS and it has no system dependency.
- Offsets. The planner advised to use one name. I use `offset` on the runner link and `seq` on the client link, as the contract says, and both mean the byte offset of the first byte of `data`.
- Runner. One `Terminals` manager with a mutex per terminal. The reader thread appends the bytes and sends the event under the lock. `subscribe` takes the replay and the `broadcast` receiver under the same lock. A forwarder task for each connection sends the replay first. The waiter thread sends the exit. A generation counter protects the 24 h timer.
- Server. A registry in memory (`api/terminals.rs`). Pending watchers buffer live output until their replay arrives. The server filters by offset. The hub drops output of a slow client and sends `terminal_gap`. A `boot_id` in `hello_ack` shows a runner restart. The pool holds one activity guard for each watched terminal.
- Client core. A queue for each watched terminal, the offset tracking, and a new subscribe on a hole, a gap, a queue overflow or a reconnect.
- Risks that the planner named: the setup after `fork` (solved with `portable-pty`), a bounded handoff over two network hops (solved with offsets), and recovery after a server restart (not done: see the follow-ups).

### Work log

Done (commits on the branch, newest last):

- `protocol`: `TerminalId`, topic `terminal:<id>`, `Terminal`, `TerminalExitReason`, `CreateTerminalRequest`, the runner messages, the client messages, `boot_id` in `hello_ack`, and a `terminal` module with the limits and the base64 helpers. The version constants did not change.
- `runner`: `terminal.rs` (PTY with `portable-pty`, 512 KiB ring with offsets, the replay start rule, one lock for replay and subscribe, `SIGWINCH` after each replay, size limits, close, exit with code, end on `remove_session`, 24 h timer with a generation counter, `SIGKILL` after 2 s when the shell ignores `SIGHUP`). `daemon/terminal_ops.rs` has one forwarder for each connection and terminal. The `RunnerClient` has the terminal calls and the `TerminalOutput` and `TerminalExited` events.
- `server`: `api/terminals.rs` (REST, registry, relay), `Hub::send_terminal` (slow client gets `terminal_gap`), the runner trait methods with defaults, the fake runner, pool support (activity guard for each watched terminal, `boot_id` check, `RunnerStopped` on evict), the archive hook, and the revoke hook.
- `client`: `terminal.rs` and `store/terminals.rs` (calls, watch, queue with offset tracking, `Change::Terminal`, `take_terminal_events`), native and wasm.
- `ui/fixture`: a fake echo terminal with REST routes and the WebSocket messages.
- `docs`: design 8.4 and 14, design-v2 8.3 notes, the protocol README, the runner README.

Tests:

- Runner (real PTY): echo, `stty size` and the limits, exit code, replay after wrap, no lost or doubled byte across the handoff (8 late watchers during 3000 lines of output), `SIGWINCH`, `SIGHUP` ignored, close and session close, idle timer start and cancel. Over the WebSocket: open, subscribe, input, output, exit, second replay, close, `remove_session`, watcher count.
- Server (fake runner): rights (viewer cannot type or resize), limits, replay then live output in order (with a slow replay and overlap), two subscribers, input relay, close, archive, runner restart and reconnect, unknown terminal, quick unsubscribe then subscribe, removed member. Unit tests for slow client `terminal_gap`, offset jump, stale attempt, and idle terminals. Pool unit tests for the guard with and without watchers.
- Client core and fixture: offset tracking, new subscribe on a hole, a gap and a reconnect, input and resize, and the fixture through the real store.

Code review (codex gpt-6.1-terra, high): four findings, all fixed in the last code commit.

1. A late `terminal_unsubscribe` could stop a new watcher. Fix: one lock for each terminal orders the runner calls, and the unsubscribe checks for new watchers.
2. A stale replay could complete a later subscribe. Fix: attempt numbers.
3. A revoked member stayed in the registry of a quiet terminal. Fix: `Registry::prune` after `revoke` and `drop_workspace`.
4. A failed replay delivery left the runner watch on. Fix: `complete_watch` returns the idle terminal.

Checks: `scripts/check-all.sh --docker` passes (see the end of this log).

Not done:

- The server does not recover its list of terminals after a server restart. The runner keeps them until the 24 h timer.
- No test with the real pool, a real runner and a real Docker image end to end. The unit and fake tests cover the parts.
- Input is not rate limited.

## Follow-ups

- WI-041: use `ClientStore::watch_terminal`, `take_terminal_events`, `terminal_input` and `terminal_resize`. Call `terminals()` after a reconnect: a terminal that ended while the client was away gets `not_found` on subscribe, and the error has no terminal ID.
- Add a runner message `terminal_list` so that the server can rebuild its registry after a restart (the titles and `created_by` are only in the server memory, so they need to be kept in the runner or in a table).
- The title is "Terminal N" with a counter in memory. It starts again after a server restart.
- A rate limit for `terminal_input` and a limit for the number of terminals for each session.
- An end to end test of the pool with a real runner daemon (the guard count with and without watchers).
