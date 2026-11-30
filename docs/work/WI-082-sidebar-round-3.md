# WI-082: Sidebar: menu, select mode, settled in tree, phone rows

- Status: in-progress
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
