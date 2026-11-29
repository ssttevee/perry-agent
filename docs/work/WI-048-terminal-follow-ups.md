# WI-048: Terminal follow-ups

- Status: in-progress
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
