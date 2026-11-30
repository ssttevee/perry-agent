# WI-100: Shared terminal size and sizes in the replay

- Status: done
- Wave: 29
- Depends on: —
- Path: `crates/perry-protocol`, `crates/perry-runner/src/terminal.rs` and its daemon code, `crates/perry-executor/src/terminal.rs`, `crates/perry-server/src/api/terminals.rs` and the WebSocket relay, `ui/perry-ui/src/views/panel/terminal.rs`, `ui/perry-ui/src/views/panel/terminal/`, `ui/terminal/src/`, the UI fixture
- Branch: ssttevee/shared-terminal-size

## Goal

See `docs/design-v6.md` section 12. Two clients that show one terminal at different sizes must both show a correct screen. A client that opens a terminal later must show the same screen as a client that watched from the start.

The user's case: a home runner terminal made on a Pixel (47 columns, the prompt `root@295033ad90e8:/ws/worktrees/hello/s-4734dca3# ` fills the line). On the desktop, the same terminal showed `lsot@295033ad90e8:...#`: the replay of `space CR` at a wider grid put `ls` on top of `ro`.

## Scope

1. **Protocol** (`perry-protocol`: `client_ws.rs`, `runner.rs`, `executor.rs`): add the size to the replay (the start size and the resizes inside it, each with its byte offset) and a live resize event with its offset. Add what the client needs to say "I show this terminal now with this fit size" and "I do not show it now" (for example a new message, or a change of `terminal_resize`). New fields must be optional on the executor link, so that an old executor still works. Keep the runner and executor protocols the same shape where you can.
2. **Runner and executor terminals:** keep a list of resizes with their output offsets next to the ring. Drop old entries with the ring, but keep the size at the replay start. Send the live resize event through the same ordered channel as the output (`TerminalEvent`). Keep the `SIGWINCH` redraw at subscribe.
3. **Server:** for each terminal, keep the fit size of each client connection that counts (design-v6 section 12.2). Use the smallest columns and the smallest rows. Resize the PTY only when this result changes. Recalculate when a client stops counting: hide, unsubscribe, disconnect, or loss of the `Edit` right. Forward the replay sizes and the live resize events to the clients. For an executor without sizes, use the size that the server knows.
4. **UI:** the terminal view sends its fit size only while it counts (active tab, panel open, page visible, `Edit` right), and says when it stops counting (also for `visibilitychange` on the web). The model size comes from the server, not from the view. Draw the grid at the top left of the view; the free area stays empty, with a thin line at the grid edge. When the view is smaller than the grid, clip it and keep the cursor row visible. For a replay: reset, set the start size, feed the bytes and apply each resize at its offset, then apply the live events. Keep the WI-098 start size for a new terminal. Update the UI fixture.
5. **Design doc:** update the terminal size rule in `docs/design-v2.md` section 8.3 (it says "the last size wins") to point to design-v6 section 12.

## Acceptance criteria

- Runner tests: the replay has the start size and the resizes at the right offsets; the ring trim keeps the right start size; a live resize event comes in order with the output.
- Executor tests: the same, and an old-style replay without sizes still parses.
- Server tests: two connections with different fit sizes give the smallest size; the size grows back when the small client hides, unsubscribes or disconnects; a `View` client does not count; no resize is sent when the result does not change.
- UI tests: a replay with a resize inside it gives the same screen as the live stream (use the exact-width prompt bytes from WI-098: a prompt that fills 47 columns, then `ls`, fed to a client at 120 columns); the grid stays at the PTY size when the view is larger.
- Chrome check by the orchestrator: a terminal in two browser tabs at 390 px and 1280 px. Both show the screen at the small size, and `pwd` and `ls` show correctly in both. When the small tab hides, the large tab gets the full width.
- `scripts/check-all.sh` passes.

## Log

### What I did

