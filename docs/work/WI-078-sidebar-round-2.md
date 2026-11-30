# WI-078: Sidebar: toggle place, expand all, resize, multi-select

- Status: in-progress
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

## Follow-ups
