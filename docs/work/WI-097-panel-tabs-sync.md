# WI-097: Panel tabs shared by all users of a session

- Status: done
- Wave: 28
- Depends on: 096
- Path: `crates/perry-server`, `crates/perry-protocol` (event), `crates/perry-client-core`, `ui/perry-ui/src/model/panel.rs`, `ui/perry-ui/src/views/panel/`
- Branch: ssttevee/sync-panel-tabs-per-session

## Goal

See `docs/design-v6.md` section 11.3.

## Scope

- Server: a table for the panel tabs of each session (tabs as JSON, a revision), REST to get and put them with the known revision (409 with the current list on a conflict), and a WebSocket event `panel_tabs` to all clients that can see the session. Remove the row when the session is deleted. All users of the session share one list.
- UI: the tab list comes from the server. The local setting `panel.tabs` stays only as a cache for the first draw. The active tab, the width and the open flag stay local.
- A tab that points to a thing that is gone is removed (a closed terminal, a removed file, an archived side chat).

## Acceptance criteria

- Server tests: get, put, conflict, the event to all members that can see the session (and not to others), delete with the session.
- GPUI tests: a `panel_tabs` event changes the tabs; a local change sends a put; a conflict merges again.
- `scripts/check-all.sh` passes.
- Live check: two Chrome tabs (if possible, two users); a new terminal tab in one shows in the other; a close in one closes it in the other.

## Log

What I did:

- Protocol: `PanelTab` (`files`, `file`, `delegate`, `chat`, `terminal`), `PanelTabs {tabs, rev}`, `PutPanelTabs {tabs, rev}` and the event `ServerMsg::PanelTabs {session_id, tabs, rev}`.
- Server: migration `0016_session_panel_tabs.sql` (one row for each session, JSON tabs, a revision, removed with the session). `GET` and `PUT /sessions/{s}/panel-tabs` need the `View` right (a helper who only views can change the tabs too). A write with an old revision gets 409 with the stored list. One SQL statement checks the revision and writes. A write that changes nothing makes no new revision and no event. The event goes to the `workspace` and `session` topics, like `session_updated`, so only users with access get it.
- Terminal exit, once: `Registry::finish` is the one place where a terminal entry leaves the registry. For the reasons `Exited` and `Closed` it sends the session and terminal id to a channel. One server task (`pump_terminal_exits`) removes the tab, tries again after an error, and sends the event. The clients do not race to remove it. Other reasons (timeout, runner restart, executor lost, archive) keep the tab so that clients show the reason.
- A new terminal tab in a `PUT` must point to an open terminal of the session. The server checks before and after the write, so a terminal that ends between the two does not keep a tab.
- Client core: the store keeps the newest list of each session (`panel_tabs`, `load_panel_tabs`, `put_panel_tabs`), ignores a list with a lower or equal revision, sends `Change::PanelTabs`, and loads the known lists again after a reconnect.
- UI model (`model/panel.rs`): a local open or close changes the shown list and goes into a queue of operations (`TabOp::Add` and `TabOp::Remove`). A list of the server is the new base. The model plays the queue again on it. So a conflict never loses a tab that another user opened or closed. `next_put` makes one write at a time. A close that the server did already makes no write. The active tab, width and open flag stay local.
- UI views (`views/panel/sync.rs`): load on session open, apply `panel_tabs` events, send the writes, adopt a terminal tab from another user (the terminal list gives the view, and a terminal that the server does not have closes the tab), drop the view of a terminal whose tab went, and remove tabs of archived side chats and delegates (for all users).
- The local setting `panel.tabs` is only a cache for the first draw. The app never sends it to the server. The first list of the server replaces it. This means that tabs from before this change do not move to the server.
- The WI-096 follow-up (a watch error with no exit event): the server removes the tab on exit, and the event closes the view on each client, so the tab no longer waits for a refresh. The watch call itself still gives an error in that race (no change).
- Fixture (`ui/fixture`): the same endpoints and rules, the event, and `set_panel_tabs`, `set_panel_tabs_quiet` and `panel_tab_puts` for tests.
- Review (codex): four findings. I fixed three: a write answer that comes after its event now shows the list again; an old terminal list cannot close a tab that came while it was in flight; the exit removal on the server tries again. The fourth is open (see below).

Tests: protocol wire test; 6 server tests (`tests/panel_tabs.rs`: get, put, conflict, no access, event to members only, exit and close remove once, other reasons keep the tab, dead terminal not added, delete with the session) and a DB test; 2 client-core tests; 8 model tests; 6 GPUI tests (`views/panel/sync_tests.rs`: event changes tabs, one write with the revision, conflict plays again, terminal exit removes the tab once, terminal tab of another user, archived chat). `scripts/check-all.sh` passed (exit 0) before the last fixes and the merge of `main`. The final run after the merge of `main` also passed (exit 0).

Changes in files of other items (all small): `panel/terminal.rs` (WI-098 and WI-096 file: `Terminals::of_session`, the adopt and close step in `refresh_terminals`, the test module is `pub(in crate::views::panel)`), `panel/terminal/tests.rs` (helpers are `pub(in crate::views::panel)`), `shell.rs` (event, notifier channel, load on open), `store_model.rs` (`ModelEvent::PanelTabs`). I did not touch the settings, executor, touch or web host code. The migration number is 0016. `main` had no new migration when I merged.

What I did not do:

- A tab of a removed file stays in the shared list. The file tab only shows its error. There is no typed "not found" error in the file tab, and the server does not know the runner files. A user can close the tab.
- No ordering (drag to move) of tabs: the app has none. Adds go to the end.
- No live check in Chrome.

For the orchestrator, check in Chrome (two tabs, one user is enough; two users if possible):

1. Open the same session in two browser tabs with the panel open. Open "Files" in tab A: it shows in tab B. Close it in B: it goes in A.
2. Open a terminal in A: tab B shows a terminal tab with the same shell. Press Ctrl-D in A: the tab closes in both. `GET /api/v1/sessions/{s}/panel-tabs` shows rev +2 after the add and the exit (not +3).
3. Close a terminal tab with "x" in B: it closes in A, and the terminal list is empty.
4. Choose another active tab in A: B does not change its active tab.
5. Open two different tabs at the same time in A and B: both end in both lists.
6. Reload B: it shows the same tabs as A at once (cache) and then the server list.
7. With a second user who has the viewer role: the viewer sees the tabs and can open a file tab (it shows for the owner).
8. Archive a side chat that has a tab: the tab goes in both clients.

### Orchestrator check (2026-11-30)

- Chrome, desktop, two browser tabs (A and B) of the same user on the session "WI-092 executors live check", after the redeploy of `main`:
  - Files opened in A shows in B (`rev` 1). A terminal opened in A shows in B as a tab, and the active tab of B stays on Files (`rev` 2).
  - Ctrl-D in A closes the terminal tab in A and B. The revision goes up by one (`rev` 3): the server removed the tab once.
  - A terminal opened in B shows in A (`rev` 4). After a reload, B shows Files and the terminal again at once.
  - "x" and "Close terminal" in B closes the tab in A too (`rev` 5), and the terminal list API no longer has it.
- Not checked: two different users, the viewer role, and the archive of a side chat. The stack has only the user `alice` in the browser.

## Follow-ups

- Remove the tab of a removed file for all users. It needs a typed "not found" from the file read in the tab.
- The watch of a terminal that ended between the list and the watch call still gives an error in the terminal view (the tab itself now closes by the shared list).
- A migration to move old local `panel.tabs` tabs to the server is not planned.
