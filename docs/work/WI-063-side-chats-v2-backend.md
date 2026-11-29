# WI-063: Side chats v2 backend: locks, fork point, context, read tool, titles

- Status: in-progress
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

## Follow-ups
