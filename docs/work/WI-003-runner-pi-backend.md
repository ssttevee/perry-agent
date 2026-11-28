# WI-003: Runner pi backend and event buffer

- Status: in-progress
- Wave: 1
- Depends on: WI-001
- Path: `crates/perry-runner` (library modules only; the daemon is WI-012)
- Branch: `ssttevee/runner-pi-backend-buffer`

## Goal

Run and control `pi --mode rpc` processes from Rust, and buffer their events (design section 9).

## Scope

- Trait `AgentBackend` with: start a session (cwd, env, session dir, optional session file, model), send an RPC command, subscribe to events, stop.
- `PiBackend` implementation with the `pi-codes` crate (pin the version). Strict LF JSONL framing.
- `SessionSupervisor`: one pi process per session, idle timeout (default 30 min), restart on the next prompt with the same session file, clean shutdown (close stdin, then SIGTERM).
- Per-session event ring buffer with a monotonic `seq`. API: `events_since(seq) -> Result<Vec<..>, Gap>`.
- Forward `extension_ui_request` events, and send `extension_ui_response` back.
- Event payloads stay raw JSON (`serde_json::Value`) at the boundary.
- A fake pi script for tests (for example a small Rust test binary or a Node script under `tests/fixtures`) that speaks the RPC protocol for `prompt`, `abort`, `get_state` and one `extension_ui_request`.
- One `#[ignore]` live test that uses `PERRY_PI_BIN`.

## Out of scope

- The WebSocket daemon and runner protocol (WI-012).
- Git operations (WI-004).

## Acceptance criteria

- Tests with the fake pi cover: start, prompt, events with seq, gap detection, UI request round trip, idle stop and restart, abort.
- Clippy clean.

## Log

### Plan (reviewed by the planner model, then adjusted)

- Modules: `backend` (traits), `pi` (`PiBackend`), `supervisor`, `buffer`, `commands` (command builders), `error`.
- `pi-codes` 1.7.0 is pinned with `=1.7.0`. Its `PiRpcClient` cannot serve us: it is sequential, decodes events, finds `pi` with `which` and has no env or path setting. So `PiBackend` owns the process and the transport. It uses `PiCliBuilder` for the arguments and `RpcCommand` in the command builders.
- One reader task per process splits stdout on LF only, strips an optional CR and routes `response` records by `id` to waiting callers. All other records go to the event stream as raw `Value`. Commands are sent as the caller gave them. We do not round-trip them through `RpcCommand`, because that would drop unknown fields.
- Events and replay: seq starts at 1. `events_since(n)` returns events with `seq > n`. It returns `Gap` when an event after `n` was evicted, and when `n` is newer than the last event.
- The buffer and the seq live as long as the session entry. They survive an idle stop and a restart.
- `subscribe_since` replays and subscribes under one lock, so no event is lost or doubled.
- Idle means: no `agent_start` without `agent_settled`, no command in flight, no live dialog request, and no activity for the idle timeout. A dialog request with `timeout` stops counting after the timeout.
- The supervisor adds one synthetic event, `perry_session_stopped` with `reason` `idle`, `requested` or `exited`. Clients can use it to show the process state.
- Restart: any command except `abort`, `abort_retry`, `abort_bash` and `clear_queue` starts a stopped process. The supervisor learns `sessionFile` from `get_state` after each start and resumes it with `--session`.
- Shutdown: close stdin, wait `grace`, SIGTERM (`nix`, because the workspace forbids `unsafe`), wait `grace`, kill.
- Fake pi: `crates/perry-runner/examples/fake_pi.rs`. Cargo builds it for `cargo test`. The tests in `tests/supervisor.rs` find it next to the test binary.
- Live test: `live_pi_get_state` is `#[ignore]` and needs `PERRY_PI_BIN`.

## Follow-ups
