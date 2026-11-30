# WI-083: Title bar More menu and panel buttons

- Status: in-progress
- Wave: 22
- Depends on: —
- Path: title bar in `ui/perry-ui/src/views/shell.rs`, `views/session/details.rs`, the panel tab bar in `views/panel/`
- Branch: ssttevee/title-bar-more-menu

## Goal

Move the thread actions out of the details popover into a More menu, and align the panel buttons. See `docs/design-v5.md` section 14.2.

## Scope

- The details popover shows only information. Its actions move to a new "More" (ellipsis) button next to the details button, which opens a menu.
- "Go to parent" in the More menu of a child thread opens the parent.
- The panel "+" and "x" buttons have the same size, gap and right margin as the title bar buttons.

## Acceptance criteria

- GPUI tests: the popover has no action buttons; the More menu has the actions; Go to parent opens the parent; the panel buttons and the title bar buttons have equal bounds sizes and right margins.
- `ui/` passes fmt, clippy and tests. A Chrome check by the orchestrator at desktop and 390 px.

## Log
