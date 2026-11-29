# WI-048: Terminal follow-ups

- Status: done
- Wave: 11
- Depends on: —
- Path: `crates/perry-runner`, `crates/perry-protocol`, `crates/perry-server`, `ui/terminal`, `ui/perry-ui` (`views/panel/terminal.rs`), `ui/web` (fonts)
- Branch: ssttevee/terminal-render-followups

## Goal

Do the terminal row of `docs/design-v3.md` section 7.

## Scope

- Runner message `terminal_list` (id, session, title, `created_by`, created time, exited); the runner keeps the title and `created_by` that the server gave at open. After a server restart the server rebuilds its terminal registry from it.
- A rate limit for `terminal_input` (for example 1 MiB/s for each terminal, with a short burst) and a limit of 8 open terminals for each session (409 above that).
- Mouse reporting to programs (libghostty mouse encoder) when the program asks for it; keep the selection when it does not.
- Bold and italic faces of the terminal font (bundle them for the web), and box-drawing and block characters drawn as lines and rectangles that join between cells.
- The real-PTY runner tests `echo_and_exit_code` and `close_remove_session_and_unsubscribe` failed once each under load: find the race and fix the test or the code.
- The terminal colors follow the theme (WI-043 does this in parallel; do not change the palette code; coordinate through the `perry-terminal` API: WI-043 owns the colors, this item owns the drawing).

## Acceptance criteria

- Runner and server tests: the list after a server restart, the rate limit, the terminal limit.
- `perry-terminal` tests: mouse encode, the box-drawing geometry.
- The two PTY tests pass 20 times in a row under `cargo test` with other tests running.
- Root and `ui/` pass fmt, clippy and tests, and the wasm check.

## Log

### Plan (planner: codex gpt-6.1-terra, effort high)

- Recovery. List the runner terminals on every runner connect (a missing earlier `boot_id` does not mean a new runner). Add `title`, `created_by` and `created_at` to `terminal_open`, keep them in the runner, and add `terminal_list` with `terminal_list_result`. Reconcile by workspace. Check each session. Close orphans in the runner. Advance the title counter.
- Limits. Reserve a session slot before the runner call, under one lock with the open terminals. Use a token bucket of 1 MiB/s with a 1 MiB burst for the input. The planner wanted the authoritative limit in the runner. The input message has no answer on the runner link, so a runner limit would drop bytes without a sign. I put the limit in the server, where the client gets an `error` message (see the decisions).
- Mouse. Use the libghostty mouse encoder, set from the terminal modes before each event. Keep the selection when the program does not track the mouse.
- Fonts and drawing. Bundle Lilex bold, italic and bold italic. A pure geometry module for U+2500 to U+259F with unit tests. Paint the shapes with the cell foreground color.
- Races. `Terminal::finish` sent `Exited` before it removed the terminal from the map, so a watcher could still find the terminal. The daemon test dropped the output events of the other terminal while it waited for an exit, and then saw a hole in the offsets.

### Work log

Done (commits on the branch):

