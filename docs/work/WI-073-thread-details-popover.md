# WI-073: Thread details popover

- Status: in-progress
- Wave: 20
- Depends on: WI-068, WI-071
- Path: `ui/perry-ui/src/views/shell.rs` (title bar), `ui/perry-ui/src/views/session/mod.rs` (header), `ui/perry-ui/src/views/session/parity_view.rs`, `ui/perry-ui/src/views/panel/` (remove the Children tab), new `views/session/details.rs`
- Branch: ssttevee/thread-details-popover

## Goal

Move the session header into a thread details popover, as in T3 Code. See `docs/design-v5.md` section 4. Read the T3 Code files that section 4 names first.

## Scope

- Remove the bar under the title (status, Rename, Archive, More), the title bar "Side chat" button, the "Copy last answer" action and the panel "Children" tab.
- A "Thread details" button in the title bar opens the popover (title and rename, status, model; project, worktree, branches, git status; parent; children list that scrolls; linked threads if WI-072 merged; actions by role; Archive and Delete with a confirm).
- The title bar shows no worktree or git text now (this fixes the phone overlap).
- On a phone, the popover is a full-width sheet.
- A viewer sees no write actions.

## Acceptance criteria

- GPUI tests: open and close (button, Escape, outside click); the children list scrolls with 50 children; a click on a child opens its tab; a viewer sees no write actions; the Children tab is gone; the panel "+" menu still makes a side chat.
- `ui/` passes fmt, clippy and tests.
- A Chrome check by the orchestrator at desktop width and 390 px.

## Log

## Follow-ups
