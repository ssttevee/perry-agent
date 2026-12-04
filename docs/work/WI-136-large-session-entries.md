# WI-136: The history of a large session does not load

- Status: done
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

### Cause

Confirmed with a test. The fake pi sends an answer of 20 MiB through the runner link. Before the fix, the client got `Disconnected` (the library closes the link on a frame over 16 MiB), and the pool mapped it to `runner_timeout`. The live log of the orchestrator agrees: the server closed the link about one second after each connect, 39 times. The loop has this cause: after a reconnect, the client resyncs, and the runner replays the buffered events one by one. One large event (over the frame limit) closed the link again at each replay. A reload of the entries (one `get_entries` answer of the whole file) closed it too.

### What I did

- Runner (`entries_page.rs`, `conn.rs`): `get_entries` with the key `perry_page_bytes` (and `before`) gives the newest entries that fit a page of 4 MiB, at least one entry, in file order. It sets `data.paged` and `data.next_before`. The key and `before` never reach pi. A page boundary always has an entry id.
- Server (`sessions.rs`): `GET /sessions/{s}/entries?paged=true` (or `before=`) asks for pages. The response has `paged` and `next_before`. Without these, the old behaviour stays (all entries), so an older client still sees the whole history.
- Client core (`http.rs`): `ApiClient::entries` loads all pages and joins them. `epoch`, `last_seq`, `queue` and `cursor` come from the first (newest) page. An answer without `paged` (an older server, or a runner that does not page) is complete. A cursor that does not move back is an error.
- Link limits (decision): both. A sender refuses a message over 15 MiB (`MAX_LINK_MESSAGE_BYTES`, under the 16 MiB frame limit of an older peer). A request gets the error `message_too_large`. An event is replaced with a small `perry_event_too_large` event with the same `seq`, so there is no gap and a replay does not repeat the problem. Both ends also read up to 256 MiB (`link.rs`), so a peer without the sender rule (an older runner) does not close the link. Why both: the sender rule protects an older peer, the read limit protects the new peer from an older sender.
- Lost link: `RunnerError::Disconnected` gives 502 `runner_disconnected`. A timeout stays 504 `runner_timeout`. The outcome is unknown in both cases.
- Logs: the read error of a link is logged at WARN on both ends.
- Compatibility: an old runner with a new server sends all entries without `paged` (works, but a large history still needs the update of the runner). A new runner with an old server gets no page keys and sends all entries.
- Tests: unit tests of the page cut; daemon tests with a 20 MiB history made in the test (all pages, order, no gap), a too-large answer (error, link stays open), a too-large event (replaced, and a reconnect replay does not close the link), a client that reads 20 MiB from an old runner; a server test of the page keys, the old way and the `runner_disconnected` mapping; a client-core test of a paged history.
- Checks: `scripts/check-all.sh` passes on macOS. Linux and Windows are for the orchestrator.

### What I did not do

- The UI still loads all pages at once. It does not show the newest part first and load older entries on scroll (the client core view is built from all entries).
- I did not set a limit on the pi stdout line (`read_until` in `pi.rs`). A 59 MB answer still goes into memory once for each page.
- The server does not refuse a too-large message that it sends to the runner (for example a prompt with large images). This is the same problem in the other direction.

### Review (Codex, gpt-6.1-terra, high)

- Old clients got only the newest page: fixed. Paging is now opt-in (`paged=true`).
- A page boundary without an entry id could drop older history: fixed (the page grows to an entry with an id), with a test.
- One entry over 15 MiB still cannot load: accepted. It gets a clear `message_too_large` error. See the follow-ups.
- A replaced event leaves the view incomplete: not fixed. A reload on `perry_event_too_large` would loop: a reload resyncs, the replay brings the same replaced event, and the client would reload again. See the follow-ups.

### Orchestrator checks after the merge

- `scripts/check-all.sh` on Windows: all 9 steps ok.
- `scripts/check-all.sh` on macOS: all 9 steps ok.
- `scripts/check-all.sh` on Linux: 9 of 10 steps ok. `root: cargo test` failed in `the_ring_trim_keeps_the_size_at_the_replay_start` (a terminal test). WI-136 did not change the terminal code. The test file failed 1 time in 5 on a rerun. This is an older flaky test: WI-138.

### Live check (2026-12-03, `0.0.2-dev.6`)

- The server and the workspace container run dev.6. The root session of the import has a session file of 59 MB.
- A read without `paged` gives 502 `message_too_large` ("the answer has 59285726 bytes, the limit of a message is 15728640"). The runner link stays up.
- With `paged=true`, the first page has the newest 1471 entries (4.2 MB) in 0.5 s. All 15 pages (6428 entries, 59 MB) load in 7.2 s, about 0.5 s for each page.
- The server log has no lost link, warning or error during the reads.

- Flaky test fixed (2026-12-04, orchestrator): `a_too_large_event_is_replaced_and_a_replay_does_not_close_the_link` failed two times with `ResetWithoutClosingHandshake`. The test client reconnected after its back-off (1.5 s with jitter) while the raw connection still read the turn, and the new connection replaced the raw one. Now the first client shuts down before the turn, and a new client connects after it and asks for the replay with `resync`. The daemon test file passed 15 times in a row.

## Follow-ups

- UI: load the history lazily (the newest page first, older pages on scroll up). It needs a prepend operation in the session view that keeps the live events and the baseline.
- Chunked transfer for one entry over 15 MiB (or a pi-side limit on the size of an entry), so that such a session loads fully.
- Handle `perry_event_too_large` in the client: mark the session so that one reload runs, but not again after the replay of the same event (it needs the `seq` of the event to be remembered).
- The runner can cache the parsed answer of pi between the page requests (each page request makes pi build the full answer again).
- The server could refuse a too-large message to the runner (the other direction).
