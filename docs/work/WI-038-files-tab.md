# WI-038: Files tab

- Status: in-progress
- Wave: 9
- Depends on: WI-037, WI-042
- Path: `ui/perry-ui` (`views/panel/files.rs`, `model/`)
- Branch: ssttevee/implement-files-tab

## Goal

Add the Files tab and the `file:` tabs to the right panel. See `docs/design-v2.md` section 8.2.

## Scope

- The Files tab with "Changes" and "All files", the lazy tree with the filter field, refresh.
- The `file:` tab: read-only text with line numbers, the diff view with colored lines, the "Diff"/"File" toggle, the "too large" and "binary" states. The text can be selected and copied.
- Reload the changes when the session ends an `edit`, `write` or `bash` tool call.
- Keep the tree and diff parse logic in `model/` without GPUI.

## Acceptance criteria

- Model unit tests: diff parse into lines with kinds, tree state.
- GPUI tests with the fixture: changes list, open a diff, toggle to the file, the tree, too large and binary.
- `ui/` passes fmt, clippy and tests, and the wasm check.

## Log
