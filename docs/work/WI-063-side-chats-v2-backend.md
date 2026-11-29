# WI-063: Side chats v2 backend: locks, fork point, context, read tool, titles

- Status: done
- Wave: 15
- Depends on: —
- Path: `docker/runner/pi/` (the Perry extension), `docker/runner/Dockerfile`, `crates/perry-runner`, `crates/perry-protocol`, `crates/perry-server`, `crates/perry-client-core`, `ui/fixture`
- Branch: ssttevee/side-chats-v2-backend

## Goal

Make side chats work like T3 Code side chats: context from the main session at the start and after it changes, and a tool to read the main session. Merge back is WI-066. See `docs/design-v4.md` sections 5.0 to 5.2 and 5.4 and part 2 of `docs/research/settings-and-side-chats.md`.

## Scope

- First check with a real pi 1.7.0 (offline in the image is enough for file shapes): `--fork` keeps the entry ids or not; how a custom message from `before_agent_start` goes to the LLM (role, `display`). Write the results in the log.
- Rename the extension directory to `docker/runner/pi/perry/` and keep the `delegate` tool. Update the Dockerfile and the runner `--extension` path.
- Locks (section 5.0): the parent lock first, then the side chat lock, for the start and all child operations that exist now. Race tests.
- Fork point: the runner reads it from the new forked file and the server stores `sessions.fork_entry_id` (migration `0010`).
- Env `PERRY_SESSION_KIND` and `PERRY_PARENT_SESSION_ID` for side chats.
- The `before_agent_start` hook: the first-turn context block and the later delta block (section 5.1), from a runner loopback route. The cursor comes from `details.through_entry_id` of the newest context message in the side chat file (no new storage).
- The `read_main_session` tool for side chats (section 5.2), served by the runner from the parent's live process or its session file.
- Titles "Side chat N", then the first 48 characters of the first prompt.
- Client core and UI fixture: `fork_entry_id` and the titles.
- This item owns the Perry extension (WI-066 adds to it later). Add only side chat fields to `Session`; WI-060 owns the session event types. Put new code in new modules (section 9 file boundaries).

## Acceptance criteria

- Extension tests (if the extension has a test setup; else runner tests with the fake pi that check the loopback routes).
- Runner tests: the context text (cap, newest kept, delta only when new items), the cursor after a runner restart, the read tool paging with a running parent and a stopped parent.
- Server tests: the lock order races, titles, the migration.
- A check on the local stack with `strata`: a side chat answers a question about a parent change made after the fork.
- Root and `ui/` pass fmt, clippy and tests.

## Log

### Pi facts (checked with pi 1.7.0 in `perry-runner:dev`, a mock OpenAI-compatible model, offline)

- `--fork <file> --session-id <id>` keeps the entry ids. The new file has a new header (`id`, new `timestamp`, `parentSession` = the source path) and then copies of all non-header entries of the parent with the same `id` and `parentId`. The side chat entries follow, and their `parentId` chain continues from the last copied entry. The fork point is therefore the id of the last copied entry. An entry that came from the parent has a `timestamp` that is not later than the `timestamp` of the new header. The side chat own entries are later.
- A message that `before_agent_start` returns (`{message: {customType, content, display, details}}`) is stored as an entry `{"type":"custom_message","customType","content","display","details","id","parentId","timestamp"}`. It comes after the user message of the prompt (the parent of the custom entry is the user entry). The hook runs before the entry is stored, so a read of the session file inside the hook does not show the message of the same turn.
- The LLM gets the custom message as a message with role `user` (`convertToLlm`, `custom` case). It follows the user message of the prompt. `display` only controls the TUI. `details` is not sent to the LLM.
- RPC `get_entries {since}` returns entries in append order with `leafId`. An unknown `since` is an error.

### Plan (codex gpt-6.1-terra, high, role design)

