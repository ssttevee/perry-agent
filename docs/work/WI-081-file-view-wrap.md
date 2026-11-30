# WI-081: File view word wrap

- Status: done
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

### Plan (codex, gpt-6.1-terra, high; summary)

- A `file.wrap` local setting (default on) and a "Wrap" toggle in the header.
- Each file tab has one `ListState` for the source and one for the diff, with one item for each line. An accepted load that changes the text resets the list.
- Wrap mode uses a GPUI `list` (variable height, lazy measure). No-wrap mode keeps the `uniform_list`. The Preview does not change.
- One `SelectableText` block for each original line, so a copy has no added line breaks.

### What I did

- `views/panel/file.rs`: `FileWrapSetting`, the "Wrap" toggle (shown in the Source and Diff modes, not in the Preview) and `wrapped_list`. The row has the gutters at the top and a text column that wraps (`flex_1`, `min_w_0`). The diff color is on the row, so it covers all rows of a line. The line number is on the first row only. The setting is read at each draw, so all tabs follow it.
- `views/panel/files.rs`: `file_list` and `diff_list` in `FileTab`. A failed reload keeps the old list.
- Tests (`views/panel/tests.rs`, 5 new GPUI tests): a long line wraps and the toggle turns wrap off and on (the setting changes); a selection over a wrapped line copies the original text; a long diff line wraps in one row; a 1 MiB file and a 1 MiB single line.

### Checks

- Performance (debug build, test platform): a file of 16,000 lines (about 1 MiB) opens in about 60 ms and the worst frame while it scrolls is about 10 ms. One line of 1 MiB is the worst case: the first draw takes about 1.3 s and later frames about 145 ms in a debug build. I did not measure a release build.
- `scripts/check-all.sh` passes (after the merge of `main`).

### Review (codex, gpt-6.1-terra, high)

- Fixed: a failed diff reload reset the wrapped list to zero rows while the old diff stayed.
- Fixed: the longest line was computed in wrap mode where it is not used.
- Not fixed: a second window does not redraw at once when the toggle changes in another window (the setting is read at the next draw). Follow-up.
- Not done: a test for a failed reload and for pointer selection over wrapped rows.

### What I did not do

- No Chrome check (the orchestrator does it).
- No wrap of the Preview (out of scope).

### Orchestrator check (2026-11-30)

Chrome, local stack, 1280x800: Source and Diff wrap long lines with one line number each, and the diff color covers the wrapped rows. The toggle turns wrap off. Bug: with wrap on, the text uses the UI font, not the code font. Sent back to the child.

### Orchestrator check of the font fix (2026-11-30)

Chrome, local stack, `main` 9ddd9ad: with Wrap on, the Diff view of `hamlet_gen_z.md` uses the monospace code font and wraps long lines with one line number each. Pass.

## Follow-ups

### Fix: font of wrapped rows (branch `ssttevee/file-wrap-font`)

- Bug found in the Chrome check: with wrap on, the text used the UI font. `List` of GPUI has no text style of its own, so `font_family` and `text_size` on it did nothing. The fix sets the code font, size and line height on the row (so the measure and the paint use it) and on a parent `div`.
- No GPUI test: the test platform has a fake text system with no font difference, and a test that I wrote passed also without the fix. The check is Chrome: wrap on and off must show the same font.


- Redraw other windows when the Wrap setting changes.
- A single line of 1 MiB is slow to lay out the first time. A cap for the wrapped length of one line can help.
