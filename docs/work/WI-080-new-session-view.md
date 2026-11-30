# WI-080: New session view and message actions

- Status: done
- Wave: 21
- Depends on: —
- Path: `ui/perry-ui/src/views/draft.rs`, `ui/perry-ui/src/views/session/` (`prompt_box.rs`, `fork.rs`, `find.rs`, `attachments.rs`), `ui/vendor/gpui_web` (drop path, if needed), `crates/perry-server` and `crates/perry-client-core` (only for a create request with files and no text)
- Branch: `ssttevee/new-session-message-actions`

## Goal

The new session view and message action changes. See `docs/design-v5.md` section 13.3.

## Scope

- The project selector and the Local / Worktree selector with the base branch input go to the middle of the new session view.
- The new session prompt box has the same controls as a session prompt box.
- "Fork from here" and "Edit and resend" are icon-only buttons with a tooltip.
- Ctrl-F and Cmd-F on macOS; a click in the transcript gives the pane the focus.
- A file drop does not type the file name into the prompt.
- A new session can start with files and no text.

## Acceptance criteria

- GPUI tests: the selectors are in the view, not in the prompt box; the prompt box controls of the draft and of a session are the same list; the icon buttons have tooltips; Ctrl-F opens the find bar on macOS; a transcript click then Cmd-F opens it; a drop adds a chip and no text; a draft with only a file sends.
- Server test if the server changes. `scripts/check-all.sh` passes. A Chrome check by the orchestrator.

## Log

### Plan (codex gpt-6.1-terra, high, role design)

- Move the project, mode and base input into a centered row in the empty state. Their popovers float above that row. The model and link popovers stay on the prompt card.
- Drop bug: `ClipboardItem::text()` of GPUI falls back to the file paths when the item has no string entry. `TextInput::paste_item` used it, so the web drop typed the names. Fix: take only the string entries.
- Files only: the client sends a default text (no server change, no protocol change).
- Tests: layout, popover place, drop, files-only send, Ctrl-F, click then find key, icon-only buttons.

### What I did

- Draft (`views/draft.rs`): the project chip, Local / Worktree chips and base input are in a centered row (`draft-setup`) under the empty-state text. The project and branch popovers float above that row. The prompt card has attach, link, model and send, as in a session.
- Fork buttons: icon only, the label is a tooltip (`session/fork.rs`).
- Find: `ctrl-f` is also bound on macOS (`views/mod.rs`). The transcript area takes the focus on any mouse down (`capture_any_mouse_down`), so the find key works after a click.
- Drop: the cause was `ClipboardItem::text()` of GPUI. It falls back to the file paths when the item has no string entry. `TextInput::paste_item` now takes only string entries. No change in `gpui_web`.
- Files only: decided on a client default text (`FILES_ONLY_PROMPT`, "Please review the attached files."). No server or protocol change. The send button is on when a file chip exists.
- Tests: `views/new_session_tests.rs` (layout, popover place, drop, files-only send), `find_tests.rs` (Ctrl-F, click then Cmd-F), `fork_tests.rs` (icon only).

### Review (codex gpt-6.1-terra, high, role review)

- P2: a popover over the centered row can reach above the window on a short window with a long list. Not fixed (the lists are limited to 200 px, so it needs a window shorter than about 600 px). Follow-up.

### What I did not do

- No Chrome check (the orchestrator does it). No test of the tooltip text (the test checks the button is narrow).
- The default text also goes back into the box when the first prompt fails.

### How I checked it

- New GPUI tests, and `scripts/check-all.sh`.

### Orchestrator check (2026-11-30)

Chrome, local stack, 1280x800: the new session view has the project, Local / Worktree and base branch row in the middle, and the prompt box has attach, link, model and send. The message actions are icons only (copy, fork, pencil). A synthetic file drop adds a chip and no text. Cmd-F after a click on transcript text opens the find bar. Pass.

Ctrl-F did not work in the web build on macOS: the binding had `#[cfg(target_os = "macos")]`, and a wasm build is never `macos`. The orchestrator removed the `cfg` (commit e2aee84).

## Follow-ups

- Limit the draft popovers by the space above the row on short windows.
