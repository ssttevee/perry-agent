# WI-066: Side chats v2 backend: merge back

- Status: done
- Wave: 16
- Depends on: WI-063
- Path: `docker/runner/pi/perry/`, `crates/perry-runner`, `crates/perry-protocol`, `crates/perry-server`, `crates/perry-client-core`, `ui/fixture`
- Branch: ssttevee/side-chats-merge-back

## Goal

Let a side chat merge its results back into the main session's next prompt. See `docs/design-v4.md` sections 5.0 and 5.3.

## Scope

- `POST /sessions/{side}/merge-back` and `DELETE /sessions/{parent}/pending-merge` with the rules of section 5.3, under the lock order of section 5.0.
- The merge text (cap 64000 characters, newest kept).
- The `session_merges` table (migration `0011`) with a merge id, and `Session.pending_merge`; `session_updated` for the parent.
- Delivery with the next parent prompt: the runner keeps the text and the merge id for the session until the prompt ends; the Perry extension's `before_agent_start` hook returns the custom message `perry-merge-back` with `details.merge_id`, once for each merge id.
- The delivered mark from the event stream; recovery before each send and after a runner or server restart (look for the merge id in the parent transcript).
- Failed delivery: the prompt runs, the merge stays pending.
- 409 for steer and follow-up while a merge is pending.
- Check with a real pi 1.7.0 how the custom message goes to the LLM. Use the inline fallback only if the hook path fails.
- Client core: the merge calls and the `pending_merge` field. UI fixture: the endpoints.

## Acceptance criteria

- Server tests: the rules (side chat idle, parent idle, queue empty, one pending, replace from the same side chat, 409 from another), cancel, the delivered mark, recovery after a restart with the message already in the transcript (no second send), a failed delivery, 409 for steer, the races of section 5.0, the migration.
- Runner tests for the pending text handoff (kept until the prompt ends, sent once).
- A check on the local stack with `strata`: a merge back reaches the parent's next turn, and the parent can use it.
- Root and `ui/` pass fmt, clippy and tests.

## Log

### Plan (codex gpt-6.1-terra, high, role design)

- Storage: migration `0011` makes `session_merges` with a partial unique index for one undelivered row for each parent. `Session.pending_merge {side_chat_id, title, created_at}`. The runner `Rpc` request gets an optional `merge_back {merge_id, side_chat_id, text}`.
- Endpoints: new `api/merge_back.rs` and `db/merges.rs`. `POST merge-back` takes the parent lock, then the side chat lock, reads both rows again and checks the rules. It fails closed when the state of pi is not known. The server builds the text from the side chat entries after `fork_entry_id` (cap 64000 characters, newest kept).
- Prompt: a parent prompt takes the parent lock before it looks at the pending row, and holds it until pi accepts the prompt (not until the turn ends). Steer and follow-up get 409 while a merge is pending.
- Runner: new `merge.rs` with a slot for each session. The slot is installed before the pi command and cleared on RPC failure, on process exit and on the final `agent_end` (not when `willRetry`). Clearing is conditional on the merge id. New loopback route `GET /context/pending` (does not clear).
- Extension: new `merge.ts`. The hook returns the custom message `perry-merge-back` with `details.merge_id`, once for each merge id.
- Delivery mark: from the session events (`message_end` with the custom type and the merge id, live and replayed). Recovery before each parent send and after a restart: look for the merge id in the parent transcript. If the transcript cannot be read, keep the merge pending and do not send.
- Tests: fake pi (slot life, retry, repeated hook, failed RPC, exit); server (rules, replace, cancel, delivered mark, recovery, failed delivery, 409 for steer, races, migration, unicode cap, delayed event after replacement).
- Risk: the queue check needs the real `get_state` fields (`isStreaming`, `pendingMessageCount`). Check them with a real pi.


### Pi facts (checked with pi 1.7.0 in `perry-runner:dev`, a mock OpenAI-compatible model, offline)

