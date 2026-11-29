# WI-066: Side chats v2 backend: merge back

- Status: in-progress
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


## Follow-ups
