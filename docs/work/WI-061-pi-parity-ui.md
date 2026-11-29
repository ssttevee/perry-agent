# WI-061: Pi parity UI

- Status: done
- Wave: 16
- Depends on: WI-060
- Path: `ui/perry-ui`, `ui/fixture`
- Branch: `ssttevee/pi-parity-session-ui`

## Goal

Show the WI-060 features in the session view. See `docs/design-v4.md` section 7.2.

## Scope

- Command menu on "/" at the start of the prompt box: commands from the endpoint plus Perry actions (`/compact`, `/export`, `/reload`, `/side` (creates a side chat with the existing API), `/stats`). Arrow keys, Enter, Escape, filter as the user types.
- `!cmd` and `!!cmd` through the bash endpoint; a live bash row.
- Alt+Enter steers while the agent runs; the queue row gets "Clear" (texts go back to the prompt box).
- Top bar: context use meter and a popover with tokens and cost.
- Rows: compaction status and collapsed summary, retry status with "Stop retry", custom messages (markdown, `customType` label, hidden when `display` is false; a hook so that WI-065 can render its own custom types), branch summary, extension errors.
- Extension UI: toasts for `notify`, status chips for `setStatus`, widget lines for `setWidget`, prompt text for `set_editor_text`.
- Session menu: "Export as HTML" (download on web, save on desktop) and "Copy last answer".
- This item owns the prompt box. Leave clear places for images (WI-062), the merge chip (WI-065) and message hover actions (WI-064).

## Acceptance criteria

- GPUI tests with the fixture for: the menu (filter, pick, Escape), `!ls`, steer, queue clear, compaction rows, a custom message, a toast, a status chip, the context meter.
- `ui/` passes fmt, clippy and tests. The orchestrator checks it in Chrome with `strata`.

## Log

### Plan

Codex made the plan. I changed three points (the reasons are in "Done").

- Model (no GPUI types): `model/command_menu.rs` (merge the endpoint commands with the Perry actions, filter, selection) and new helpers in `model/prompt.rs` (parse `!` and `!!`, restore queue texts).
- Rows: the placeholder notes become `Row::Custom`, `Row::Compaction` and `Row::BranchSummary`. Live state from `ParityView` becomes rows at the end of the list: `Row::Compacting`, `Row::Retry`, `Row::LiveBash`, `Row::ExtensionError`.
- Custom message hook: `render_custom_message` in `views/session/transcript.rs` is the one place that maps a `customType` to a renderer. WI-065 adds its two types there.
- `TextInput` gets an opt-in key capture mode: it emits `KeyEvent` for Up, Down, Tab, Escape and Alt+Enter, and the owner can consume the key. Alt+Enter has a new binding.
- Extension UI: toasts, status chips and widget lines in the session pane. The pane keeps the last shown `seq`, so a replay does not show a toast again.
- Stats: `refresh_stats` when a pane opens. The meter and the popover are in the session strip above the transcript. The strip has one line on a phone.
- Session menu: "Export as HTML" and "Copy last answer". `Host::save_file` is new (web: browser download; desktop: the Downloads folder).
- Fixture and GPUI tests with the `Rig` pattern of `side_chat_tests.rs`.


### Review

Codex reviewed the diff. It found one P1 and two P2 problems. I fixed all three and added a test for the third.

- P1: `refresh` ran before `init_parity`. An old `set_editor_text` request or an old notice from a cached view could show again, and an old editor text could replace a new draft. Fix: `init_parity` runs first.
- P2: a failed command request stayed failed. Now the menu asks again when it opens again.
- P2: a popover (stats or session menu) had no click-outside close. Now a transparent layer under the popover closes it on a click.

### Done

What I did (see `git log`):

