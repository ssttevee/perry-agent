# WI-082: Sidebar: menu, select mode, settled in tree, phone rows

- Status: done
- Wave: 22
- Depends on: —
- Path: `ui/perry-ui/src/views/sidebar/`
- Branch: `ssttevee/sidebar-menu-tree-mobile`

## Goal

Small sidebar changes from the third round. See `docs/design-v5.md` section 14.1.

## Scope

- No "Filter" item in the thread right-click menu in the tree view.
- Select mode ends when the last selected row is deselected.
- The tree hides settled threads by default, with a "Show settled" toggle in local settings. A settled parent with unsettled children stays.
- "Go to parent" in the right-click menu of a child thread.
- Narrow layout: no Settle button on rows; the age shows in its place. The long-press menu keeps Settle and Unsettle.

## Acceptance criteria

- GPUI tests for each scope item.
- `ui/` passes fmt, clippy and tests. A Chrome check by the orchestrator at desktop and 390 px.

## Log

### Plan (codex design child)

- Menu: Filter only when the tree view is off. "Go to parent" uses `open_session`, like a row click.
- Select: `row_clicked` and `prune_selection_keys` end the mode when the set is empty.
- Tree: `ShowSettledSetting` (`sidebar.show_settled`, default off). `build_tree` takes `show_settled`.
- Narrow: `action_slot` takes `narrow` and draws only the text.
- Three commits, each with its tests.

### What I did

- `menu.rs`: no "Filter" in the tree menu. A thread with a parent gets "Go to parent" (after Rename).
- `select.rs`: the select mode ends when the last row is deselected, or when the prune removes the last row (not while a bulk action runs).
- `model/tree.rs`: `hide_settled` removes settled threads with no visible descendant. A settled thread whose children are not all loaded stays. `model/mailbox.rs` has the new setting. The tree header has an eye toggle ("Show settled").
- `views/shell.rs`: one small hook, `narrow_layout()`. The mailbox cards, the settled rows and the tree rows show the text and no button in the narrow layout. The menu keeps Settle and Unsettle.
- Existing tests: menu item indexes in the tree view changed (no Filter). The filter test moved to the mailbox view.

### Review (codex review child)

- Narrow cards show the status text and not the age: not changed. The slot held the status text before (it shows the age for most states). The settled and tree rows show the age.
- "Expand all", then a collapse of one row lost the open state of hidden settled rows: fixed. The collapse uses the full tree.
- A search shows settled threads while the toggle is off: not changed on purpose. A search is an explicit request to find a thread.

### Checks

- New GPUI tests: tree menu and mailbox menu labels, Go to parent, select mode end, hidden settled and the toggle (kept in settings), narrow rows at 390 px and the menu. New model tests for `hide_settled`.
- `scripts/check-all.sh` passed. Not done: the Chrome check at desktop and 390 px (the orchestrator does it).

## Follow-ups

- WI-085 changes the narrow sidebar into a full-screen view. Check that `narrow_layout()` still matches the window width there.
- A "Show settled" state is not shown for the mailbox (it has its own Settled shelf).

### Orchestrator check (2026-11-30)

Chrome, LAN stack, desktop 1280 px and 390 px with touch: pass.

- The tree right-click menu of a child thread has Rename, Go to parent, Settle, Select, Archive and Delete. It has no Filter.
- Select, then a click on the only selected row: the select mode ends.
- The eye toggle shows in the tree header. At 390 px the rows show the age and no Settle button. A long press opens the menu with Settle.
