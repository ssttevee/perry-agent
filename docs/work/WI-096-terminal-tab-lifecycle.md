# WI-096: Terminal tabs: close kills, exit closes, "+" menu groups

- Status: in-progress
- Wave: 27
- Depends on: —
- Path: `ui/perry-ui/src/views/panel/`, `ui/perry-ui/src/model/panel.rs`, `crates/perry-server/src/api/terminals.rs` if needed
- Branch: ssttevee/terminal-tab-lifecycle

## Goal

See `docs/design-v6.md` section 11.2.

## Scope

- A close of a terminal tab ends the shell (`DELETE /terminals/{id}`), on the home runner and on executors. Check that the server and the runner or executor really kill the process.
- When the shell exits (Ctrl-D, `exit`), the tab closes on every client that shows it. Use the terminal exit event that the clients already get. If a client gets no event for a terminal that it does not watch, find the gap and fix it.
- The panel "+" menu: Files, then the terminal group ("Terminal", then "Terminal on <runner>"), then Side chat. Remove the list of terminals without a tab.
- WI-098 works on the terminal view at the same time (`panel/terminal.rs` size, input and focus code). Keep your changes to that file small.

## Acceptance criteria

- GPUI tests: a close of the tab sends the delete; an exit event closes the tab; the menu order.
- A server or runner test that a delete ends the shell process, if no test does this now.
- `scripts/check-all.sh` passes.
- Live check in Chrome on the local stack: Ctrl-D closes the tab; a close of the tab ends the shell (the terminal list API no longer shows it).

## Log

## Follow-ups
