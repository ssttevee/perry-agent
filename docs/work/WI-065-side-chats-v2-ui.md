# WI-065: Side chats v2 UI

- Status: done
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

### Done

- Server: `title_from_prompt` trims the space at the end of the 48-character cut (test `a_cut_title_has_no_space_at_its_end`).
- Model: new `model/merge.rs` (the rules of "Merge back", the chip text, `delivery_failed`, the row titles; unit tests). `ChildRow::status_text` gives "idle" for an idle side chat ("finished" stays for a delegate).
- Widget: a small tooltip (`widgets/tooltip.rs`, `tip`). A mouse hover or a long touch shows it.
- Side chat tab bar: "Merge back" (`views/session/side_chat.rs`). It is off, with the reason in a tooltip, when the side chat has no finished turn, the parent works, or another side chat has a pending merge. The server 409 text shows in the pane. After a merge the pane shows a notice.
- Parent prompt box: the chip "Context from <title>" with "x" in `merge_chip_slot`. After a turn of the parent ends and the merge is still pending, the chip adds "The context was not sent. It will go with the next prompt." The check uses only the session (`last_run_ended_at` later than `pending_merge.created_at`), so it survives a reload.
- Steer and follow-up (also Alt+Enter) are blocked in `send_prompt` while a merge is pending. The draft stays and the pane shows "Send a normal prompt to apply the pending context." The block is in one place, so the keys and the buttons share it.
- Rows for `perry-side-chat-context` ("Context from <parent title>") and `perry-merge-back` ("Context from side chat <title>"): collapsed, a click opens the text. They use the `render_custom_message` hook. A missing title has a fallback text.
- "+" menu: a line between the actions and the children (`panel-menu-separator`).
- `/side` was already in the command menu (WI-061). No change.
- Fixture: the side chat context message at the first run, the `perry-merge-back` message when a normal prompt delivers the merge, the word `nodeliver` in a prompt keeps the merge pending, the merge needs a finished turn and accepts `stopped`, and a real `created_at`.
- Tests: `views/side_chat_v2_tests.rs` (6 GPUI tests: merge off and on, cancel, 409 text, steer block, delivery with the row, context row, failed delivery note, separator, 390 px), unit tests in `model/merge.rs` and `model/children.rs`.
- Checks: `scripts/check-all.sh` and `ui/web/build-web.sh release` pass after the merge of `main`.

Not done:

- After a merge, the UI does not move the focus to the parent prompt box (T3 Code opens the parent). A notice tells the user instead.
- No live check on the local stack. No rebuild or deploy.

### Check for the orchestrator (Chrome, model `strata`)

1. Open a session. Press "Side chat". The tab bar shows "Merge back" (grey). Hover it: the tooltip says "Complete a turn in this side chat before you merge it back."
2. Send a prompt in the side chat. The first row is a collapsed "Context from <parent title>". A click opens the text. The title of the tab is the first 48 characters of the prompt, with no space at its end.
3. When the turn ends, "Merge back" is on. Click it. A notice appears. Open the main session: the chip "Context from <title>" is above the prompt box.
4. Press "x" on the chip: it goes. Merge again.
5. While the chip shows, start a long turn is not possible (a merge needs an idle parent). Send a normal prompt: the chip goes, and a collapsed row "Context from side chat <title>" shows after the user message. A click opens the text. The answer uses the side chat result.
6. Check the failed delivery only if you can stop the hook (for example a runner without the extension): the chip stays and shows "The context was not sent. It will go with the next prompt."
7. "+" menu: a line between "Files, Terminal, Side chat, Children" and the list of children.
8. "Children" tab: an idle side chat says "idle". A finished delegate says "finished".
9. Window of 390 px: the side chat tab bar shows the model, the status, "Merge back" and "Open in main view" in one line; the tooltip shows after a long touch.

### Orchestrator browser check (2026-11-29)

The check used Chrome on the local stack with `strata`.

- These pass:
  - the "Merge back" tooltip;
  - the context row "Context from WI-059 check";
  - the tab title from the first prompt;
  - "Merge back", the chip and delivery (the parent answer used the side chat result);
  - the "+" separator;
  - "idle" in the Children tab.
- Bug: the live "Working for Ns" row does not end when the turn has a custom message. This occurs in the side chat and in the parent. A reload fixes it.
- Bug: the side chat pane shows the forked parent history again.
- Bug: the notice "The context goes with the next prompt of the main session." stays after delivery.
- Bug: a long child title in the "+" menu is clipped with no ellipsis.
- These went back to the WI-065 child as fixes on a new branch.

