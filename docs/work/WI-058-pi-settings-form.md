# WI-058: Pi settings form (UI)

- Status: done
- Wave: 16
- Depends on: WI-056, WI-057
- Path: `ui/perry-ui`, `ui/fixture`
- Branch: `ssttevee/pi-settings-schema-form`

## Goal

Show the pi settings of the Instance and workspace layers as a form made from the pi JSON Schema. See `docs/design-v4.md` section 4 (UI).

## Scope

- A generic JSON Schema form widget (WI-059 reuses it): switch, select, number field with limits, text field, string list editor, JSON editor fallback with a parse check. Each row: title, description, default, Reset (remove the key from this layer), and a marker for the source of the value (Instance, this workspace, default).
- A search field.
- "Pi settings" pages in the workspace group and in the Instance group (admins). Hidden keys do not show; groups follow the `perry.group` annotation. Unknown keys of the layer file show in "Other keys" as JSON.
- Save writes the full `settings.json` of the layer through the config file API with `If-Match`; keep unknown keys; show the WI-049 conflict message on 412.
- The `warning` annotation shows under the page title.

## Acceptance criteria

- GPUI tests with the fixture: change a boolean, an enum and a number and save (the PUT body has the keys and keeps an unknown key); Reset removes a key; the source marker shows "Instance" for a global value; a 412 shows the conflict message; search filters rows.
- Unit tests for the schema to widget mapping (including `anyOf` of `const`).
- `ui/` passes fmt, clippy and tests. The orchestrator checks it in Chrome.

## Log

### Plan

Codex (gpt-6.1-terra, design role) gave this plan. I followed it.

- `model/schema_form.rs` has no GPUI. It has `Field`, `FieldKind`, `build_fields` (resolves `$ref`, maps `enum` and `anyOf` of `const` to a select, recurses into objects with `properties`), `FormState` (path edits on top of the layer file) and the parse helpers.
- `widgets/schema_form.rs` is the reusable form entity. The host gives fields, the layer file and the values of the layer below. The form does not save.
- `views/settings/pi_settings.rs` is the page. It loads the schema, the real `settings.json` and the Instance values, and it saves with `If-Match`.
- Nav entries: "Pi settings" in the workspace group (config edit right) and in the Instance group (admins).
- States: Loading, Ready, Saving, Failed, Unsupported (501), conflict (412).

### Review

Codex (gpt-6.1-terra, review role) found one P1 and two P2 findings. All are fixed.

- P1: after a save the form kept the saved edits. A later change of another user could be overwritten after a Reload. `FormState::commit` now drops the edits that the saved file holds.
- P2: text that is not valid (for example `[1,`) did not count as unsaved text. `SchemaForm::is_dirty` now includes it, so the unsaved-text guard works.
- P2: Reload removed text that is not valid. `set_fields` now keeps the inputs when the fields are the same, and keeps invalid text when they change.

Tests for all three are in `pi_tests.rs` and `model/schema_form.rs`.

### Done

What I did:

- A generic form (`widgets/schema_form.rs` and `model/schema_form.rs`). Controls: switch (`boolean`), select buttons (`enum`, `anyOf` of `const`), number field with limits (`integer`, `number`), text field, string list editor (one item on each line), JSON editor with a parse check (all other shapes). Nested objects with `properties` give one row for each property (title "Compaction · Reserve tokens").
- Each row: title, source marker (This workspace, Instance, Default), description, default, key, `warning`, Reset (removes the key from the layer) and a message for a bad value. A search field filters by title, key and description.
- The page `Pi settings` (`views/settings/pi_settings.rs`) in the workspace group (users with the config edit right) and the Instance group (admins). Hidden keys have no row. A forced key is read-only. Groups follow `perry.group`. Keys of the file that the schema does not know show under "Other keys" as JSON. Lists that join (`extensions`, `skills`, `prompts`, `packages`, `themes`) show the Instance list under the workspace row.
- Save writes the full `settings.json` (two-space indents, sorted top-level keys, final newline) with `ConfigWrite::Replace(revision)`, or `Create` when the file does not exist. It keeps all keys that the user did not edit. The 412 message shows with "Reload". Reload puts the edits on the new file. The pane guard counts unsaved form edits.
- The Instance page uses the schema of the workspace of the target (or the first workspace).
- Tests: 17 model tests (mapping, `anyOf` of `const`, the real pi 1.7.0 schema, nested edits, reset, null, rebase, commit, numbers, serialization) and 12 GPUI tests with the fixture (boolean, enum and number save with an unknown key kept; reset; source markers; 412 and reload; search; hidden and forced keys; bad number and bad JSON; unknown keys; string list; viewer and old runner; Instance layer; 390 px width).

What I did not do:

- No check in a real browser (the orchestrator does that).
- No "add a key" control for "Other keys". The raw editor in Config files stays.
- No test for a redacted Instance value, because the page reads the layer from the real file and shows the Instance values only as defaults (a redacted value shows an empty field).
- `manage_servers_keeps_the_workspace_and_instance_groups` (WI-056) failed one time in three full runs under load, and passes alone. It is an older test, and I did not change it.

### Orchestrator browser check (2026-11-29, Chrome, local stack)

- Workspace > Pi settings: the rows come from the pi 1.7.0 schema in groups (Model first). Source tags "Default" and "Instance" are right (`defaultModel` and `defaultProvider` come from the global layer). Notes show in orange.
- "Default thinking level" → "low", Save: "Pi settings saved."; the workspace `settings.json` became `{"defaultThinkingLevel": "low"}`; the row tag changed to "This workspace" with Reset. Reset and Save gave `{}` again.
- Phone width (390 px): the rows stack, and the controls go under the text.
- Small finding: "Cache warming" says "Global only" but shows on the workspace page (the annotation could hide or mark global-only keys on workspace pages).

## Follow-ups

For WI-059 (extension settings forms):

- Use `SchemaForm` (`widgets/schema_form.rs`): `SchemaForm::new(FormConfig, cx)`, then `set_fields(fields, window, cx)` (from `model::schema_form::build_fields(schema)`; set `group`, `warning` and `forced` yourself), `set_inherited(map)` for the values of the layer below, and `set_layer(map)` for the file. Listen to `FormEvent::Changed`. Read `to_text()` and `is_dirty()`, and call `commit_layer` after a save and `rebase_layer` after a reload.
- `PiSettingsView` is the pattern for load, save with `If-Match` and the 412 path.
- The nav has places for `Section::Extensions` (see the comments in `settings/mod.rs`).
- `FormState` writes the whole layer object. If an extension keeps its settings in a nested key, give `build_fields` the sub-schema and add the path prefix.
- The list editor has one item on each line. An object list (for example `packages` with `source` objects) uses the JSON editor.