- `ui` model: `command_menu.rs` (items, filter, state), `stats.rs` (labels, meter levels), `prompt.rs` (`parse_input` for `!cmd`, `!!cmd` and typed `/compact` and the other Perry actions; `restore_queue`; `slash_query`). `transcript.rs` has the new rows `Custom`, `Compaction`, `BranchSummary`, `Compacting`, `Retry`, `LiveBash` and `ExtensionError`. The live rows come from `ParityView` and are at the end of the list.
- `ui` widgets: `TextInput` has `set_capture` (Up, Down, Tab, Escape and Enter come as `Nav` events while a menu is open) and a binding for Alt+Enter (always a `Nav` event).
- `ui` views (`views/session/parity.rs` and `parity_view.rs`): the command menu, `!cmd` with a live row and "Stop", Alt+Enter steer, "Clear" on the queue row, the context meter and its popover, the session menu ("Export as HTML", "Copy last answer"; at phone width also Rename, Open parent and Archive), toasts, status chips, widget lines, `set_editor_text`, and the rows for compaction, retry ("Stop retry"), custom messages, branch summaries and extension errors.
- `ui` hosts: `Host::save_file`. Web: a browser download through a Blob. Desktop: the Downloads folder (a taken name gets " (1)").
- `fixture`: a queue for a busy session, a `sleep` command that runs until the abort call, `set_compact_hold`, a retry that stays (`retrystay`), and the keywords `custom`, `editor`, `exterror` and `nopercent`.
- Tests: 12 GPUI tests in `views/parity_tests.rs` (menu, `!ls`, stop of a long command, steer, queue clear, compaction, custom message, toast with chip, widget and error row, `set_editor_text`, meter, retry, export and copy, 390 px) and unit tests for the model.

Differences from the plan and the work item:

- The meter and its popover are in the strip above the transcript (`render_header`), not in the shell top bar. The shell top bar does not know the session pane. The strip is the session bar. A side chat tab and a delegate tab have no strip, so they have no meter.
- Toasts are in the pane, not in the shell. The pane remembers the last shown event number (`seen_notice`), so a replay does not show a toast again. A toast goes away after 8 seconds or with its "x".
- `/side` sends `PaneEvent::StartSideChat`. The shell does the same as the "Side chat" button, or shows an error when the session cannot have a side chat.
- A typed `/compact text`, `/export`, `/reload`, `/side` or `/stats` is an action also when the menu is closed. Other `/words` go to pi as a prompt.
- The stats load when a pane opens (`refresh_stats`) and after a compaction. The `stats` event updates them after each turn.
- "Export as HTML" calls the export endpoint, downloads the file, and gives it to `Host::save_file`. The notice says where the file is.
- The retry row has no countdown timer. It shows "Retry 1 of 3: <error>" and "Stop retry".
- The extension error rows stay in the list (the client core keeps the last 20). There is no "dismiss" yet.

What I did not do:

- No live check on the local stack, no rebuild or deploy.
- The "pending merge" rules of WI-065 (the chip and the disabled steer) are not in the prompt box.
- No images (WI-062) and no message hover actions (WI-064).

Test results: `scripts/check-all.sh` passes after the merge of main. `ui/web/build-web.sh release` passes.

### Check for the orchestrator (Chrome, model `strata`)

1. Open a session. Type "/" in the prompt box: the menu shows the five Perry actions and the pi commands. Type "re": the list is filtered. Use Up, Down, Tab and Enter. Escape closes the menu and keeps the text. Enter on an item with an empty argument list fills the box ("/review "); an item of "Perry" runs at once.
2. `/compact`: a "Compacting the context…" row, then a collapsed "Context compacted (N tokens before)" row. A click opens the summary.
3. `!ls` and `!!pwd`: the live row, then the `$ ls` row. `!sleep 30`, then "Stop" in the live row.
4. While the agent runs: Enter queues a follow-up, Alt+Enter steers (check the card "Queued (steer)"). "Clear" puts the texts back in the box before the draft.
5. After a turn: the meter (bar and percent) is in the strip. A click opens the popover (tokens, cost). With no percent it shows "unknown".
6. "More" menu: "Export as HTML" downloads `perry-session-<id>.html`. "Copy last answer" fills the clipboard.
7. Narrow window (390 px): the strip has one line (status, meter, "More"). Rename and Archive are in "More". The popovers do not leave the window.
8. If an extension at hand calls `ctx.ui.notify`, `setStatus`, `setWidget` or `pi.sendMessage`: toast, chip, text lines, and a custom row with the `customType` label. A message with `display: false` has no row.
9. On an overloaded model (retry): the retry row with "Stop retry".

### Orchestrator browser check (2026-11-29, Chrome, strata)

- Pass: the "/" menu (five Perry actions, `llama` and `mcp` as built-in); `!ls -la` output; the meter ("2%") after a turn; the "More" menu (Export as HTML, Copy last answer); the 390 px strip on one line.
- Bugs (sent back to the item for a fix): the live bash row stays "Shell command runs…" with "Stop" until a page reload; a click on the meter does not open the stats popover; the strip still shows "0 in · 0 out" while the stats have tokens.

