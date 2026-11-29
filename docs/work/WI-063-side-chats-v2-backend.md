# WI-063: Side chats v2 backend: context, read tool, merge back

- Status: todo
- Wave: 15
- Depends on: —
- Path: `docker/runner/pi/` (the Perry extension), `docker/runner/Dockerfile`, `crates/perry-runner`, `crates/perry-protocol`, `crates/perry-server`, `crates/perry-client-core`, `ui/fixture`
- Branch: —

## Goal

Make side chats work like T3 Code side chats: context from the main session at the start and after it changes, a tool to read the main session, and merge back into the main session. See `docs/design-v4.md` section 5 and part 2 of `docs/research/settings-and-side-chats.md`.

## Scope

- First check with a real pi 1.7.0 (offline in the image is enough for file shapes): `--fork` keeps the entry ids or not; how a custom message from `before_agent_start` goes to the LLM (role, `display`). Write the results in the log.
- Rename the extension directory to `docker/runner/pi/perry/` and keep the `delegate` tool. Update the Dockerfile and the runner `--extension` path.
- Fork point: the runner records it and the server stores `sessions.fork_entry_id` (migration `0010`).
- Env `PERRY_SESSION_KIND` and `PERRY_PARENT_SESSION_ID` for side chats.
- The `before_agent_start` hook: the first-turn context block and the later delta block (section 5.1), from a runner loopback route.
- The `read_main_session` tool for side chats (section 5.2), served by the runner from the parent's live process or its session file.
- Merge back (section 5.3): `POST /sessions/{side}/merge-back`, `DELETE /sessions/{parent}/pending-merge`, the `session_merges` table, `Session.pending_merge`, delivery with the next parent prompt through the extension hook (`perry-merge-back`), the delivered mark, 409 for steer and follow-up while a merge is pending, the inline fallback only if the hook path fails.
- Titles "Side chat N", then the first 48 characters of the first prompt.
- Client core: the merge calls and the `pending_merge` field. UI fixture: the endpoints.
- This item owns the Perry extension. Add only the `pending_merge` field to `Session` in the protocol; WI-060 owns the session event types.

## Acceptance criteria

- Extension tests (if the extension has a test setup; else runner tests with the fake pi that check the loopback routes).
- Runner tests: the context text (cap, newest kept, delta only when new items), the read tool paging, the pending text handoff.
- Server tests: the merge rules (idle, queue, one pending, replace from the same side chat), cancel, delivery mark, 409 for steer, titles, the migration.
- A check on the local stack with `strata`: a side chat answers a question about a parent change made after the fork; a merge back reaches the parent's next turn.
- Root and `ui/` pass fmt, clippy and tests.

## Log

## Follow-ups