- I ran pi in RPC mode with the new `merge.ts` and a mock loopback that answers `GET /context/pending`. The hook path works, so the inline fallback is not needed.
- The hook returns `{message: {customType: "perry-merge-back", content, display: true, details: {merge_id, side_chat_id}}}`. Pi stores it as a `custom_message` entry after the user message of the prompt.
- Pi sends the events `message_end` for the user message, then for the custom message, then for the assistant message. The custom event is `{"type":"message_end","message":{"role":"custom","customType":"perry-merge-back","content":...,"display":true,"details":{"merge_id":...}}}`. The server uses this event as the delivered mark.
- The LLM request has the custom message as a second `user` message after the text of the prompt. `details` is not sent.
- A second prompt after `agent_settled` that gets the same context from the loopback sends the message again (expected: the extension forgets the merge id at `agent_settled`).
- `get_state` has `isStreaming` and `pendingMessageCount` (docs `rpc-commands.md`). The server uses both for the "parent is quiet" rule.

### Review (codex gpt-6.1-terra, high, role review)

Fixed:

- P1: the recovery read (`read_entries`) took an answer without `data.entries` as an empty transcript, so a delivered merge could be sent again. It is now an error (502), and a test covers it.
- P2: an oversized newest item kept its start. It now keeps its end (where the result is). Test: `an_item_that_is_too_long_keeps_its_end_and_the_first_dropped_item_has_a_note`.
- P2: the note "Earlier items cut." was missing when only the first (oldest) item did not fit. Same test.

Not changed: none open.

### Done

- Storage: migration `0011` (`session_merges`, a unique index for one pending row for each parent, cascade on delete). `db/merges.rs`: put (replace for the same side chat, conflict for another), cancel, cancel for a session, mark delivered (only for the right parent, only once), get. Each change raises `rev` of the parent. I also changed the two old migration tests that list the version numbers.
- Protocol: `Session.pending_merge` (`PendingMerge {side_chat_id, title?, created_at}`), `MergeBackContext`, the constants `MERGE_BACK_COMMAND_KEY` and `MERGE_BACK_CUSTOM_TYPE`. I did not add a field to the `rpc` runner message: the context is a key in the `prompt` command that the runner removes (less merge risk with WI-060). The versions are unchanged.
- Server: new `api/merge_back.rs` (the endpoints, the text, the delivery rules, the delivered mark, `reconcile`, `cancel_on_archive`). Changes in shared files: two routes in `api/mod.rs`; `send_prompt_with` and the lock in the `prompt` handler, the `reconcile` call in `entries` and the archive hook in `sessions.rs`; the delivered mark in `handle_runner_event` and `pending_merge` in `session_view` (`state.rs`).
- Runner: new `merge.rs` (slot per session). `conn.rs` strips the key and installs the slot, and clears it when pi refuses the prompt. `delegates.rs` has the route `GET /context/pending` and the observer call that ends the slot (`agent_end` after `agent_start`, not for `willRetry`, and process exit).
- Extension: new `merge.ts` (main sessions only), registered in `index.ts`. The stub of `index.test.mjs` gets an `on` method, because a main session now registers a hook.
- Client core: `merge_back` and `cancel_pending_merge` (HTTP and store). Fixture: new `merge.rs` (the rules, and a normal prompt of the parent delivers the merge at once).
- Docs: `docs/design.md` (data model, section 9.2.3, API outline), the protocol README and the runner image README.
- Tests: server `tests/merge_back.rs` (16: text after the fork point, rules, replace and 409 for another side chat, cancel, carry and delivered mark, late events, 409 for steer, busy parent, recovery from the transcript with no second send, unreadable transcript and invalid answer, failed delivery and resend, mark from the entries read, archive, lock waits, two merges racing, merge racing with a parent prompt, merge racing with the archive of the parent), db test for `0011`, unit tests of the text, runner `tests/merges.rs` (4) and unit tests of the slot (5), extension `merge.test.mjs` (4), wire test, client-core test, fixture test.
- Checks: `scripts/check-all.sh` and `node --test docker/runner/pi/perry/*.test.mjs` pass after the merge of `main`.

