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

### Plan (codex/gpt-6.1-terra, high; summary)

- Model without GPUI: `model/files.rs` (tree with a state for each directory: unloaded, loading, loaded, error; expanded set; filter; truncated flag; visible rows; stale results are dropped by a generation number) and `model/file_diff.rs` (`parse_diff` into lines with kinds: header, hunk, context, add, delete, meta; old and new line numbers from the hunk headers; handles a truncated or malformed diff).
- View: one GPUI entity for the Files state of all sessions (async calls with `session_changes`, `session_files`, `session_file_content`, `session_file_diff`; stale answers are ignored). Loading, empty, error and truncated states show in the list that they affect.
- A change opens `PanelTab::File(path)` in Diff mode. A tree file opens in File mode. The toggle shows for a path that is in the changes list. A deleted file still shows its diff.
- Reload: subscribe to `ModelEvent::Session(key)`, read `SessionView.tools`, and compare the completed `edit`, `write` and `bash` call IDs with the last snapshot (failed calls too). The first snapshot is a seed, so old calls do not trigger a reload. `model/transcript.rs` is not edited.
- Text: a `uniform_list` with one fixed-height row for each line. Each row is a `SelectableText` that shares one `SelectionModel`. The line numbers are outside the selectable text. Copy uses `model::selection::copy_text` over all lines, also those outside the viewport.
- Tests: model tests (tree, filter, stale results, hunk numbers, malformed diff); GPUI tests with the fixture (changes, diff and file toggle, tree, too large, binary, copy, reload after a tool end).
- Risks: state setup in `PanelUi` (registration lines only); coalesced store events can hide a start and an end, so compare all completed IDs; a rename diff shows an add (the API takes no `old_path`).

