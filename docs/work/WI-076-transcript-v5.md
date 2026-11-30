# WI-076: Transcript: spacing, icons, find bar, link rows

- Status: in-progress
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

## Follow-ups