- `runner: fix the terminal exit and test races`. `Terminal::finish` removes the terminal from the map (under the core lock, order core then map) before it sends `Exited`. A regression test (`an_ended_terminal_is_unknown_when_the_exit_event_arrives`) repeats exit and input 20 times. In `terminal_daemon.rs` the new helper `read_exit` waits for an exit and does not check offsets. The two tests passed 20 times in a row, twice, while `scripts/check-all.sh` ran the other tests. Note: `terminal_daemon.rs` has the `client` feature gate, so `cargo test -p perry-runner` alone does not run it. Use `--features client`.
- `protocol: add terminal_list and terminal metadata at open`. The version constants did not change. The new fields of `terminal_open` are optional, so an old peer works.
- `server: recover terminals, limit terminals and input`. `AppState::recover_terminals` runs after each `RunnerConnected` event. It lists the runner terminals, closes the terminals of unknown or archived sessions, and adds the others with `Registry::recover`. A terminal that the list does not have stays in the registry until the next subscribe gives `unknown_terminal` (as before). The limit is 8 for each session (409), for parallel creates too. The input limit gives an `error` message with the code `rate_limited`, and the bytes are dropped.
- `terminal: bundle Lilex faces and draw box characters as shapes`. The faces are from Lilex 2.601, the same release as the regular face (the regular file is byte-identical). `perry-ui` loads all four on the desktop and on the web. `boxdraw.rs` maps U+2500 to U+259F to rectangles (and strokes for the diagonals). The view snaps the cell edges to whole pixels, so the right edge of a cell is the left edge of the next one. Straight lines are one merged rectangle. I checked the geometry in a rendered picture of all glyphs.
- `terminal: report the mouse to programs that ask for it`. Press, release, motion and wheel for the left, middle and right buttons, in every format of the encoder. Shift keeps the selection. The release goes to the program also when it stopped tracking. On the alternate screen with mode 1007 (on by default in Ghostty) the wheel sends arrow keys.
- `docs`: design-v2 8.3 notes, the protocol README, `ui/README.md`.

Decisions:

- The input limit is in the server, not in the runner. The server sees a client error path (`rate_limited`). A second server on the same runner could bypass it. This does not happen in the design (one server for each workspace).
- Round corners use the square corner of the light line. The diagonals are strokes (GPUI `PathBuilder`).
- Tests: runner (list with metadata, ended terminals are not listed, the race regression), server (list after a restart with orphan and counter, a failed list, the 8 limit with 12 parallel creates, slot after a failed open, the rate limit, bucket and reserve unit tests), `perry-terminal` (mouse encode in SGR and X10, modifiers, wheel, motion by mode, clamping, alternate scroll; 14 box-drawing tests).

Code review (codex gpt-6.1-terra, high): 4 findings, all fixed.

1. High: recovery could add a terminal that exited while it ran (the exit event found no entry and was lost). Fix: the registry remembers the IDs of ended terminals (4096) and `recover` skips them.
2. High: a shell that exits at once could send its exit before the create commits, and the commit added a dead terminal. Fix: the same ID memory. `commit` returns the terminal with `exited: true` and does not add it.
3. Medium: a cancelled create request kept its reservation. Fix: `Reservation` is a guard that frees its slot when it drops.
4. Medium: a drag that began with Shift (selection) could send motion to the program when Shift went up. Fix: a gesture stays with the selection or with the program until its release.

Checks: `scripts/check-all.sh` passes (root and `ui/`: fmt, clippy, tests, wasm check), run again after the review fixes. `ui/web/build-web.sh release` passes (the wasm file is 11.45 MB; the three new font faces add about 590 KB of it). The two PTY tests plus the new race test passed 20 times in a row, twice, while the other tests ran. Docker was not used.

Not done:

- No check on a real desktop window or in Chrome (no screen access). Check by hand: `ls --color` and a `vim` or `htop` session for the mouse, box drawing in `mc` or `htop`, bold and italic text.
- The dashed lines and the shades use the same strokes at all cell sizes. Cells below 6 pixels wide can show dashes that touch.
- No test of the GPUI mouse handlers (the model carries the logic, and the encoder tests cover it).
- The client UI shows the `rate_limited` error as the generic server error. A paste over 1 MiB in one second loses bytes.

## Follow-ups

- Show `rate_limited` and the 409 limit with a clear text in the terminal tab (WI-041 code).
- Rounded corners (U+256D to U+2570) as arcs.
- Remove an entry from the registry that the runner list does not have (an exit that was lost while the server was not connected). Today the next subscribe does it.
- Double click selects a word, and the selection stays when output arrives below it (WI-040 follow-ups, still open).
- Dirty-row painting for heavy output (WI-040 follow-up, still open).
- A runner side limit as a second guard, with an answer to the client, when more than one server can talk to one runner.
