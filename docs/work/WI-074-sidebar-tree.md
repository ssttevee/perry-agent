# WI-074: Sidebar: fixes, tree view, thread menu

- Status: done
- Wave: 20
- Depends on: WI-068, WI-071
- Path: `ui/perry-ui/src/views/sidebar/`, `ui/perry-ui/src/model/mailbox.rs`, new tree model and view, `crates/perry-client-core` (only for the workspace project bug, if the cause is there)
- Branch: ssttevee/sidebar-tree-thread-menu

## Goal

Fix the sidebar bugs, add the tree view and the thread right-click menu. See `docs/design-v5.md` section 5.

## Scope

- Section 5.1: the Unsettle button layout, the Settle button at the age / "Done" place, clear the selected thread on a workspace switch, the projects of a new workspace with no runner (find the cause and write it in the log), "Manage projects…" in the project filter.
- Section 5.2: the tree view with activity dots, the view toggle (kept in local settings), search and filter in both views.
- Section 5.3: the thread menu (Rename, Filter, Settle / Unsettle, Archive, Delete with a confirm) with the WI-068 context menu widget, also on long press.

## Acceptance criteria

- Model tests: the tree build (nesting at depth 3, sort order, search shows the ancestors), the dot state for each activity state.
- GPUI tests: the toggle, expand and collapse, each menu action, the workspace switch clears the selection, a new workspace shows no foreign projects.
- `ui/` passes fmt, clippy and tests.
- A Chrome check by the orchestrator.

## Log

### Plan (codex design child)

- Find the cause of the project bug, fix the draft and clear the view on a workspace switch.
- Put the age and the button in one fixed slot (20 px) that both rows share.
- Add `model/tree.rs` (build, sort, search, dot state) and `views/sidebar/tree.rs`.
- Add a menu module that uses `widgets::context_menu` for both views.
- Add `delete_session` to client core (it did not exist), and a DELETE route to the fixture.

### What I did

- Unsettle and Settle buttons: one `action_slot` (20 px, `relative`) holds the age or status text and the button. The button is `absolute top_0 right_0 h_full`, so it is at the place of the text and inside its row. On a touch device the button always shows and the text is hidden. The old button had no `top`, so it started at the text top and ran 4 px below a 16 px text line in the 36 px slim row.
- Workspace switch: the switcher calls `pick_workspace`. It calls `clear_main_view` (open thread, draft and the saved "back" view). `follow_session` (a thread that opens in another workspace) still calls `set_workspace` and keeps the thread.
- Project bug, cause: it was not in client core. The server and `ClientStore::projects` are right, and `workspace_projects` filters by workspace. After a switch the old thread stayed open. `open_draft_now` took the project of that thread as the draft project and then skipped `DraftPane::set_workspace` because a project was set. So the draft showed the projects of the old workspace (a new workspace has none, so the list looked like the old one). The fix: the switch clears the thread, and `open_draft_now` ignores the project of an open thread of another workspace. Client core is changed only for the new `delete_session`.
- Tree view: `model/tree.rs` builds projects, threads and children. Order: projects by name (Chats last), threads newest activity first, children oldest first. A search keeps the matches with their ancestors (a project name that matches keeps all its threads). Empty projects show when there is no search. Archived threads are left out. The dot state: running (accent, pulses with the one-second clock tick), waiting (amber), error (red), unread (filled accent), idle (dim hollow), settled (no dot, dim text). Expand state is in memory (threads closed, projects open); a search opens all rows. An expand loads the missing children with `load_children`. A search loads the missing children of all threads once, so that it finds children that no one expanded.
- View toggle: a button in the header (local setting `sidebar.tree_view`). Search (Enter opens the first match), project filter and the settle buttons work in both views.
- Thread menu (`views/sidebar/menu.rs`): Rename, Filter, Settle or Unsettle, Archive, Delete. Right-click and long press, in both views and in all mailbox rows. Archive and Delete ask first (`ConfirmDialog`, new `cancel_label`). The Archive text says that an archive is final. Delete calls the new `Store::delete_session`: the server answers 409 for a thread that is not archived, so the store archives first and then deletes. Filter is the orchestrator reading: it sets the sidebar filter to the project of the thread (a chat sets "Chats").
- "Manage projects…" is the last entry of the project filter. It opens Settings > Workspace > Projects of the current workspace.
- New icons: pencil, archive, trash-2, list-tree, list (Lucide, ISC).

### Tests

- Model: nesting at depth 3, sort order, search with ancestors, filter and archive, no foreign workspace, dot state of each activity state, settled thread.
- GPUI (`sidebar/tests.rs`): button bounds inside the rows, the switch clears the thread and shows only the new projects, the draft after a switch, the toggle and its setting, expand and collapse (thread and project), search and open in the tree, each menu action (Rename dialog, Filter, Settle, Unsettle, Archive with confirm and cancel, Delete with confirm), "Manage projects…", a switch from the settings.

### Review (codex child)

- Search missed children that no one had expanded: fixed (`load_missing_children`).
- A switch from the settings kept the "back" view: fixed (cleared).
- `remove_session` kept grandchildren, marks and views: fixed (it removes the subtree).

### What I did not do

- No Chrome check (the orchestrator does it). The pulse is a one-second blink, not a smooth animation.
- The tree does not load children for a thread that the user has not expanded and that no search needs.
- The Settle button in the tree row shows on hover only (the mailbox rows too); touch devices show it always.

### Orchestrator check (2026-11-29)

Chrome, local stack, 1280x800, dark theme:

- The tree toggle shows projects, threads, children, dots and ages. A chevron expands a thread to its side chat. Pass.
- A right-click on a thread opens Rename, Filter, Settle, Archive and Delete. The "Settle" button shows at the age place on the selected row. Pass.
- Problem: the "Hello" project count changed from 13 to 14 when a thread was expanded. The count seems to include the visible child rows. Added to the follow-ups.

### Orchestrator check at phone width (2026-11-30)

At 390 px with touch, each tree row shows "Settle" or "Unsettle" in place of the age all the time, so no row shows its age. This follows design-v5 section 5.1, but the list looks crowded. The long-press menu also has Settle. Asked the user.

## Follow-ups

- If WI-071 removes `archive_session(key, false)` or the restore calls, nothing here needs a change. Check `delete_session` still archives first after the WI-071 merge.
- A smooth pulse for the running dot (GPUI animation) when the web build allows it.
- A keyboard navigation of the tree rows (arrow keys, left and right to collapse and expand).
- The project count in the tree changes when a thread expands (13 to 14). Count only top-level threads, or say what the number counts (found in the orchestrator check).
