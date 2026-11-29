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

## Follow-ups
