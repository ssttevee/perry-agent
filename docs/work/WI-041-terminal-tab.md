# WI-041: Terminal tab

- Status: done
- Wave: 9
- Depends on: WI-039, WI-040, WI-042
- Path: `ui/perry-ui` (`views/panel/terminal.rs`), `ui/perry-ui/Cargo.toml`
- Branch: ssttevee/implement-terminal-tab

## Goal

Connect the terminal view of WI-040 to the terminal backend of WI-039 in a right panel tab. See `docs/design-v2.md` section 8.3.

## Scope

- "Terminal" in the "+" menu and `mod+j` make a terminal for the open session and open its tab. The tab title is the terminal title.
- Subscribe on open, reset and feed the replay, then live output by offset; subscribe again on an offset gap or `terminal_gap`; input and resize (only while the tab is visible) to the server; close with the tab "x" (it asks first when the shell runs); the exited state.
- Read-only for viewers.
- Reopen: the open terminals of a session show in the "+" menu.

## Acceptance criteria

- GPUI tests with the fixture echo terminal: open, type, output shows, resize sends the size, close.
- A check on the real stack (desktop and web) by the orchestrator.
- `ui/` passes fmt, clippy and tests, and the wasm check.

## Log

### Plan (planner: codex gpt-6.1-terra, effort high)

- State. One terminal controller in `views/panel/terminal.rs`. It has a map from `TerminalKey` to an entry: the session, the title, the `Entity<TerminalView>`, the GPUI subscription, the last size sent and the exit state. The entities stay on the UI thread.
- Hooks outside the item files. The store model must forward `Change::Terminal` (it maps all other changes to `Lists` now). `views/panel/mod.rs` needs hooks for create, reopen, tab title and close, because the menu, the label and the "x" are in the frame. These are small edits.
- Flow. On a new session, a reconnect and a menu open, call `terminals(session)` for the "+" menu. Create uses an 80x24 start size, then opens the tab, makes the view and calls `watch_terminal`. On each change, drain `take_terminal_events` in order: `Replay` resets and feeds, `Output` feeds, `Exited` keeps the screen and shows the reason and code. Client core owns offsets and re-subscribe.
- Input and resize. Drop the view `Input` events (also the terminal replies from `feed`) without the `Edit` right or after exit. Send a size only when the tab is active, the session is open and the panel is visible. Send the size again when the tab becomes visible.
- Rights. Use `model::settings::caps` with the workspace role and the admin flag from `GET /me`. Check again at each action.
- Close. A running terminal asks first. Cancel keeps the tab. Confirm calls `close_terminal`, and on success removes the tab and the watch. On error, keep the tab and show the error. An exited terminal and a viewer close the local tab only.
- Tests. GPUI tests on the fixture echo terminal: create, type, echo, resize, close; also cancel, viewer, hidden tab, reopen, replay reset, exit, reconnect refresh. The fixture needs a public accessor for the recorded size.
- Conflict. The work item says `mod+j` makes a terminal. Design 3 says "show the terminal tab (make one if none)". I follow the design.

### Work log

Done:

- `ui/perry-ui/src/views/panel/terminal.rs`: the terminal controller (`Terminals` in `PanelUi`). One entry for each terminal with a tab: view entity, title, exit text, last size sent. The "+" menu "Terminal" item makes a terminal with `POST /sessions/{s}/terminals` (80x24 start size) and opens its tab. The menu also lists the open terminals of the session that have no tab (reopen).
- `mod+j` (`ShowTerminal`): shows the open terminal tab. Else it asks the server for the list and opens the first terminal, or makes one if none exists.
- Events. `Change::Terminal` becomes `ModelEvent::Terminal`. `Replay` calls the new `TerminalView::replay` (reset, feed, and drop the terminal replies, so that old queries are not answered twice). `Output` feeds. `Exited` shows the end text under the screen.
- Input goes to `terminal_input` in chunks of 32 KiB. Resize goes to `terminal_resize` only from the visible tab, and again when the tab shows. Viewers (no `Edit` right by `model::settings::caps`) send nothing and cannot make a terminal.
- Close. The tab "x" of a running terminal opens an overlay question. Confirm calls `DELETE`. A viewer or an ended terminal closes the tab on this client only.
- Reconnect. When a server becomes connected, the list loads again. A terminal with a tab that the list does not have shows "ended while you were away". Terminals of removed sessions are unwatched.
- Shared files: `views/panel/mod.rs` (hooks for label, "x", menu, content arm, overlay), `views/shell.rs` (action and two event lines), `views/mod.rs` (action, key `mod+j`, `perry_terminal::bind_keys`), `views/store_model.rs` (`ModelEvent::Terminal`), `ui/perry-ui/Cargo.toml`. `ui/terminal` got `TerminalView::replay`. The fixture got `FixtureServer::terminals()`.

Tests: 7 GPUI tests in `views/panel/terminal/tests.rs` with the fixture echo terminal: open, type and echo, size sent, close with the question, size only from the visible tab, viewer, exit and close, reopen with replay, `mod+j` (with and without a terminal on the server).

Code review (codex gpt-6.1-terra, high): 6 findings, all fixed in `ui: fix terminal tab review findings`.

1. High: watches stayed after a session was removed. Fix: drop entries of removed sessions on the lists event.
2. Medium: `mod+j` could make a second terminal from an empty cache. Fix: ask the server first.
3. Medium: the close question could be stale. Fix: check the entry, exit state and right at confirm.
4. Medium: an exited terminal stayed in the reopen list. Fix: remove it on the exit event.
5. Medium: title changes were ignored. Fix: the tab shows the title that the program sets.
6. Medium: a failed `/me` was cached. Fix: keep only answers.

Checks: `scripts/check-all.sh` passes (root and `ui/`: fmt, clippy, tests, wasm check). One run showed a failure of `perry-runner` `terminal_daemon::close_remove_session_and_unsubscribe` (a real PTY test, not changed by this item) while other agents loaded the machine. It passed at the next run.

Design note: the work item text says `mod+j` makes a terminal. Design section 3 says "show the terminal tab (make one if none)". I followed the design. On Linux and the web, `mod+j` is Ctrl+J, and it takes this key from the terminal.

Not done:

- No check in Chrome or on the desktop with a real server. The orchestrator checks the real stack.
- The `x` of a running terminal for a viewer closes the local tab without a question.
- The tab title uses the title that the program sets (OSC). An empty OSC title keeps the last title.
- The panel hides when the user switches sessions, but the size is only sent again when the tab shows with a changed size or after a hide through the panel toggle.

## Follow-ups

- Bundle bold and italic faces of the terminal font (WI-040 follow-up, still open).
- A "terminal ended" tab could offer "Restart" (make a new terminal).
- Reopened terminals keep no scroll position. Keep the view entity when a tab closes on this client only.
- Show the number of open terminals in the "+" menu for sessions of other members.