### Orchestrator check of the fixes (2026-11-29)

All the fixes pass in Chrome with `strata`:

- The side chat shows only its own entries.
- The answer "apple, banana, cherry" shows that the side chat has the main session context.
- Both turns end with no reload. The turns have custom messages.
- The merge notice clears after delivery.
- A long title in the "+" menu ends with an ellipsis.
- The strip shows tokens after a turn.

The merge had one conflict in `ui/fixture/src/lib.rs`. The orchestrator kept the `push_entry` ids of WI-064, because they give each entry an id and a `parentId`.

## Follow-ups

- WI-062 (prompt images): the prompt box has a new first child, the merge chip (`merge_chip_slot` calls `render_merge_chip`). It is above the queue cards. The attachment slot and the `controls` list are unchanged. `send_prompt` in `views/session/mod.rs` now has an early return when a merge is pending and the behavior is not a normal prompt. Keep that check when you pass images to `store.send_prompt`. The tooltip helper `widgets::tip` is free to use for the attach button.
- A "focus the parent prompt box" step after a successful merge.
- The chip title comes from the snapshot, so it follows a rename of the side chat.
- The fixture side chat context text is fixed text, not the real block of the server.

## Fixes after the Chrome check (branch `ssttevee/wi-065-fixes`)

### Plan (codex gpt-6.1-terra, high, role design)

- Turn state: handle `agent_start`, `agent_end` and `turn_end` by `type` before the typed parse. Test in the client core and a GPUI test with a fixture turn that has a custom message.
- Forked history: `SessionView` keeps no entry ids, so cut the raw entries after `fork_entry_id` before `SessionView::from_entries`. If the id is missing, keep all entries (no silent cut).
- Merge notice: keep the side chat id with the notice and clear it when the parent no longer has that pending merge.
- Menu labels: a shrinkable label with an ellipsis.
- Stats: find why the refresh at pane start gives zero, and refresh when the session is ready.

### Review (codex gpt-6.1-terra, high, role review)

Fixed:

- P2: the merge notice stayed when the parent dropped the merge before the pane saw it. The notice now keeps the `rev` of the parent from the merge call and clears when a snapshot with this `rev` or a newer one has no merge of this side chat.
- P2: an old cache of a side chat can hold the parent history (the cache has no entry ids). A side chat with a fork point does not use the cache at open; its entries load next.
- P3: the clear only removes the merge notice, not a newer notice.

### Done

- Cause of the "Working" row that did not end: pi lists the messages of the run in `agent_end`. A `custom` message is not known to `pi-codes`, so the typed parse of the event failed. The event went to `unknown_events` and `running` stayed true. A turn with no custom message parsed well. `apply_event` now handles `agent_start` and `agent_end` by `type` before the parse. The fixture lists the custom messages in `agent_end` now, like pi. Tests: `agent_end_with_a_custom_message_ends_the_turn` (core) and `a_turn_with_a_custom_message_ends_in_the_pane` (GPUI, failed before the fix).
- A side chat shows only the entries after `fork_entry_id` (`entries_after_fork` in the client core, used by `load_entries`). If the id is not in the entries, nothing is cut. No "Forked from" row. Test: `the_side_chat_pane_does_not_repeat_the_history_of_the_parent`. The fixture entries of session 10 have ids now.
- The merge notice of the side chat clears when the merge is delivered, cancelled or replaced (test in `merge_back_is_off_until_a_turn_ends_and_the_chip_can_be_cancelled`).
- "+" menu labels: a shrinkable label with an ellipsis. No GPUI test (the width check needs text measure). Check it in Chrome.
- Stats: the refresh ran at the start of the pane and could finish before `open_session` put the cached view in the store, which replaced the stats. The pane now loads the stats after `open_session`. A session with no live pi has no stats, and the strip keeps the totals of the list.
- Not done (follow-up 6): after a page reload the open side chat tab is gone. The panel tabs are not saved. The side chat is in the children list.

Checks: `scripts/check-all.sh` and `ui/web/build-web.sh release` pass. One run of `check-all.sh` had a failure of `alt_enter_steers_and_clear_brings_the_queue_back` (timeout of the follow-up call). It passed alone three times and in the next full run. It looks like a timing flake under load.
