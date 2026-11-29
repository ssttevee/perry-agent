# WI-064: Fork from a message

- Status: done
- Wave: 17
- Depends on: WI-060, WI-061
- Path: `crates/perry-runner`, `crates/perry-protocol`, `crates/perry-server`, `crates/perry-client-core`, `ui/perry-ui`, `ui/fixture`
- Branch: ssttevee/fork-from-message

## Goal

Let users fork a session from a user message, and edit and resend a message in a new session. See `docs/design-v4.md` section 7.4.

## Scope

- pi forks only from a user message on the active branch; an extension can cancel (`cancelled: true`); the answer has no file path (use `get_state`). First check the pi 1.7.0 `fork` RPC (shape, the new session file, the returned text) in the image with an offline pi. Write the result in the log and pick the two-step or the short-process path.
- `POST /sessions/{s}/fork {entry_id}` → a new top-level session in the same project (worktree from the parent worktree HEAD commit, or a new chat directory). Migration `0011` if a column is needed (for example `forked_from`).
- Runner start mode for a fork from an entry; the new session file is reported as for a side chat.
- UI: "Fork from here" and "Edit and resend" in the user message hover row. "Edit and resend" opens the new session with the text in the prompt box. A note that uncommitted changes do not go with a worktree fork.

## Acceptance criteria

- Runner tests with the fake pi. Server API tests (rights, worktree base, chat). GPUI tests for both actions.
- A check on the local stack with `strata`.
- Root and `ui/` pass fmt, clippy and tests.

## Log

### Pi facts (checked with pi 1.7.0 in `perry-runner:dev`, a mock OpenAI-compatible model, offline)

- `get_fork_messages` returns `{messages: [{entryId, text}]}` for the user messages of the active branch. `fork {entryId}` answers `{text, cancelled: false}`. An assistant entry id or an unknown id gives `success: false`, error `Invalid entry ID for forking`. A cancel by an extension gives `{cancelled: true}` with no `text` (from the pi docs; no extension was tried).
- `fork` makes a NEW session in the same process. The new file is `<dir>/<timestamp>_<new uuid>.jsonl`. The pi session id is new: it is not the id of `--session-id`. The header has `parentSession` = the file that the process had open. `get_state` then gives the new `sessionFile` and `sessionId`.
- The new file holds the entries up to the parent of the chosen user message (the chosen message is not in it). The entry ids and `parentId` values are the same as in the source. `messageCount` of the state goes down.
- Short comparison of the two starts:
  - `--fork <parent file> --session-id <id>`, then `fork`: this makes an intermediate full copy of the parent (`<ts>_<id>.jsonl`) that stays on disk and is not used. `parentSession` of the result points to this copy.
  - `--session <parent file>`, then `fork`: no copy. The parent file is byte-equal after the fork (md5 checked). `parentSession` is the parent file. The new process is already the process of the new session.
- Fork from the first user message: the new file does not exist on disk until the first assistant message (pi writes it late). `get_state` still gives its path. `--session <that path>` of a missing file starts an empty session at that path (checked), so a restart before the first prompt does not fail.
- Decision: use the direct path (`--session <parent file>` in the runner, then `fork {entryId}`), not the two-step `--fork` path and not a separate short process. The same long process is the process of the new session. No file is left over. The runner reads the new file with `get_state` and reports it.
- Limits: the Perry session id cannot be the pi session id of a fork (pi makes the id). A retry that finds no stored file forks again and leaves an unused small file. A restart after the fork resumes with the stored `pi_session_file`.

### Plan (codex gpt-6.1-terra, high, role design)

- Commits: (1) protocol: a new runner request `fork_session` (an old runner answers `unsupported`, so the server gives 501 `runner_outdated`) and the REST types; (2) runner: handler with `--session <parent file>`, then `fork {entryId}`, then `get_state`; stop and clean up on a cancel, an invalid entry or a bad state; (3) server: migration `0012` (`sessions.forked_from`), route, new module; (4) client core: keep the entry id on user messages; store call that returns the session and the text; (5) ui: ids in `Row::User`, two buttons in `hover_row`, fixture endpoint, GPUI tests; (6) docs.
- Server rules: `UseSessions` right. Take the parent lock, read the row again, refuse an archived parent. Keep the lock through the source choice and the runner call. Take the new session lock after it. No DB transaction across runner calls. The new session is top-level (no `parent_session_id`, no child count change).
- Failure: stop the new process, remove the new row, the new worktree or chat directory and the worktree record. Never touch the parent resources. Remove the forked file when its path is known.
- The text is sent in the HTTP response only (not stored). A lost response loses the text; the user can fork again.
- Risk: pi picks the new session id, so a retry cannot find an earlier forked file by the Perry id.

