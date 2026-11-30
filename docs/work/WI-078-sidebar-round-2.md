# WI-078: Sidebar: toggle place, expand all, resize, multi-select

- Status: done
- Wave: 21
- Depends on: —
- Path: `ui/perry-ui/src/views/sidebar/`, `ui/perry-ui/src/model/` (tree and mailbox models), the sidebar width code in `ui/perry-ui/src/views/shell.rs`, local settings
- Branch: ssttevee/sidebar-resize-multiselect

## Goal

The second round of sidebar changes. See `docs/design-v5.md` section 13.1.

## Scope

- The tree view toggle at the bottom right of the sidebar, on the Settings line.
- In the tree view, the filter button becomes an "Expand all / Collapse all" toggle.
- A sidebar width that changes with a drag of its right edge (as the right panel), with a minimum, a maximum, a kept width, and a double click for the default.
- Multi-select from the thread right-click menu ("Select"): check boxes, click and Shift-click, a bottom bar with "N selected", Settle, Unsettle, Archive, Delete (one confirm), Cancel; Escape ends it. Works in both views and with a long press.
- The tree project count counts only top-level threads.

## Acceptance criteria

- GPUI tests: the toggle place; expand all and collapse all; the drag changes the width and stays in the bounds; the width stays after a new window; select mode with click, Shift-click, each bulk action (the store calls), Cancel and Escape; the count.
- `ui/` passes fmt, clippy and tests. A Chrome check by the orchestrator.

## Log

### Plan (codex design child)

- Move the toggle and fix the count. Then expand all, then the width, then selection, then bulk actions.
- Keep the new code in `views/sidebar/` (`resize.rs`, `select.rs`). Change in `views/shell.rs` only the sidebar width, the drag wiring and the Escape step.

### What I did

- The view toggle is now at the bottom right, on the Settings line. The project count in the tree counts only top-level threads.
- In the tree view, the header button is "Expand all / Collapse all" (new Lucide icons). The mailbox view keeps the filter. "Expand all" sets a flag, so threads whose children load later also open. A click on one chevron while the flag is on turns the flag into an open set without that thread. "Collapse all" closes threads and projects.
- Sidebar width: local setting `sidebar.width` (default 256, minimum 200, maximum 480 and half of the window). A 4 px handle on the right edge, drag lifecycle as the right panel, and a double click goes back to the default. The narrow drawer keeps its fixed width and has no handle.
- Multi-select: "Select" in the thread menu (after Settle; Archive is now item 5 and Delete item 6). Check boxes in all rows of both views. Click toggles, Shift-click adds the range from the last plain click in the visible order. The bottom bar shows "N selected", Settle, Unsettle, Archive, Delete and Cancel. Archive and Delete ask once. Escape ends the mode (after dialogs and popovers). A workspace change ends it. Rows that leave the store leave the selection. The mode ends after an action.

### Review (codex child)

- Expand all missed children that load later: fixed (the flag).
- A slow bulk action could clear a newer selection: fixed (generation counter).
- Two bulk actions could race: fixed (`busy` disables the bar, the rows and Cancel).
- Parent and child in one Archive or Delete gave a false failure: fixed (children of a selected parent are not sent).

### Tests

- Model: the width limits.
- GPUI (`sidebar/tests.rs`): toggle place, count, expand all and collapse all, width drag, limits, kept width, new window and double click, select mode with menu, click, Shift-click, Cancel and Escape, the mailbox view and the workspace switch, each bulk action with the store calls, the confirm and its cancel.
- `scripts/check-all.sh` passes.

### What I did not do

- No Chrome check (the orchestrator does it). No test for the long press into "Select" (it uses the same menu code as the right-click). No test for the parent and child dedupe.
- Settle and Unsettle apply to all selected rows, also those already in that state.

### Orchestrator check (2026-11-30)

Chrome, local stack, 1280x800, `main` cacacd8: the view toggle is at the bottom right on the Settings line; the tree view shows the expand/collapse button; "Hello" counts 13 with a thread expanded. "Select" in the thread menu checks the row; a click and a Shift-click range gave "4 selected" with Settle, Unsettle, Archive, Delete and Cancel; Cancel ends the mode. A drag of the right edge from x=254 to x=380 made the sidebar wider. Pass. Note: the handle is 4 px wide, so it is hard to hit.

## Follow-ups

- A keyboard way to select (for example Space on a row) and "Select all".
- The tree does not load grandchildren before "Expand all" loads their parents.
- The sidebar drag handle is 4 px wide and hard to hit; make the hit area wider (the visible line can stay thin). Found in the orchestrator check.
