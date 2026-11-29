# WI-041: Terminal tab

- Status: in-progress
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
