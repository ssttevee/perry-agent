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
