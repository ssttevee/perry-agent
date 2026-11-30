# WI-079: Right panel and title bars

- Status: in-progress
- Wave: 21
- Depends on: —
- Path: `ui/perry-ui/src/views/panel/`, the title bar in `ui/perry-ui/src/views/shell.rs`, `ui/perry-ui/src/views/session/details.rs`, `ui/perry-ui/src/widgets/schema_form.rs`
- Branch: `ssttevee/right-panel-title-bars`

## Goal

The right panel and title bar changes. See `docs/design-v5.md` section 13.2.

## Scope

- No children list in the panel "+" menu.
- An empty panel shows the actions (Files, Terminal, Side chat) as large buttons in the middle.
- The chat title bar and the panel tab bar have the same height.
- The title bar panel button hides while the panel is open.
- No icons on the four tab menu items.
- No "Project" heading in the thread details popover.
- "+ Add item" and "+ Add entry" in the settings form focus the new input.

## Acceptance criteria

- GPUI tests: the "+" menu items; the empty panel buttons open each tab kind; the two bar heights are equal (compare the bounds); the panel button is gone while the panel is open and back after "x"; the tab menu has no icons; the popover has no heading; the new input has the focus.
- `ui/` passes fmt, clippy and tests. A Chrome check by the orchestrator at desktop and 390 px.

## Log

Plan (codex child, design): drop the children list from the panel "+" menu; reuse the action handlers for large buttons in the empty panel; set the tab bar height to `TOP_BAR_HEIGHT`; render `panel-toggle` only while the panel is closed; remove the icons from the four tab menu items; remove the "Project" section heading; after an add, focus the first input of the new item or entry. Test each item with debug bounds and focus handles.

## Follow-ups
