# WI-136: The history of a large session does not load

- Status: in-progress
- Wave: 45
- Depends on: 134
- Path: `crates/perry-runner/src/client.rs` (the server side of the runner link), `crates/perry-runner/src/daemon/conn.rs`, the pi command `get_entries` and its `cursor`, `crates/perry-server/src/api/sessions.rs` (`entries`), the UI loader of entries, `docs/design.md`
- Branch: `ssttevee/large-session-entries`

## Goal

The full live import (2026-12-03) made a root session with a session file of 59 MB and 471 threads. The children load. The root does not:

- The first `GET /sessions/{s}/entries` started pi (status `stopped` to `idle`) and then gave 504 `runner_timeout` after 1.3 s. Each later read gave the same 504 in less than 0.5 s.
- `pool.rs` maps `ClientError::Disconnected` to `RunnerError::Timeout`. So the fast 504 most likely is a lost runner link, not a timeout.
- The likely cause: the server connects to the runner with `tokio_tungstenite::connect_async` and the default `WebSocketConfig` (64 MiB for a message, 16 MiB for a frame). The answer of `get_entries` holds all entries of the session in one message, and for this file it can be larger than the limit. The read then fails, the link closes, and the request fails.

Confirm the cause first (a test with a large fake session, or the limits in the code). The server log of the live server was not read.

## Scope

1. Make the history of a large session load:
   - Do not send one unbounded message. Page `get_entries` by size: the first page has the newest entries, and the client asks for older pages with the cursor. Keep each answer well under the frame limit (for example 4 MiB).
   - Check what the pi command already supports (`since`, `cursor`). Change the pi extension only if needed.
   - The UI must still show the newest part first and load older entries when the user scrolls up, if it does not do that already. If the UI needs a large change, write the follow-up and keep the server side compatible.
2. A message that is too large must not take down the whole runner link (and with it all sessions of the workspace). Either raise the limits of the link to a known value that matches the largest answer, or make the sender refuse a too-large message with a clear error. Write which one you chose and why.
3. Map a lost link to a clear error, not `runner_timeout`, if that is simple. Otherwise write a follow-up.
4. Tests: a session with a large file (make it in the test; do not commit a large fixture) loads through the paged reads; a too-large message does not close the link.

## Acceptance criteria

- `scripts/check-all.sh` passes on Linux, macOS and Windows.
- The orchestrator checks the imported root session on the live server after the update.

## Log
