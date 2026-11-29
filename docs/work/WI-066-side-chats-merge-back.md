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

## Follow-ups