- Order: (1) protocol: `StartSession.side_chat_of`, `SessionStarted.fork_entry_id`, `Session.fork_entry_id`; (2) server: migration `0010`, db and pool plumbing, locks and titles with race tests; (3) runner: new `side_chat.rs` (fork point, parent read, text, paging), loopback routes, token bound to the parent; (4) extension rename to `perry/` with the hook and the read tool; (5) client core, fixture, docs.
- Fork point: take it from the new file right after the fork, before the side chat writes its first entry. The timestamp rule is only the recovery path (a retry that finds a file the server never stored). The log records this limit.
- `side_chat_of` goes with every start of a side chat (fork and resume). A resume never forks again and never replaces a stored fork point.
- Locks: no helper takes the parent lock twice (`archive_locked` already holds it). Each caller takes the parent lock and then the side chat lock. Rows are read again after the lock.
- The runner finds the cursor only in the side chat's own entries after the fork point. It sets the cursor only in the stored custom message.
- A parent with no file gives an explicit "no transcript yet" block. A parent process that stops during a read makes the runner read the file.
- Titles are set once, at the first accepted prompt, under the side chat lock.
- Tests: fake pi (fork, resume, empty parent, restart cursor, live to stopped fallback, paging, caps, no delta); server (start vs parent prompt, archive and delete, child prompt vs archive, titles, migration); extension node tests.

### Review (codex gpt-6.1-terra, high, role review)

Fixed:

- P2: the cursor search used the whole forked file, so a `perry-side-chat-context` message that the parent file holds (copied by the fork) could be taken as the cursor of the side chat. The runner now searches only the entries after the fork point. Test: `a_context_message_that_the_parent_file_holds_is_not_a_cursor`.
- P2: the read of the entries of a stopped side chat decided about the locks from a row that it read before the wait. A side chat that is not archived now always takes the locks and reads the row again.

Not changed:

- P1 (reported): a prompt of the parent takes no parent lock, so it can race with the fork. This is by design (design-v4 section 5.0 lets only a parent prompt while a merge is pending take the lock; WI-066 adds it). A server lock cannot stop pi from appending to the parent file during the copy anyway. The fork point comes from the forked file, so it is right for the copy that pi made. A test (`side_chat_starts_race_with_parent_prompts_and_each_other`) runs starts and parent prompts together.

### Done

- Pi facts: see "Pi facts". The hook message is stored after the user message and goes to the LLM as a `user` message. I also ran a real pi 1.7.0 in `perry-runner:dev` with the new extension directory mounted, a mock model and a mock loopback server: jiti loaded the extension with its relative `.ts` imports, the hook stored `perry-side-chat-context` with `details.through_entry_id`, the LLM request had the context after the user text, a second turn with `text: null` added nothing, and the model called `read_main_session` and got the page text.
- Extension: `docker/runner/pi/delegate/` is now `docker/runner/pi/perry/` (`git mv`). `index.ts` registers `delegate.ts` (the old code, unchanged except the function name) and `side-chat.ts` (new). The Dockerfile copies `*.ts` and `package.json` to `/opt/perry/pi/perry/`. The runner default `--extension` path and the README changed. Tests: `node --test docker/runner/pi/perry/*.test.mjs` (15 tests).
- Protocol: `StartSession.side_chat_of` (`SideChatOf`), `SessionStarted.fork_entry_id`, `Session.fork_entry_id`. Constants unchanged.
- Runner: new `side_chat.rs` (session file parser, fork point, cursor, entry lines, the block text with the caps, the read pages, the parent read through `get_entries` or the file). Routes `GET /side-chat/context` and `GET /side-chat/parent/entries` in `delegates.rs` (new match arms only; a token that is not a side chat gets 403). `prepare_session_of` gives the env `PERRY_SESSION_KIND` and `PERRY_PARENT_SESSION_ID` and no delegate state entry. `conn.rs` reads the fork point after the start. The fake pi has `FAKE_PI_REAL_ENTRIES`. Tests: `tests/side_chats.rs` (7) and unit tests in `side_chat.rs` (12).
- Server: migration `0010`, `Session.fork_entry_id`, `UpdateSession.fork_entry_id`. New `api/side_chats.rs` (lock helper, start data, titles). The title "Side chat N" is made in the INSERT. The first accepted prompt sets the title (`send_prompt`). The start of a side chat takes the parent lock and then the lock of the new row. A prompt, a model change and an entries read of a side chat take both locks (`lock_side_chat`). Tests in `tests/side_chats.rs` (6 new): titles, fork point stored once and sent again, lock waits, start vs archive of the side chat (12 rounds), prompt vs archive of the parent (12 rounds), starts vs parent prompts. DB tests: migration `0010`.
- Client core: no code change was needed (`Session` comes from the protocol crate). Fixture: "Side chat N", the title from the first prompt, `fork_entry_id` when the copied entries have ids. Wire tests for the new fields.
- Docs: `docs/design.md` section 9.2.1 and 9.2.2, protocol README, runner image README.
- Checks: `scripts/check-all.sh` passes after the merge of `main` (root and `ui/`: fmt, clippy, tests, wasm check).

