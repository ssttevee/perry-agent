# WI-074: Sidebar: fixes, tree view, thread menu

- Status: in-progress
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

## Follow-ups
