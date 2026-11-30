# WI-096: Terminal tabs: close kills, exit closes, "+" menu groups

- Status: done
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

What I did:

- A close of one running terminal tab still asks first. After the user confirms, the client sends `DELETE /terminals/{id}`. The tab closes when the call succeeds. When it fails, the tab stays and an error shows.
- A close of several tabs ("Close others", "Close to the right", "Close all") now ends the shell of each terminal tab, with one `DELETE` each and no question. Before, these closes only dropped the tab and left the shell alive (`close_terminal_tab` in `panel/terminal.rs`).
- A terminal that has ended, and a viewer who cannot edit, close the tab on this client only.
- The tab closes when the client gets `TerminalExited` with reason `Exited` (Ctrl-D, `exit`) or `Closed` (a close on another client). The other reasons (timeout, runner restart, executor lost, session archived) keep the tab and show the reason.
- `refresh_terminals` closes the tab of a terminal that the server list no longer has (an exit that the client missed while it was away).
- The "+" menu order is now: Files, Terminal, "Terminal on <runner>" for each online runner, Side chat. The list of terminals without a tab is gone (`Terminals::reopenable` is removed). `reopen_terminal` stays for `mod+j`.
- The server relay needed no change: `finish` in `crates/perry-server/src/api/terminals.rs` sends `TerminalExited` to each watcher, for home and executor terminals. Each open tab watches its terminal. Tests for the shell kill exist: `close_and_session_close_end_the_shell` (runner) and `terminal_open_input_replay_and_close` (executor). The runner sends `Exited` only after it reaps the shell, so the event proves that the process ended.
- Tests (GPUI): exit closes the tab; a close on another client closes the tab; a missed exit closes the tab after a refresh; "Close all" ends all shells without a question; the menu order and the removed list. I added `forget_terminals` to the UI fixture.
- Change in a file that WI-098 owns: only `panel/terminal.rs` (close, exit and refresh code) and `panel/terminal/tests.rs`.

What I did not do:

- No server, runner or executor change, and no new process-death test (the existing tests cover it).
- No live check in Chrome.

Checks: root `cargo fmt`, `clippy` and `cargo test --no-fail-fast` pass, and `ui/` `fmt`, `clippy` and `cargo test` pass. A full `scripts/check-all.sh` run stopped at `the_real_executor_enrolls_connects_and_runs_a_command` (a 3 s timeout) twice, because the machine load was above 100. The test passes alone. I ran the later steps by hand. I did not run the wasm check of `perry-web` (the change does not touch it).

A review (codex) found two items. I fixed one: a refresh no longer drops a tab whose exit event already came (the reason text stays). The other is open: a shell that exits between the terminal list and the watch call gives a watch error, not an exit event, so the tab stays until the next refresh. See Follow-ups.

The side chat tests now wait for the runner entry, because the runner entries load after the menu opens and move "Side chat" down.

For the orchestrator, check in Chrome on the local stack:

1. Open a terminal tab, press Ctrl-D: the tab closes at once. Do the same on a "Terminal on <runner>" tab.
2. Open a terminal tab, close it with "x" and confirm: the tab closes, and `GET /api/v1/sessions/{s}/terminals` no longer lists it.
3. Open two terminal tabs, use "Close all" from the tab menu: both tabs close, and the list is empty.
4. Open the "+" menu: Files, Terminal, Terminal on <runner>, Side chat. No "Terminal N" entries.
5. With two clients on one session, press Ctrl-D in one: the tab closes in both.

### Orchestrator check (2026-11-30)

- Chrome, desktop, after the redeploy of `main`: the "+" menu reads Files, Terminal, Terminal on linux, Terminal on windows, Side chat (the offline `mac` is not listed, and the old "Terminal 6" and "Terminal 8" are gone from the menu). Ctrl-D in "Terminal on linux" closed the tab, and the terminal list API no longer had it. The "x" on a home terminal asked "The shell is still running and it will end"; "Close terminal" removed it from the list. Ctrl-D also closed a tab at 390 px with touch.

## Follow-ups

- WI-097 (panel tab sync) can drop its "terminal tabs are not stored" rule only after it checks that a stored terminal tab for an ended terminal is removed.
- A `watch` of a terminal that no longer exists should close the tab (it gives an error now, with no exit event). Close the small race between the list and the watch call.