### Fixes after the browser check

The orchestrator found three bugs in Chrome. Branch: `ssttevee/wi-061-fixes`.

1. The live bash row did not end. Pi does not always send a `bashExecution` message event for a user command, so the row waited for an event that did not come. Now `ClientStore::run_bash` ends the live row when the HTTP answer arrives (`SessionView::finish_bash`) and adds the finished message from the answer (time 0). If pi sent the message as an event during the request, nothing is added (`ParityView::bash_events` counts the events). If the event comes after the answer, it replaces the message of the answer. A late update event of an ended command does not open a live row again (`bash_closed`, `bash_done_id`). A failed request also ends the live row. Tests: client core unit tests, and the GPUI test `the_live_row_ends_from_the_answer_when_pi_sends_no_message` (the fixture command with the word `noevent` sends no message event).
2. The stats popover did not open in Chrome. I could not reproduce it. The GPUI tests (click, press and release with frames between, the answer of the stats call, and the same pane after the answer) all pass. The most likely cause is an event order that only a real browser has, so the meter now opens the popover on the mouse press and not on the release. Then no later event of the same click can close it again (the click-outside layer reacts only to a press). **Check this in Chrome again.** If the popover still does not show, look at the browser console and at the position of the popover (`top 34 px`, `right 12 px` of the session pane).
3. The strip showed "$0.0000 · 0 in · 0 out". Now it uses the stats of pi (tokens and cost) when the view has them, else the totals of the session list (`usage_label`).

Review of the fix (codex): three P2 findings and one P3. The first version matched the message of the answer to a later event by command and output, which could join two runs; and it used a message count from before the request, which breaks when entries reload. Now the event counter decides, a new request makes the earlier answer message final, and an error also ends the live row. The P3 (a late update without an ID) is fixed with `bash_closed`.

Open point: a reload of the entries during a bash request, after the finished entry is stored but before the answer arrives, can still show the command twice. The case is rare and a new reload removes it.

### Orchestrator check of the fixes (2026-11-29)

All three fixes pass in Chrome:

- The `!ls -la` row ends with no reload.
- A click on the meter opens the stats popover.
- The strip shows "1.8k in · 155 out" after a turn.

Open point: when an old session opens, the strip shows "0 in · 0 out" until a turn ends. This went to the WI-065 fix task.

## Follow-ups

- WI-062 (images): the prompt box has two marked places in `views/session/prompt_box.rs`. `attachment_slot` is above the card (chips with preview and "x"). New footer controls (the attach button) go into `controls` in `render_prompt_box`. `send_prompt` in `views/session/mod.rs` calls `store.send_prompt(key, &text, behavior, vec![])`: pass the images there. A paste event reaches the input through `EntityInputHandler::paste`; the input needs a hook for image data. The draft pane has its own prompt box and does not use these places. The user rows in `Row::User` have only text: add an `images` field for the previews.
- WI-064 (fork): a user row has `hover_row` in `views/session/transcript.rs`. Add the buttons there (it uses `invisible`/`group_hover(visible)`, which is safe; do not flip `display`). `Row::User` has no entry id yet: add it in `model/transcript.rs` (`Message::User` has none in the client core, so the core must keep the entry id first). "Edit and resend" can use `SessionPane::restore_prompt`.
- WI-065 (side chat UI): the merge chip goes in `merge_chip_slot` (`prompt_box.rs`, the first child of the prompt column). Disable the steer and follow-up controls and the Alt+Enter path in `send_with` (`views/session/parity.rs`) while `pending_merge` is set. The custom row hook is `render_custom_message` in `views/session/parity_view.rs`: add a `match message.custom_type` for `perry-side-chat-context` and `perry-merge-back` before the default. `CustomMessage` has `id` (the key for `expanded` and `toggle`), `details` and `ix`. A custom message is also a `Row::Custom` in `model/transcript.rs`; the title of the side chat is not in the entry, so look it up from the children list.
- The shell top bar could show the meter for the open session (now it is in the strip).
- The "/" menu does not know the arguments of a command (pi sends no hint). A command that needs an argument only gets "/name ".
- A "dismiss" button for the extension error rows, and a retry countdown.
- `Row::LiveBash` has no command text (the event has none). The pane could keep the command it sent.
