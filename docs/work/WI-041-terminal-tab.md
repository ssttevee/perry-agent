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