### What the orchestrator must check on the local stack (strata model)

1. Build the runner image and the server. Start a session with two or three turns. Start a side chat. Look at `GET /sessions/{side}`: `fork_entry_id` is the id of the last parent entry at that time, the title is "Side chat 1".
2. Send a prompt in the side chat ("what did the main session do so far?"). The side chat entries have a `custom_message` entry `perry-side-chat-context` after the user message. Its text lists the parent items after the fork point (none at the first prompt: "- No new activity.").
3. Make a change in the parent (a prompt that edits a file). Then ask the side chat about it. The side chat entries get a new `perry-side-chat-context` delta block ("Main session activity since your last turn") or the model calls `read_main_session`. The answer must name the parent change.
4. Ask the side chat to use `read_main_session` while the parent runs a long turn: the page says `running a turn now`.
5. Restart the runner container. Prompt the side chat again: no repeat of old lines (the cursor comes from the file).
6. After the first prompt the title is the first 48 characters of the prompt.

### Not done or different from the design

- `display` of the context message is `true` (the design did not fix it). WI-065 can hide or collapse the row in the UI. It never reaches the LLM differently: `display` only matters for the TUI.
- The streaming text of a running parent turn is not in the read tool answer (the entries have only finished messages and tool results). The parent status says `running`.
- The context lines come from `message` entries only. Compaction summaries and branch entries give no line.
- The first block of a side chat of a parent without a session file says "The main session has no transcript yet." (it does not list the first prompt as the design draft said, because there is none).
- The fork point recovery for a retry that finds a file the server never stored uses the parent file ids, and the header time when the parent file is not known. A fork point of `None` is stored again at each resume of a side chat of an empty parent (a cheap file read).
- The read tool positions are the index among the items of the current transcript. A parent that rewrites its history (a `/tree` jump in the same file keeps append order, so positions stay) is not handled specially.
- No live check with `strata` (the orchestrator does it).

### Orchestrator live check (2026-11-29, strata iq3_s)

- New runner image built from main (the renamed extension directory copies and loads).
- Chat session made `notes.txt` ("hello"). Side chat: title "Side chat 1", `fork_entry_id` = the last parent entry.
- The parent appended "banana". The side chat prompt got a `perry-side-chat-context` message with the user line, "File change: notes.txt" and the assistant line, `through_entry_id` set. The side chat named "banana".
- The title changed to the first 48 characters of the first prompt.
- `read_main_session` gave the parent items, newest first, with "idle". After a runner recreate it gave "its process is stopped; this is the saved transcript".
- After the runner recreate, the next side chat prompt had no repeated context block (the cursor came from the file).

## Follow-ups
- WI-066 (merge back) needs from this item:
  - Locks: use `api/side_chats.rs` (`lock_side_chat` takes the parent lock and then the side chat lock). The merge must take the parent lock first, then the lock of the side chat, as section 5.0 says. A parent prompt must take the parent lock while a merge is pending (not done here).
  - Side chat transcript: `Session.fork_entry_id` and the side chat file. Use `side_chat::read_session_file`, `entries_after(entries, fork_entry_id)` and `activity_lines` of the runner for the entries after the fork point. The `perry-side-chat-context` entries are `custom_message` entries and give no line. Read the side chat entries with `GET /sessions/{side}/entries` (the server already uses `get_entries`).
  - Extension: `docker/runner/pi/perry/index.ts` registers the parts. Add the merge delivery as a new file `merge.ts` and register it there. A top-level session has none of the side chat env, so the two hooks never meet in one process.
  - The runner loopback and token code is in `delegates.rs` (`route`, `prepare_session_of`). The pending merge slot for a session should be a new small module, like `side_chat.rs`.
  - `StartSession.side_chat_of` and `SessionStarted.fork_entry_id` are the pattern for new start data.
- WI-065 (UI): the title is now set by the server. The rows for `perry-side-chat-context` come from the entries stream (`display: true`, `details.through_entry_id`, `details.parent_session_id`).
- Server: a prompt of a parent takes no lock yet. Decide in WI-066 how long it holds the lock (the pi prompt call returns when pi accepts the prompt).
- Runner: an unknown `since` cursor for a live parent makes a second `get_entries` call. A parent with a very long transcript is read in full for each read tool call. A cache is possible if this is slow.
- Titles: the number N is the count of side chats of the parent, so a delete of an older side chat can repeat a number. Use the highest number if this matters.
