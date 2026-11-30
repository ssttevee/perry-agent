# WI-081: File view word wrap

- Status: in-progress
- Wave: 21
- Depends on: —
- Path: `ui/perry-ui/src/views/panel/file.rs`, the file state in `ui/perry-ui/src/views/panel/files.rs`, `ui/perry-ui/src/model/file_diff.rs` (if needed), local settings
- Branch: `ssttevee/file-view-word-wrap`

## Goal

Wrap long lines in the file Source and Diff views. See `docs/design-v5.md` section 13.3a.

## Scope

- Wrap at the panel width in the Source view and the Diff view. One line number for each source line, on its first row. Diff colors cover all rows of a line.
- A "Wrap" toggle in the file tab header, kept in local settings, on by default.
- Selection and copy stay correct (copy gives the original lines).
- Performance for files up to the 1 MiB limit: rows have different heights now (the view uses `uniform_list` today). Measure rows lazily or cache the heights for each width.
- The markdown Preview (WI-077) does not change.

## Acceptance criteria

- GPUI tests: a long line wraps into more rows at a narrow width and keeps one line number; the toggle turns wrap off and the choice stays after a new window; a selection across a wrapped line copies the original text; a diff line keeps its color on all rows.
- A test or a measured check that a 1 MiB file opens and scrolls without a long frame (write the numbers in the log).
- `ui/` passes fmt, clippy and tests. A Chrome check by the orchestrator at desktop and 390 px.

## Log

## Follow-ups
