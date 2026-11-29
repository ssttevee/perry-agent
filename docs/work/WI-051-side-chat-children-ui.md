# WI-051: Side chat tab and children tab (UI)

- Status: done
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

### Plan (codex gpt-6.1-terra, high)

1. Snapshot and card: keep all children in the snapshot (`server_children`), count the card from `Session.child_count`. Keep children out of the mailbox rows.
2. Children tab: `PanelTab::Children`, a list with kind icon, title, status, model and age. A click opens the child tab. "Children" and the short child list go into the "+" menu.
3. Side chat tab: `PanelTab::Chat(SessionKey)` with a session pane in a panel mode (no header, prompt box, bottom bar). One pane for each open tab, dropped on close. "Open in main view" goes through the unsaved-text guard.
4. "Side chat" in the top bar and the "+" menu: call `create_side_chat`, open the tab, show errors, allow one call at a time, hide it for archived sessions and children.
5. GPUI tests with the fixture; edge cases (failed load, missing child, parent switch during create, child archived while its tab is open).

### Done

- Snapshot: `ServerSnapshot.children` (was `delegates`) comes from `server_children`. `Snapshot::child`, `children_of` (newest first) and `delegates_of`. `any_session` finds side chats too.
- Card: `MailboxRow.children` is `Session.child_count` (the server value). The icon is `git-fork`. Children are never rows.
- Icons: `messages-square` and `git-fork` (lucide-static 1.84.0, ISC).
- `PanelTab::Chat` and `PanelTab::Children`. `views/panel/chat.rs`: the tab, `start_side_chat`, `can_start_side_chat` (a top-level session that is not archived, and the user can edit). `views/panel/children.rs` and `model/children.rs`: the list.
- `SessionPane::new_side_chat` (a panel pane with the prompt box and the bar). The model picker of WI-045 is part of this prompt box.
- "Open in main view" of a chat tab closes the tab and moves the unsent prompt text to the main prompt box. If the navigation does not happen (the guard of the settings), the tab stays.
- The create runs in the parent: the tab goes to the tab list of the parent, also when the user opened another session meanwhile. One call at a time (`side_chat_pending`). An error shows in the notice bar.
- "+" menu: "Side chat", "Children" and up to five children (the running ones first). The old `panel-menu-delegate-N` ids are now `panel-menu-child-N`. The shell and the menu load children with `load_children(parent, false)`.
- Main view of a side chat or delegate: no Archive, no settle key, "Open parent" (the WI-043 rule works for side chats, because it uses `parent_session_id`; a test covers it).
- Tests: model test for the rows, mailbox test for the server count, 2 GPUI tests (`views/side_chat_tests.rs`: button, tab, prompt in the tab, the parent does not get it, move to the main view with the text, no Archive, "Open parent"; the children tab with both kinds, the card count, a click on each row).

### Review (codex gpt-6.1-terra, high)

Fixed:

- The "+" menu could hide a running child behind five finished ones: running children come first now.
- A failed children call looked like an empty list: the tab shows the error ("Cannot load the children"), and a note above a list that can be old.

Not changed:

- A tab and a pane of a child that was deleted elsewhere stay until the user closes the tab (the pane holds the session). The tab shows "not available". The same is true for delegate tabs since WI-036. Follow-up below.
- No test for the error line and the menu order (view code only).

### Decisions

- A child (delegate or side chat) has no Archive of its own in the main view. The parent archives it, and the children list shows non-archived children only. A direct archive of a side chat stays possible through the API.
- The Side chat button uses the same right check as the terminal (`manage_content`).

## Follow-ups

- Remove the tabs and panes of children that the server deleted (a store event for removed sessions).
- A way to see archived children in the children tab (`load_children(parent, true)`).
- A check in Chrome by the orchestrator: the top bar button, the tab, the prompt box and the model picker in a narrow panel, "Open in main view", the children list, the card count (light and dark theme).
- Check with the real model that a side chat knows the parent conversation (WI-047 follow-up).