### Review (codex gpt-6.1-terra, high, role review)

Fixed:

- P2: a user message that came from a live event had no entry id, so a session that the user just started had no fork actions until a reload. The pane now reads the entries once for each number of user messages when the agent is idle (`sync_entry_ids`, `ClientStore::refresh_entry_ids`, `SessionView::adopt_entry_ids`). The n-th live user message gets the id of the n-th entry message when the texts are the same. Tests: `live_user_messages_adopt_the_entry_ids_of_the_server`, `a_message_sent_in_this_session_gets_its_entry_id_after_the_turn`.
- P2 (partly): a failed fork could leave the new pi file. The runner now removes a file that pi made when a step after the `fork` command fails (`fork_ops::discard`).

Not changed:

- The file of a fork stays when the server fails to store the session row after the runner fork (a database error). The server has no runner request to remove a session file (the same limit as WI-047). The file is small and nothing uses it.

### Done

What I did (see `git log`):

- Pi check first (see "Pi facts"): the direct path is better than the two-step path. The runner starts pi with `--session <parent file>` and sends `fork {entryId}`; the same process becomes the process of the new session and nothing is copied.
- `protocol`: the runner request `fork_session` and the answer `session_forked`, the git op `worktree_fork`, `Session.forked_from`, and the REST types `ForkSessionRequest` and `ForkSessionResponse`. New variants and fields only. Both protocol versions are unchanged.
- `git`: `Git::fork_worktree` (new worktree and branch at the commit of HEAD of another worktree).
- `runner`: new module `daemon/fork_ops.rs`, the request arm in `conn.rs`, `RunnerClient::fork_session`, the git op arm. The fake pi has `fork` (`FAKE_PI_FORK=cancel` makes it cancel).
- `server`: migration `0012` (`sessions.forked_from`), new module `api/fork.rs` and the route `POST /sessions/{s}/fork`, the `RunnerClient` method `fork_session` (default body fails, pool and fake implement it).
- `client-core`: `Message::User.entry_id`, the active branch rule, `ClientStore::fork_session` and `refresh_entry_ids`.
- `ui`: the hover row of a user message has "Fork from here" and "Edit and resend" (new `views/session/fork.rs`, `views/fork.rs`). The fixture has the fork endpoint and entry ids.
- Docs: `docs/design.md` (sections 5, 9.7 and 14), `docs/design-v4.md` section 7.4 (the start command), the protocol README.

Tests:

- Runner (`tests/fork.rs`, 5): the text, the new file, the parent file unchanged, the start flags, the first message, a cancel, an entry that pi refuses, paths outside the session directory, and a resume of the new file.
- Server (`tests/fork.rs`, 9 and a db migration test): chat, worktree (base commit and ops), checkout, rights, archived source, child and no file, the three runner errors with their API codes, cleanup of a chat and of a worktree, a failed worktree creation, the source lock wait.
- perry-git (1): the worktree at HEAD without uncommitted changes.
- Client core: the entry ids and the active branch, the adoption of ids, the store call.
- UI (`views/fork_tests.rs`, 7 GPUI tests): both actions, a cancel and an invalid entry, the worktree note, the live message ids, 390 px width.
- `scripts/check-all.sh` passes after the merge of main (root and ui: fmt, clippy, tests, wasm check; 1394 tests, 0 failed). `ui/web/build-web.sh release` passes.

Differences from the work item and the design:

- The runner starts pi with `--session <parent file>`, not `--fork <parent file>` (see "Pi facts").
- The Perry session id is not the pi session id of a fork (pi makes it). A retry after a failure forks again. The server never sends the same fork twice (the call is not idempotent).
- The note about uncommitted changes shows in the notice bar after a worktree fork (not before it).
- `get_entries` has no active-branch marker. Client core takes the last entry as the leaf and follows `parentId`.

What I did not do:

- No live check on the local stack (the orchestrator does it).
- No `/tree` navigation, no clone (`clone` RPC), no fork of a side chat or a delegate (the server answers 409).

### What the orchestrator must check on the local stack (strata model)

