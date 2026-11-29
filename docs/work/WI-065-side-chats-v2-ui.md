# WI-065: Side chats v2 UI

- Status: in-progress
- Wave: 17
- Depends on: WI-061, WI-066
- Path: `ui/perry-ui`, `ui/fixture`
- Branch: ssttevee/side-chats-v2-ui

## Goal

Show merge back and the side chat context in the UI, and fix the small side chat UI findings. See `docs/design-v4.md` sections 5.4 and 5.5.

## Scope

- "Merge back" in the side chat tab header; off with a reason when a rule fails; an error message on 409.
- The parent prompt box chip "Context from <side chat title>" with "x" (cancel) while a merge is pending. After a failed delivery the chip stays with the text "The context was not sent. It will go with the next prompt." A steer or follow-up while pending shows the rule.
- Rows for the custom types `perry-side-chat-context` and `perry-merge-back` (collapsed, click to open), through the WI-061 custom message hook.
- The "+" menu: a separator between the actions and the children; side chat titles. The Children tab says "idle" for an idle side chat.
- `/side` in the command menu if WI-061 did not add it.

## Acceptance criteria

- GPUI tests with the fixture: merge back (enabled and off), the chip and cancel, the two rows, the menu separator, "idle".
- `ui/` passes fmt, clippy and tests. The orchestrator checks it in Chrome with `strata`.

## Log

### Plan (codex gpt-6.1-terra, high, role design)

- The server is the authority for the merge rules. The UI checks what the snapshot shows (side chat idle or stopped, parent idle or stopped, no pending merge of another side chat) and shows the server text on 409.
- "Merge back" goes in the side chat tab bar (`render_delegate_bar`) with a disabled state and a reason in a tooltip (no tooltip exists in `ui/`: add a small one). The parent comes from `parent_session_id`.
- The chip is in `merge_chip_slot`. The "x" calls `Store::cancel_pending_merge`. The pane remembers a prompt that it sent with a pending merge. When the turn ends and the same merge is still pending, the chip adds "The context was not sent. It will go with the next prompt."
- Steer, follow-up and Alt+Enter are blocked while a merge is pending. The draft stays and the pane shows the rule.
- Custom rows: a `match` in `render_custom_message` for the two types. Title from the snapshot (parent title; side chat title by `details.side_chat_id`).
- "+" menu separator, "idle" in the children tab, trim of the title in the server (with a test). `/side` already exists.
- Tests: GPUI tests with the fixture for each item.

### Review (codex gpt-6.1-terra, high, role review)

Fixed:

- P1: the "not sent" note came from state in the pane, so a reopened pane or another client lost it. The check now uses only the session: a turn of the parent ended after `pending_merge.created_at` and the merge is still pending (`delivery_failed` in `model/merge.rs`).
- P2: a parent turn that ended in `Error` showed no note. Only a running parent hides it now. Test added.
- P2: the fixture refused a stopped side chat or parent. It accepts `idle` and `stopped`, like the server.

Not changed: none open.

## Follow-ups
