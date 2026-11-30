# WI-084: New session view selectors as dialogs

- Status: in-progress
- Wave: 22
- Depends on: —
- Path: `ui/perry-ui/src/views/draft.rs`, the project and branch pickers
- Branch: `ssttevee/new-session-selector-dialogs`

## Goal

Stack the new session selectors and open them as centered dialogs. See `docs/design-v5.md` section 14.3.

## Scope

- Project selector, Local / Worktree selector, branch selector in one column in the middle of the view.
- The branch selector is a button (Worktree mode only), not a text input.
- The project and branch selectors open a dialog in the middle of the window (like the rename dialog) with a search input that does not take the focus on open.
- The branch dialog uses the branch list API and accepts a typed name with Enter.

## Acceptance criteria

- GPUI tests: the order of the three controls; the dialogs open centered; the search input has no focus after open; a pick sets the project or the branch; Enter takes a typed branch name.
- `ui/` passes fmt, clippy and tests. A Chrome check by the orchestrator at desktop and 390 px.

## Log
