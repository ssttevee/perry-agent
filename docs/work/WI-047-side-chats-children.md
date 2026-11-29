# WI-047: Side chats and the children API (backend)

- Status: in-progress
- Wave: 13
- Depends on: WI-044, WI-046
- Path: `crates/perry-runner`, `crates/perry-protocol`, `crates/perry-server`, `crates/perry-client-core`, `ui/fixture`
- Branch: ssttevee/add-side-chats-children

## Goal

Add side chats and the children API. See `docs/design-v3.md` sections 5 and 6. WI-051 does the UI.

## Scope

- Migration `0008`: trigger value `side_chat`; `child_count` support (a column kept up to date, or a count in the list query).
- Runner: the fork start mode of section 5 (`StartSession.fork_from`, `--fork` with `--session-id`, never with `--session`; report the new file; resume it later; look for an existing file of the id before a new fork).
- Server: `POST /sessions/{s}/side-chats`, `GET /sessions/{s}/children`, `Session.child_count`, and the lifecycle rules of section 5 under the parent lock (create vs archive, archive and delete cascade, restore needs a live parent, `child_count` changes and `session_updated` for the parent).
- Client core and the UI fixture (a fake fork that copies the parent messages).
- Docs: `docs/design.md` sections 5, 9 and 14, and the protocol README.

## Acceptance criteria

- Runner tests with a fake pi: the fork flags, the resume after the first start, the retry after a partial failure, an empty parent.
- Server tests: side chat create (rights, idempotency, parent rules), a create racing with the parent archive, children list (both kinds, archived filter), `child_count` on archive, restore and delete, archive and delete cascade.
- A check on the local stack with the real model (by the orchestrator, after WI-051): the side chat knows the parent conversation.
- Root and `ui/` pass fmt, clippy and tests.

## Log
