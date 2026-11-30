# WI-079: Right panel and title bars

- Status: done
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

### Done

- Panel "+" menu: no children list and no separator. It keeps Files, Terminal, the terminals that the user can open again, and Side chat. I kept the "reopen terminal" items, because they are the only way to open a closed terminal that the server still runs. Remove them if the user does not want them.
- Empty panel: `render_empty_panel` shows large buttons Files, Terminal and Side chat in the middle. They use the same capability checks as the "+" menu.
- The panel tab bar uses `TOP_BAR_HEIGHT` (52 px), so the two bottom borders are on one line.
- The title bar panel button (`panel-toggle`) shows only while the panel is closed.
- The four tab menu items have no icon.
- The details popover has no "Project" heading (the "Project" row stays). The section heading now has a debug selector.
- Settings form: "+ Add item" and "+ Add entry" focus the first input of the new value, in layout order (`focus_new_input`).

### Review

Codex review (gpt-6.1-terra, high), three findings, all fixed: (1) the focus took the shortest key, not the first input in layout order: now it uses the order of `collect`; (2) a new empty map (its `@new` input) was not found: the filter includes it; (3) the empty panel test checked only Files: it now compares the Terminal and Side chat buttons with the "+" menu.

### How I checked

- Tests (`ui/perry-ui`): bar heights and bottom lines are equal; the panel button is gone while the panel is open and back after "x"; the empty panel buttons (Files opens the tab; Terminal and Side chat follow the "+" menu); no child entry or separator in the "+" menu; the tab menu items have no icon; no "Project" heading; the focus moves to the new list item. Old tests of the children entries changed (`delegate_tests`, `side_chat_v2_tests`).
- `ui/` fmt, clippy and tests pass (491). `scripts/check-all.sh` passes. I merged `main` (clean) and ran it again.

### Not done

- No click test of the Terminal and Side chat buttons (they follow the "+" menu code).
- No focus test for a map entry: the only map in the fixture schema has a select value, which has no text input. The code focuses a text input of the new entry when it has one.
- No Chrome check (the orchestrator does it).

### Orchestrator check (2026-11-30)

Chrome, local stack, 1280x800, `main` cacacd8: the panel button is hidden while the panel is open; the title bar and the tab bar have one bottom line; the tab menu items have no icons; "Close all" leaves an empty panel with large Files, Terminal and Side chat buttons in the middle; the "+" menu has only those three items (no closed terminals existed). Pass.

## Follow-ups

- A map entry with a select value has no input to focus. Decide if the select must take the focus.
- Terminal and Side chat button click tests for the empty panel.
