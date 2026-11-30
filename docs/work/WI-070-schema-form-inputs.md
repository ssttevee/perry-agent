# WI-070: Schema form inputs and clearable search

- Status: done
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

### Plan

Codex (gpt-6.1-terra, design role) gave this plan. I followed most of it.

- A recursive `Node` in `model/schema_form.rs` (`Bool`, `Select`, `Number`, `Text`, `Object`, `Array`, `Map`, `Union`, `Json(reason)`). `FieldKind::Tree(Node)` replaces `StringList`. Plain `FieldKind::Json` stays for "Other keys".
- Typed path steps (`Seg`) and one `apply` function with the edits `Set`, `Remove`, `Push`, `Insert` and `Shift`. The form state keeps one edit for the whole field value, so a move or a remove never leaves an old index edit.
- The widget keeps one `TextInput` for each text, number or JSON node. The key is the field key plus a JSON pointer. After add, remove, move or a type change the inputs of the field are made again.
- The plan wanted a map key rename. I did not do it: a key is a label, and a new entry uses a "new key" input and "+". A rename is "x" and a new entry.

### Review

Codex (gpt-6.1-terra, review role) found two high and two medium findings. All are fixed.

- High: a slot that was reused after a union change kept its old role. `sync_field` now makes the slot again when the role differs.
- High: "+" removed the invalid text of other rows. An add at the end (list or map) now keeps the messages. Remove, move and type change still clear the messages of the field, because the inputs change place.
- Medium: a union of two variants for the same value type (for example two objects) could not pick the second variant. `node_of` now makes such a union a JSON editor, with the reason in the tooltip.
- Medium: an object with fixed keys and free keys hid the free keys. It is a JSON editor now.

### Done

What I did:

- Clear button: `TextInput::clearable()` shows "x" at the right when the field has text. A click clears the text, keeps the focus and sends `Changed`. It is on for the sidebar (sessions, workspaces, projects), the settings workspace switcher, the model selector, the file filter and the schema form search. Only one line changed in each of those files.
- Schema form: lists, maps, objects (nested) and unions of the pi settings and the extension options show as inputs. A list has one row for each item, "x", and "+ Add item". Lists of objects have up and down buttons. A map has a row for each entry with "x", and a "new key" input with "+ Add entry". A union has a type select (chips) and then the input of the chosen type. `enum` and `const` stay selects. A map is `additionalProperties` with a schema, or `patternProperties` with the single pattern `^.*$` (this is how pi 1.7.0 writes maps).
- "Edit as JSON" / "Edit as form" on each list, map and object. The toggle is off while the JSON text is not valid. A value of the wrong type for the schema shows as JSON. A schema that the form cannot show is a JSON text area with the reason in a tooltip.
- Same save, reset, forced, hidden, dirty and invalid-text behavior as before. A joined list (`extensions`, `skills`, ...) edits only the list of this layer; the note under the row shows the list of the layer below. An empty text of a text or number input in an object removes the key; in a list it keeps an empty item.
- With the real pi 1.7.0 schema no field is a JSON editor now. Before, these keys were: `packages`, `skills`, `quietStartup`, `httpIdleTimeoutMs`, `websocketConnectTimeoutMs`, `fullscreenWheelScrollLines`, `terminal.hyperlinks`, `terminal.trueColor`, `extensionChangelogVersions`, `modelThinkingLevels`, `compaction.modelOverrides`, and the string lists.
- Tests: model tests (real pi schema mapping, extension schema, ref cycle, JSON fallback with reason, add, remove, move, nested paths, maps, round trip, pointer escapes), GPUI tests with real clicks (list "+" and "x" and the saved file, list of objects, map add and remove, union type select, switch between inputs and JSON), and a GPUI test of the clear button (shows with text, clears, keeps the focus).

What I did not do:

- I did not check the page in Chrome (the orchestrator does this). The layout of the new rows has only the 390 px draw test of WI-058.
- No GPUI test for an extension option with a list (the model test covers an extension-like schema). The fixture extensions have only flags and simple options.
- A list item that stays empty saves as `""`. The old text editor dropped empty lines.
- No key rename for a map entry (remove and add again).
- The clear button is not on the other single-line inputs (names, URLs, and so on), only on search and filter fields. The thread link selector and the command menu do not exist in this branch; they can call `.clearable()`.

How I checked:

- `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings` and `cargo test` in `ui/` pass.
- `scripts/check-all.sh` passes (see the last commit).

### Orchestrator check (2026-11-29)

Chrome, local stack (LAN URL), desktop width:

- The sidebar search "x" clears the text, and the field keeps the focus.
- Pi settings: "Enabled models" (list) adds an input with "+ Add item"; "Edit as JSON" shows `["strata/*", ""]`; "Model thinking levels" (map) adds a key with a level select; "Discard changes" goes back. Pass.
- Problem: "+ Add item" does not move the focus to the new input. Added to the follow-ups.

## Follow-ups

- Chrome check of the pi settings page and an extension page at phone and desktop width (orchestrator).
- Call `.clearable()` on the thread link selector and the command menu when they land.
- Map key rename and drop empty list items on save, if the user wants them.
- "+ Add item" and "+ Add entry" must move the focus to the new input (found in the orchestrator check).
