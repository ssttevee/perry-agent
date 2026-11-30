# WI-080: New session view and message actions

- Status: in-progress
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

## Follow-ups
