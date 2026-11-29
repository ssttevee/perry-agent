# WI-039: Terminal backend (runner PTY and relay)

- Status: todo
- Wave: 8
- Depends on: —
- Path: `crates/perry-runner`, `crates/perry-protocol`, `crates/perry-server`, `crates/perry-client-core`, `ui/fixture`
- Branch:

## Goal

Run shells on a PTY in the runner and relay them to clients. See `docs/design-v2.md` section 8.3.

## Scope

- Runner: PTY shells in the session `cwd` (use a maintained PTY crate, for example `portable-pty` or `pty-process`), the 512 KiB replay buffer with a byte `seq`, resize, close, exit, end on session archive, and the 24 h timeout without a watcher.
- Protocol: the runner messages, the REST types, the client WebSocket messages and the topic `terminal:<id>`.
- Server: the REST endpoints in a new module `api/terminals.rs`, the relay of input, resize and output, replay on subscribe, the rights (`Edit` to type, `View` to watch).
- Client core: the calls, the topic subscription, and a stream of terminal events for the UI (no terminal emulation here).
- UI fixture: a fake terminal that echoes input.
- Docs: `docs/design.md` sections 8 and 14, and the protocol README.

## Acceptance criteria

- Runner tests with a real PTY: echo, resize (`stty size`), exit code, replay after the buffer wraps.
- Server tests: rights, replay then live output in order, input relay, close.
- Root and `ui/` pass fmt, clippy and tests. The runner image builds.

## Log
