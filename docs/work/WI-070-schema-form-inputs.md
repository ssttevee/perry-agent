# WI-070: Schema form inputs and clearable search

- Status: in-progress
- Wave: 19
- Depends on: —
- Path: `ui/perry-ui/src/widgets/schema_form.rs`, `ui/perry-ui/src/model/schema_form.rs`, `ui/perry-ui/src/widgets/input.rs`, the search fields that use the input widget
- Branch: `ssttevee/schema-form-clearable-search`

## Goal

Show the JSON values of the pi settings form and the extension options as inputs (`docs/design-v5.md` section 3). Add a clear button to all search fields (section 10).

## Scope

- Objects with `properties`: groups of rows. Arrays: one row for each item with "x", a "+" button, and up and down buttons for arrays of objects. Maps (`additionalProperties`): key and value rows with "+" and "x". `enum`, `const`, simple `oneOf` / `anyOf`.
- "Edit as JSON" toggle on each complex value. The JSON text area only for schemas that the form cannot show, with the reason in a tooltip.
- Keep the current save, reset and validation behavior (layer values, revisions, the "forced" and "hidden" annotations).
- Clearable search: an option on the text input widget that shows an "x" at the right when the field has text; a click clears it and keeps the focus. Turn it on for all search fields (sidebar, settings, model selector, command menu, and others you find).

## Acceptance criteria

- Model tests with the real pi 1.7.0 schema (the keys that were JSON text areas before) and with a small extension schema: add, remove and move items, nested objects, maps, the round trip to JSON.
- GPUI tests: "+" adds an input, "x" removes it, the saved value is right; the search "x" clears the text.
- A Chrome check of the pi settings page (orchestrator).
- `ui/` passes fmt, clippy and tests.

## Log

## Follow-ups
