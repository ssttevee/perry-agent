# WI-076: Transcript: spacing, icons, find bar, link rows

- Status: done
- Wave: 20
- Depends on: WI-071, WI-072
- Path: `ui/perry-ui/src/views/session/transcript.rs`, `session/fork.rs`, new `session/find.rs`, `model/transcript.rs`, `ui/perry-ui/src/assets.rs` (icons), one mount point in `session/mod.rs`
- Branch: `ssttevee/transcript-find-link-chips`

## Goal

Small transcript changes, the find bar, and the rows for thread links and file attachments. See `docs/design-v5.md` section 9.

## Scope

- About 6 px between the user bubble and the copy and fork buttons.
- Icons: git fork for "Fork from here", pencil for "Edit and resend" (add the SVGs if they are not in the assets).
- Find bar: Ctrl-F (Cmd-F on macOS); highlights; "3 of 12"; Enter and Shift-Enter; Escape; the web app takes Ctrl-F before the browser; the search covers user and assistant text and expanded tool rows.
- `perry-thread-links` rows with link chips that open the thread.
- File chips in user messages (WI-071 metadata).

## Acceptance criteria

- Model tests: match search (case, many matches in one message, matches in a collapsed tool row are not counted until it opens, or are counted and the row opens; decide and write it).
- GPUI tests: Ctrl-F opens, Enter moves, Escape closes; a link chip click opens the thread; the spacing value.
- `ui/` passes fmt, clippy and tests.
- A Chrome check by the orchestrator, also that Ctrl-F does not open the browser find bar.

## Log

### Plan (codex design child, summary)

- Model: `model/find.rs` with `find_matches(transcript, expanded, query)`. Pane state in `session/find.rs`. Highlights go through `SelectableText` with `gpui::combine_highlights`. Scroll with `ListState::scroll_to_reveal_item`.
- Key: one `OpenFind` action on a `SessionRoot` context on the pane root, so each pane handles it when it holds the focus.
- Link chips from `details.links`. File chips from the prompt attachments.

### What I did

- Spacing: 6 px (`USER_ACTIONS_GAP`) between the user bubble and the action row.
- Icons: `git-fork` for "Fork from here" and `pencil` for "Edit and resend". Both SVGs were already in the assets.
- Find bar (`views/session/find.rs`, one mount point `render_find_bar` and one `key_context` and action in `session/mod.rs`):
  - Cmd-F or Ctrl-F opens the bar and focuses its field. The key works also when the focus is in the prompt box. Each pane (main, side chat tab, delegate tab) has its own state.
  - The field is `TextInput::single_line().clearable()` in capture mode. Enter goes to the next match, Shift-Enter to the previous one (new `NavKey::ShiftEnter` in `widgets/input.rs`, sent only in capture mode), Escape closes the bar and gives the focus back to the transcript. The count shows "3 of 12" and "0 of 0".
  - Highlights: all matches, and a stronger colour for the current one, in user and assistant text, open tool arguments, output and diffs, and open thinking rows.
  - The row of the current match scrolls into view. A clipped long user message opens first.
- Rule for collapsed rows (decided): matches in a collapsed work log, tool row, thinking row or side chat row are not counted. The search runs again when the user opens or closes a row. It never opens a row by itself.
- Web: no change to `gpui_web`. Its `register_key_down` calls `preventDefault` when an action handles the key, so the browser find bar stays closed while a Perry pane holds the focus. `PERRY.md` is not changed. If no pane holds the focus (for example the focus is in the sidebar) the browser find bar still opens.
- Link rows: `perry-thread-links` shows as "Linked threads" and a chip for each link (icon by kind, live title if the client knows the thread, dim when archived). A click sends `PaneEvent::OpenThread(key, kind)`. `PerryApp::open_thread` opens a top-level thread in the main view, a side chat in a chat tab and a delegate in a delegate tab. The panel panes forward the event. A message with no valid links keeps the old collapsed row.
- File chips (WI-071 merged into `main` before the end, so I did them): `Row::User` is matched to its prompt by text (the same sure match as the sender). The prompt `attachments` show as chips (icon, name, size) above the bubble. The block "Attached files:" is cut from the shown text, the copy text and the search (`without_files_block`; only for a message with files). A message with no sure match shows no chips and keeps its text.
- Tests: model (case, many matches, byte ranges, collapsed and open tool, thinking and diff rows, step and counter, link parsing) and GPUI (Ctrl-F opens, Enter and Shift-Enter move and wrap, Escape closes, no match, the gap value, chip click to the main view, chip of a side chat asks for a tab).

### Review (codex child, role review)

- P2: the find scroll reaches only the row, not a place inside a tall row or inside a scrolled tool output. Not fixed: GPUI gives no position of a text range in a list row without a larger change. Follow-up.
- P2: matches in the diff of an expanded `edit` row were skipped. Fixed: the diff lines are searched and highlighted (`Target::ToolDiff`). Test added.

### What I did not do

- No Chrome check (the orchestrator does it, also that Ctrl-F does not open the browser find bar).
- Find in the summary rows (compaction, branch summary) and in the live bash row.

### How I checked

- `cargo test` in `ui/perry-ui` for the new tests, and `scripts/check-all.sh` (see the last commit).

### Orchestrator check (2026-11-30)

Chrome on macOS, local stack, 1280x800, `main` e3e8430:

- Cmd-F with the focus in the prompt box opens the find bar. "nunnery" shows "1 of 2", both matches are highlighted, and the current match is brighter. Pass.
- Ctrl-F on macOS does nothing (the text goes into the prompt box). The user asked for "ctrl-f". Added to the follow-ups.
- A click on transcript text does not give the pane the focus, so Cmd-F after such a click does not open the bar.

## Follow-ups

- Find: scroll to a match inside a tall message and inside a tool output that scrolls.
- Find: take Ctrl-F also when no pane holds the focus (a shell-level binding that opens the find bar of the open thread).
- Bind Ctrl-F as well as Cmd-F on macOS, and let a click in the transcript give the pane the focus, so the find key works after it (found in the orchestrator check).