- Protocol: added `TerminalSize`, `TerminalResizeAt` and `SizeLog` (the size at the start of the ring and the resizes after it) in `perry-protocol::terminal`. `terminal_replay` has `start_size` and `resizes` (optional, so an old executor still parses). New live messages: `terminal_resized` (runner, executor, client) and the client message `terminal_hidden`. `terminal_resize` of the client is now the fit size of the connection.
- Runner and executor: both keep a `SizeLog` next to the ring. A resize is recorded at the end offset under the same lock as the output, and it goes out in order (`TerminalEvent::Resize`, `ExecutorToServer::TerminalResized`). The ring trim folds old resizes into the start size. A resize to the same size does nothing. The `SIGWINCH` redraw at subscribe is the same.
- Client core: `TerminalEvent::Replay` has `start_size` and `resizes` (as indexes in the data). New `TerminalEvent::Resize`. A resize with an offset past the next offset asks for a new replay. New `terminal_hidden`.
- Server: each terminal keeps the fit size of each watching connection. The PTY gets the smallest columns and the smallest rows. Only a connection with the `Edit` right that watches the terminal counts. A hide, an unsubscribe, a disconnect, a prune and a role change or member removal (`recheck_terminal_fits`) recalculate the size. The resize goes to the runner under the per-terminal ops lock, and the size is read again after the lock, so calls cannot cross. No call goes out when the result does not change, and the PTY keeps its size when no client counts. Replay sizes and live resizes go to all watchers, also viewers, in order with the output (a pending watcher queues them after its replay). A sender without sizes (old executor) gets the size that the server knows as the start size, and the server makes the live resize message itself at the end of the output that it knows.
- UI: the view reports only its fit size. It counts while the tab is the active tab, the panel is open, the page is visible and the user has the `Edit` right (`sync_terminal_fits`). It sends `terminal_hidden` when it stops. The model size comes from the server (`replay_sized`, `set_grid`). The grid draws at the top left with a thin line at its right and bottom edge. A grid taller than the view moves up to keep the cursor row visible. The web host reports `visibilitychange` through new `Host::page_visible` and `Host::visibility_changes`. The WI-098 start size is the same.
- Fixture: it follows the same size rule, and its replay has sizes. Docs: `design-v2.md` section 8.3 points to `design-v6.md` section 12.
- Tests: runner (replay sizes and offsets, order of live resize, trim keeps the start size), executor (live resize and replay sizes), protocol (wire shapes, old replay without sizes), server (smallest fit, grow back after hide, unsubscribe and disconnect, viewer does not count, `Edit` loss, no call when unchanged, legacy executor, pending queue order), client core (offsets), fixture, and UI (replay at 47 columns shows the same screen as the live stream, while the 120 column feed without sizes shows `lsot@`; the grid follows the PTY size and grows back; a hidden page and a closed panel stop to count).
- Review: a codex review found three problems. I fixed two: a replay no longer replaces a newer live size on the server, and the client sends its fit again when the `Edit` right returns. See the first item in "What I did not do" for the third.

### What I did not do

- A small window of wrong order remains in the runner and the executor. The reader thread can read bytes that the shell wrote before a resize and then lose the lock to the resize call. The resize gets an offset before those bytes. The kernel does not give the size at the time of each write, so I did not try to fix it. The effect is a few bytes at the wrong size right at a resize.
- The desktop app reports no page visibility (it is always visible). Only the web host sends `visibilitychange`.
- A horizontal clip keeps the left side of the grid. Only the cursor row is kept visible.
- No browser check. I did not use the live stack.

### What the orchestrator must check in the browser

1. A terminal open in two browser tabs at 390 px and 1280 px. Both must show the screen at the small size, with the grid at the top left and a thin line at the edge of the large tab. Type `pwd` and `ls` in both: no overlap, no `lsot@`.
2. Hide the small tab (switch to another tab of the browser). The large tab must get the full width at once (`stty size` shows the large size).
3. Show the small tab again. The size must go back to the small one.
4. Close the panel in the small tab, and check the same. Reload the small tab: the replay must show a correct screen.
5. A viewer (read only) must not change the size.

### Orchestrator check (2026-11-30)

The orchestrator redeployed `perry-server`, rebuilt `perry-runner:dev` and the Linux executor, and recreated the Demo runner. The check used two Chrome windows on one session: A at 390x844 with touch, and B at 1280x800.

- A made a terminal. `stty size` gave `41 47`. B showed the same grid at 47x41 at the top left, with a line at the grid edge.
- B typed `ls` and `pwd`. Both windows showed the output correctly. There was no `lsot@`.
- A hid the page (`visibilitychange`). B then got 67x43 (`stty size` gave `43 67`). A showed the page again, and the size went back to 41x47.
- B reloaded. The replay showed the same screen as A at 47 columns.
- Not checked: a `View` user.

Problem seen: each resize makes bash redraw its prompt. The prompt (`root@954280c48bf8:/ws/worktrees/hello/s-4734dca3# `, 51 characters) is wider than 47 columns. After a reflow, readline moves up the wrong number of lines and erases one line of output above the prompt. Examples: the `pwd` output and one `stty size` output were lost, and some prompt lines show two times. A real terminal that reflows (Ghostty, iTerm2) does the same with bash. More resizes now occur, because the phone key bar and the size of the other window change the rows. The redraw at each subscribe (`SIGWINCH`) adds prompt lines too.

## Follow-ups

- Report the page visibility on the desktop (window minimized or in the background) if that is wanted.
- A replay cannot have the exact size at the time of each write (see above). A fix would need the runner to read the size in the reader thread before each read.
- The legacy server fallback sends the resize at the end of the output that the server knows. When an old executor is far behind, this offset can be off by the output that is in transit.
- (Orchestrator) Make bash prompt redraws safe after a resize: a short default prompt in the runner image (for example the last part of the path), and no `SIGWINCH` at subscribe when the size did not change.
