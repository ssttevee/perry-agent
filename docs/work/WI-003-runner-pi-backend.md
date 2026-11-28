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

## Follow-ups
