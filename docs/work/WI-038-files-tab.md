# WI-038: Files tab

- Status: done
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

### Review (codex/gpt-6.1-terra, high)

- P2 refresh while a folder loads for the first time left an open folder empty: fixed. `FileTree::refresh` also requests open folders that are loading or failed. Test added.
- P2 the diff and the file shared one selection, so a copy could use the wrong line indexes: fixed. Each mode has its own selection. Test added.
- P2 a reload of the hidden mode cleared the selection of the visible mode: fixed by the same change.
- P2 a failed reload showed old text without a sign: fixed. A banner shows the error above the old text (file and diff).
- P3 closed tabs kept their state and loaded again: fixed. The close button calls `forget_file`, and a late answer for a closed tab finds nothing (`existing_tab`).

### Done

- Model (no GPUI): `model/file_diff.rs` (`parse_diff` with line kinds and old and new line numbers that follow the hunk counts, `text_lines`, `copy_lines`) and `model/files.rs` (`Loadable` with stale-answer drop, `FileTree` with lazy folders, filter, refresh and notes, `FileBody`, `ToolWatch`). 20 unit tests.
- Views: `views/panel/files.rs` holds `FilesPanel`, one entity for the window with the state of each session (changes, tree, filter field, open file tabs). The Files tab has the "Changes" and "All files" toggle, the refresh button, the `+N −M` counts, the lazy tree and the filter field. A click on a change opens the diff in a `file:` tab. A click on a tree file opens it in file mode. `views/panel/file.rs` draws the file tab: line numbers, monospace text, colored diff lines, the Diff/File toggle (only for a changed file), "File too large", "Binary file", error and truncation texts, a copy button and `Cmd+C`/`Ctrl+C`. The lines are rows of a `uniform_list` and blocks of the shared `SelectableText`, so the selection can cross rows. Long lines scroll sideways.
- Reload: `FilesPanel` listens to `ModelEvent::Session` and reads the tool calls of the session view. A newly ended `edit`, `write` or `bash` call (also a failed one) loads the changes again, and the open file tabs with them. `model/transcript.rs` is not edited.
- Registration in `views/panel/mod.rs`: the `files` field of `PanelUi`, `render_tab` takes the session key and the entity, `render_panel` takes `&mut self` (it makes the entity at first use), the `OpenFile` event opens the tab, and a close drops the state.
- Tests with the fixture (`views/panel/tests.rs`, 6 GPUI tests): changes list, open a diff, toggle to the file, the tree with lazy folders and the filter, too large, binary and a missing file, copy of a selection, a reload after a fake `bash` call, a selection for each mode and the state of a closed tab.
- One change to a test of WI-042: `the_panel_opens_closes_and_keeps_tabs_for_each_session` calls `allow_parking`, because the Files tab now sends a request to the offline server.

### Checks

- `PERRY_GIT_WORKAROUND=1 scripts/check-all.sh` passes (fmt, clippy, tests, wasm check).
- `ui/web/build-web.sh release` builds.
- The `perry-runner` test `echo_and_exit_code` failed once in a full run under load. It passed 3 times when run alone. This item changes no file in `crates/`.

### Not done

- No check in a real window or a real browser (no GUI access here). The look of the diff colors and the long-line scroll was not seen by eye.
- A tab character shows as the font draws it (no tab expansion), because the copy uses the same text.
- The selection does not scroll the list when the pointer leaves the view.
- The fixture diff has no space prefix on its context lines (a Rust string continuation removes it). The parser treats such a line as context, so the tests pass. The fixture is not changed.

## Follow-ups

- Expand tabs for display and map the selection offsets back for copy.
- Auto scroll while a drag selection leaves the list.
- Fix the context lines of the fixture diff (`ui/fixture/src/files.rs`).
- A diff of a renamed file shows an add, because `diff` takes no `old_path` (WI-037 follow-up).
- Syntax highlighting of the file text.

