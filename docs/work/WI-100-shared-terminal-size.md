# WI-100: Shared terminal size and sizes in the replay

- Status: in-progress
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

## Follow-ups
