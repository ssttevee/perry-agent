# WI-032: Sidebar mailbox and workspace switcher

- Status: in-progress
- Wave: 9
- Depends on: WI-030, WI-042
- Path: `ui/perry-ui` (`views/sidebar/`, `model/`)
- Branch: ssttevee/implement-wi-032-sidebar-mailbox

## Goal

Replace the Tree, Active, Recent and Servers views of the sidebar with the workspace switcher, the header row and the mailbox. See `docs/design-v2.md` section 4.

## Scope

- Workspace switcher button and popover (section 4.1), with the current workspace kept in the local settings.
- Header row (section 4.2): search with keyboard highlight, project filter popover with multi-select, New session button (it opens the `Draft` route of WI-031).
- Mailbox (section 4.3): Active rows, Working and Settled shelves at the bottom, collapse state in the local settings, card and slim rows, Settle and Unsettle on hover, `mod+shift+s`, open next after settle, mark seen on open, "Show N more" for Settled.
- Keep the grouping, sorting and filter logic in `model/` without GPUI, with unit tests.
- Remove the old sidebar views and the code that only they use.
- `mod+n` opens a new draft.

## Acceptance criteria

- Model unit tests: group rules (working grace 2 s, `waiting_ui` in Active, settle then activity, auto-settle), sort orders, search, project filter.
- GPUI tests with the fixture: switch workspace, settle/unsettle, shelves collapse, search and Enter, project filter.
- `ui/` passes fmt, clippy and tests, and the wasm check.

## Log