1. Build the runner image and the server. Make a chat with two or three turns. Hover over the first user message (Chrome, desktop width): "Fork from here" and "Edit and resend" show next to the copy button. Click "Fork from here": the new session opens with an empty transcript (the fork is before the first message) and an empty prompt box. The title is "Fork of ...". `GET /sessions/{new}` has `forked_from`. The old session still has all messages.
2. Hover over the second user message and click "Edit and resend": the new session has the first turn only, and the prompt box has the text of the second message. Send it: the answer arrives, and the old session did not change.
3. Do the same in a project session with a worktree. Make an uncommitted change in the old worktree first (ask the agent to create a file, do not commit). The new session has its own worktree at the commit of the old HEAD; the file is not there. The notice bar says that uncommitted changes do not come with it.
4. A message that you sent in the open session (not loaded from the server) shows the actions after the turn ends.
5. Restart the runner container (or wait for the idle stop) and send a prompt in the fork: it resumes the NEW file and keeps the history.
6. With an old runner image: the fork gives 501 `runner_outdated` and the notice bar says that the runner is too old.
7. Narrow window (390 px at DPR 1 and 3): the hover row fits; check that a tap on a message shows the buttons on a touch device (hover on a phone is the same as for the copy button).
8. A viewer (no `UseSessions` right) gets 403 from the endpoint.
9. Light and dark theme.

### Orchestrator live check (2026-11-29)

The check used the local stack with `strata`, through the API and in Chrome.

- Forks at the first and the second user message work. The title is "Fork of WI-064 check", and `forked_from` is set. The parent keeps all 9 entries.
- A fork at an assistant entry or an unknown id gives 409 `invalid_entry`.
- The fork at the second message answered "apple, grape", so it has only the first turn. After a runner recreate, it resumed the new file with the same answer.
- A worktree fork has its own branch at the old HEAD. The uncommitted file of the old worktree is not there.
- The desktop hover row shows "Fork from here" and "Edit and resend". "Edit and resend" opens the new session with the text in the prompt box.
- Bug: at 390 px with touch, a tap on a message does not show the action row, so a phone cannot fork or copy. This went back to the WI-064 child.
- Not checked: the old runner (501) and the viewer 403. Server tests cover them.

### Touch actions (branch `ssttevee/wi-064-touch-actions`)

The live check found that a tap does not show the hover row on a phone.

What I found in gpui_web and GPUI (Zed revision 11e4141d):

- `gpui_web` reads `pointer_type` of each pointer event. For `"touch"` it sends `PlatformInput::Touch` (Started, Ended, Cancelled) and never a mouse event, so the browser has no hover for it.
- GPUI recognizes a tap from the touch events and gives it to `on_click` handlers (the sidebar button tap in WI-055 works this way). `ClickEvent::Touch` exists in the type but nothing builds it, so a handler cannot tell a tap from a mouse click by the event. `Window::last_input_was_touch()` exists, but a synthesized mouse event can reset it.
- Decision: do not detect touch. Any click on a message row pins its action row. On a desktop this is harmless (hover still works, and a click keeps the row until another click). This is one rule for touch, phone width and a pen.

What I did:

- `SessionPane::active_row` (the pinned row). The row div of a user or assistant message has an `on_click` (`tap_row`). The transcript area has an `on_click` (`tap_empty_area`) that unpins when no row handled the click (a click goes from the inner element to the outer one; `row_tapped` marks that a row handled it). A change of the rows at or before the pinned row unpins it. No `stop_propagation` is used, so the selection handlers of the list still run.
- `hover_row` is `visible` when pinned, else it keeps `invisible` with `group_hover(visible)` (no `display` change).
- Viewers: `can_fork` is false when the workspace `my_role` is viewer (the client knows it from the workspace). When the role is not known the buttons stay and the server answers 403. An instance admin who is a viewer member loses the buttons (the pane does not know the admin flag).
- Fork titles: the server gives a repeated title a number ("Fork of X (2)", "Fork of X (3)"), based on the titles of the open top-level sessions of the workspace. The fixture keeps "Fork of X".
- Tests: GPUI (`fork_tests.rs`): pin, move and unpin at 390 and 1400 px, a tap on a fork button still forks, a viewer has no fork buttons. Server: numbered titles.
- Review (codex gpt-6.1-terra, high): fixed three findings. (P2) Two forks of different sources could pick the same number: the title choice and the insert now run under one process-wide lock. (P2) A streamed reply cleared a pinned row: the pin is now kept when only the pinned row changes, and cleared when rows before it change or rows move it. (P3) A drag selection ended in a click that pinned the row: `tap_row` ignores a click while a selection exists.
- Checks: `scripts/check-all.sh` passes after the merge of main (1403 tests, 0 failed); `ui/web/build-web.sh release` passes.
- Not verified: a real touch screen. The GPUI tests use mouse clicks. The orchestrator checks at 390 px with touch emulation (DPR 3), also a tap on empty space, a tap on the copy button, and text selection by long press or drag.

