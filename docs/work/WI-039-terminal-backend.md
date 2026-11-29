# WI-039: Terminal backend (runner PTY and relay)

- Status: in-progress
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