### What the orchestrator must check on the local stack (strata model)

1. Build the runner image and the server. Make a session with one or two turns. Start a side chat, send a question, and wait for the turn to end.
2. `POST /sessions/{side}/merge-back` returns the parent with `pending_merge`. `GET /sessions/{parent}` shows it. `DELETE /sessions/{parent}/pending-merge` removes it. Then merge again.
3. Send a normal prompt to the parent ("what did the side chat decide?"). The parent entries have a `custom_message` entry `perry-merge-back` with `details.merge_id` after the user message. The session loses its `pending_merge` (the server marks it delivered from the event). The answer uses the side chat text.
4. With a pending merge, a `steer` or `follow_up` prompt gets 409.
5. Restart the runner container between the merge and the prompt: the prompt still carries the merge. Restart it after the delivery: no second send (the next prompt has no merge).
6. Check `sqlite3 perry.db 'select id, delivered_at from session_merges'`: the delivered row has a time.

### Not done or different from the design

- The merge needs the side chat to be `idle` or `stopped` with a finished turn (`last_run_ended_at`). A side chat from before WI-063 has no fork point, so its merge text would include the copied parent history. No data exists for this case on the stack.
- The parent queue check uses `get_state` of pi (for a running process) and the database status. It does not use the runner queue cache.
- After a server restart the chip can stay until a client reads the entries of the parent or the next prompt runs. Both look in the transcript, so the merge is never sent twice.
- A prompt of a main session now always takes its own lock, also when no merge is pending (the check for a pending merge needs the lock). The lock is held until pi accepts the prompt, and during the start of a stopped process.
- A plain prompt that the runner turns into a follow-up (the parent became busy after the check) keeps the context until the next run starts. The slot survives the `agent_end` of the older run, because the new `agent_start` has not come yet.

### Orchestrator live check (2026-11-29, strata iq3_s)

- The side chat picked a code name. `merge-back` gave `pending_merge`; `GET` of the parent showed it; `DELETE .../pending-merge` removed it; a second merge set it again.
- A `steer` while pending: 409 "Send a normal prompt to apply the pending context."
- Runner recreated, then a parent prompt: a `perry-merge-back` custom message with `merge_id` and `side_chat_id`; the parent answered with the code name; `pending_merge` was gone.
- Runner recreated again, then a prompt: no second merge message.
- Finding: a title cut at 48 characters keeps a space at the end ("…recently? "). Trim it (WI-065 or a small fix).

## Follow-ups

- WI-065 (UI):
  - `Session.pending_merge {side_chat_id, title?, created_at}` is on the parent (client core `Session`). Show the chip "Context from <title>" with an "x" that calls `Store::cancel_pending_merge`.
  - "Merge back" in the side chat header calls `Store::merge_back(side_chat_key)`. The 409 messages are fit for a tooltip or toast. Disable steer and follow-up in the parent prompt box while `pending_merge` is set (the server answers 409 with "Send a normal prompt to apply the pending context.").
  - Transcript rows: the entry type `custom_message` with `customType` `perry-merge-back` (`details.merge_id`, `details.side_chat_id`, `display: true`) shows as a collapsed row "Context from side chat <title>". The side chat title is not in the entry: look it up from the children list by `side_chat_id`.
  - The UI cannot know whether the merge was delivered or failed from the session alone. It shows the chip while `pending_merge` is set. After a prompt, a chip that stays means "The context was not sent. It will go with the next prompt."
- Possible later: a runner `get_pending_merge` check at `RunnerConnected` that marks the delivered merges of all parents in the workspace (now they are marked by the next read or prompt).
- Possible later: use the highest side chat number for the title (from WI-063).
