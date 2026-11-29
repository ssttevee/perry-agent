# WI-051: Side chat tab and children tab (UI)

- Status: in-progress
- Wave: 14
- Depends on: WI-047
- Path: `ui/perry-ui`, `ui/fixture`
- Branch: ssttevee/side-chat-children-ui

## Goal

Show side chats and the children of a session in the right panel. See `docs/design-v3.md` sections 5 and 6.

## Scope

- The "Side chat" button (session top bar and "+" menu) calls `POST /sessions/{s}/side-chats` and opens a `chat:<id>` tab with the transcript, a prompt box and "Open in main view".
- The "Children" tab kind: each child with its kind icon (delegate or side chat), title, status, model and age, running and finished; a click opens it in its tab.
- The sidebar card count from `Session.child_count` (replace the WI-036 count from known delegates).
- A child in the main view: no Archive of its own when the parent rules forbid it, and a link to the parent (WI-043 does this for delegates; extend it to side chats).

## Acceptance criteria

- GPUI tests with the fixture: open a side chat, send a prompt in its tab, "Open in main view", the children tab lists both kinds and opens one, the card count.
- `ui/` passes fmt, clippy and tests, and the wasm check. The web build works.

## Log
