# WI-058: Pi settings form (UI)

- Status: in-progress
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

## Follow-ups
