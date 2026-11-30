# WI-084: New session view selectors as dialogs

- Status: done
- Wave: 22
- Depends on: —
- Path: `ui/perry-ui/src/views/draft.rs`, the project and branch pickers
- Branch: `ssttevee/new-session-selector-dialogs`

## Goal

Stack the new session selectors and open them as centered dialogs. See `docs/design-v5.md` section 14.3.

## Scope

- Project selector, Local / Worktree selector, branch selector in one column in the middle of the view.
- The branch selector is a button (Worktree mode only), not a text input.
- The project and branch selectors open a dialog in the middle of the window (like the rename dialog) with a search input that does not take the focus on open.
- The branch dialog uses the branch list API and accepts a typed name with Enter.

## Acceptance criteria

- GPUI tests: the order of the three controls; the dialogs open centered; the search input has no focus after open; a pick sets the project or the branch; Enter takes a typed branch name.
- `ui/` passes fmt, clippy and tests. A Chrome check by the orchestrator at desktop and 390 px.

## Log

### Plan (codex gpt-6.1-terra, high, role design)

- Keep the selectors in `draft-setup`, now one centered column. The base input becomes a menu button that shows the base or "Base branch (default)".
- A dialog state (`Dialog::Projects`, `Dialog::Branches`) is separate from the model and link popovers. The dialog is an overlay in the pane, so `shell.rs` stays unchanged.
- The dialog has its own focus handle and key context. On open the dialog takes the focus, not the search input. A click on the input focuses it. Escape, Up, Down and Enter work from both focus states.
- The branch dialog asks `project_branches` on open and at each text change. A ticket drops old answers. Enter with no chosen row takes the typed name.

### What I did

- `views/draft.rs`: the three controls are in one column (project, Local / Worktree, branch). The branch button shows only in Worktree mode. The base is a `String`; the text input is gone.
- The project and branch dialogs are centered over the draft pane, with a dimmed layer. A click on the layer or Escape closes them.
- The search input does not take the focus on open. Opening no longer clears the search with a focus call.
- The branch dialog has a "Default branch" row that clears the base, and a note that Enter uses the typed text.
- The base resets when the project changes, because a branch of the old project may not exist in the new one.
- Tests: `new_session_tests.rs` (order, centered dialogs, no search focus, project pick), `prompt_popover_tests.rs` (branch dialog: list, keys, typed name, default row, Escape, layer click).

### Review (codex gpt-6.1-terra, high, role review)

- P1 fixed: a changed search kept the chosen row, so Enter could pick an old branch. A new query now clears the chosen row. A test covers it.
- P2 fixed: Up and Down skipped the "Default branch" row. The row is now part of the keyboard list. A test covers it.
- P2 not fixed: the project dialog has no keyboard selection (Up, Down, Enter). Follow-up.
- P2 not fixed: the dialog centers over the draft pane, not the window. It needs a shell overlay (`shell.rs`, out of scope). Follow-up.

### What I did not do

- The dialog is centered over the draft pane, not over the whole window (the rename dialog is a shell overlay). A change in `shell.rs` was out of scope.
- No Chrome check (the orchestrator does it).

### How I checked it

- `cargo fmt`, `cargo clippy --all-targets -- -D warnings` and `cargo test` in `ui/perry-ui`.

### Second pass (orchestrator follow-up)

- Merged `main`. The merged `main` did not compile its tests: `sidebar/tests.rs` called `test_toggle_sidebar`, which WI-085 removed. I removed that call (the narrow layout shows the thread list by default).
- The dialogs are now drawn by the shell (`shell.rs`, end of `render`) over the whole window, like the rename dialog. The draft makes the element (`DraftPane::render_dialog`), so its state, keys and picks stay in the draft. The dialog still takes the focus itself and not the search input.
- The project dialog has Up, Down and Enter. Rows: "No project (chat)" and the projects that the filter keeps. Enter with no chosen row keeps the dialog open.
- The chosen row scrolls into view in both lists (review finding). The "press Enter" note of the branch dialog is now below the rows.
- Tests: `DraftHost` in `draft_tests.rs` draws the dialog for drafts with no shell. New shell tests in `new_session_tests.rs`: the dialogs center over the window with the sidebar open, work at 390 px, and the project keys.
- Review (codex, high): one P2 (chosen row can be out of view) fixed. No other findings.

### Checks

- `scripts/check-all.sh` passes. No Chrome check (the orchestrator does it).

## Follow-ups

- `views::panel::tests::a_one_mebibyte_single_line_draws_in_wrap_mode` is timing dependent and failed once in a full run (576 ms). It passed on a rerun.

### Orchestrator check (2026-11-30)

`scripts/check-all.sh` passes on `main` after the merge of WI-082 to WI-085. Chrome, LAN stack, desktop 1280 px and 390 px with touch: pass.

- The project button, Local / Worktree and the branch button are in one column in the middle of the view.
- Both dialogs center over the whole window (the dialog center is at x = 640 of 1280 with the sidebar open). The search input shows its placeholder and no caret on open.
- Branch dialog: Down, Down, Enter picks `main`, and the button shows `main`.
- At 390 px, the branch dialog fits the window, and the hidden text input has `inputmode="none"` while the dialog is open, so no keyboard opens.
- Follow-up: when the dialog closes, the prompt box gets the focus again (`inputmode="text"`). On a phone this can open the keyboard after a pick.