### Orchestrator check of the touch fix (2026-11-29)

Merged as 9191514 and deployed. Chrome, fresh web build.

- Fork titles: two forks of the same message give "Fork of Images check" and "Fork of Images check (2)". Pass.
- Pin: fail. At 390 px with touch emulation (DPR 3), a tap on reply text or on the blank part of a user row shows no action row. At 1440 px, a mouse click on the same places does not keep the row after the mouse moves away. Hover still works. The GPUI tests pass, so they do not model the real event path. Sent back to the child.
- Viewer buttons: see the pin fix check below.

### Orchestrator check of the pin fix (2026-11-29)

Merged as 3c6b896 and deployed. Chrome, fresh web build.

- 1440 px, mouse: a click on reply text pins its row. The time and copy button stay after the mouse moves to the sidebar. Pass.
- 390 px, DPR 3, touch emulation (CDP touch events): a tap on the blank part of a user row moves the row to it, with "Fork from here" and "Edit and resend" in one line. A tap on reply text moves the row back. Pass.
- A tap on "Fork from here" opens "Fork of Images check (3)" with the history before that message. Pass.
- Viewer (bob, separate browser context): a click pins a row with only the copy button. No fork buttons and no "Side chat" button. Pass.
- Not checked: a real phone.

### Touch pin fix (branch `ssttevee/wi-064-touch-pin-fix`)

The first pin change did not work in the real web build (live check after merge 9191514).

- Cause: `SelectableText` (`widgets/text.rs`) sets a collapsed selection (a caret) on every left press on text. `tap_row` returned early when the selection model had any selection, so a click on text, or any click after an earlier click on text, never pinned. The first tests clicked the centers of the row divs, where the centered text column has no text, so they missed it. GPUI does not send a separate touch click: the recognizer turns a tap into a synthesized press and release (`gestures.rs`: "Taps are currently surfaced as synthesized mouse presses"), so touch and mouse took the same path and failed in the same way.
- Fix: a drag is detected by the pointer move between press and release (`click_moved`, more than 6 px), and by a selection that has text (not a caret). A caret no longer blocks the pin.
- Tests (`fork_tests.rs`): `a_click_on_the_rendered_text_pins_the_row_with_the_selection_handlers` finds the real text points by pressing on a grid until the selection model starts a drag, then clicks the reply text, the user bubble text and the blank left part of the user row, at 390 and 1400 px, and asserts the caret exists. It fails with the old guard (checked by putting the old guard back). Also a drag test and a test for a selection with text.
- Browser check by me: `ui/web/build-web.sh release`, the fixture (`cargo run -p perry-fixture`) and a small Node proxy that serves `ui/web/dist` and forwards `/api` and the WebSocket to the fixture with the bearer token (the web app uses a cookie). Chrome with WebGPU: a mouse click on the reply text pinned its row (time and copy button stayed after the pointer moved to the sidebar). At 390x844, a pointer `touch` tap on the user message text moved the row to it ("Fork from here" and "Edit and resend" fit the width), and a tap on empty space hid it. The tap was sent as `pointerdown`/`pointerup` events of type touch on the canvas.
- Review (codex gpt-6.1-terra, high): P2, a drag that ends near its start, or a double click, could leave selected text and still pin: a selection with text now blocks the pin. Checks: `scripts/check-all.sh` passes after the merge of main (1420 tests, 0 failed); `ui/web/build-web.sh release` passes. Known limit: a lingering selection with text blocks a tap on a blank part of a row until the next press on text clears it.

## Follow-ups

- A viewer still sees the prompt box, the paperclip, "Rename" and "Archive". The server refuses these actions. Hide them for viewers.
- A fork from an image-only message does not put the images back in the prompt box.

- Idempotency: a `client_request_id` for the fork would let a client retry after a lost answer (the text is not stored; it could be read again from the entry).
- A runner request to remove a session file would let the server clean up the file of a fork whose row it could not store (also the leftover forked files of failed side chats from WI-047).
- `get_entries` could send the `leafId` that pi gives. Then client core does not need the "last entry is the leaf" rule. Also needed for `/tree`.
- Fork of a side chat or of a delegate (now 409).
- The UI shows the buttons for viewers too (the server refuses with 403). The pane has no rights model yet.
