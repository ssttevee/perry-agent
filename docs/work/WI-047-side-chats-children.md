# WI-047: Side chats and the children API (backend)

- Status: done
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

### Plan (codex gpt-6.1-terra, high)

- Migration `0008`: change the trigger CHECK with the `writable_schema` steps of `0004`. `child_count` is a computed subquery on `parent_session_id` and `archived_at`. Each change of the count raises `rev` of the parent in the same transaction. Test an upgrade of a database that has 1-7 and 9 and then gets 8.
- Protocol: `SessionTrigger::SideChat`, `Session.child_count` (serde default), `StartSession.fork_from` (default), request and response types for the side chat and the children list. Wire tests.
- Runner: fork is a distinct start mode. The pi session id of a side chat is the Perry session id, so a retry finds the file by id. Look for one `*_<id>.jsonl` in the session directory before a fork. Resume it with `--session` when it exists. Else `--fork <parent file> --session-id <id>`. An empty parent starts a new session with the same id. Report the file from `get_state`.
- Server: both child kinds go through one parent lock. Create reads the parent again under the lock. Archive and delete handle both kinds first. A child never removes the worktree or chat directory of the parent. Restore of a child needs a live parent. `session_updated` for the parent after each count change. Idempotency by `client_request_id`. The delegates endpoint still filters by trigger.
- Client core and fixture: create and children list; the fixture copies the parent messages at the fork.
- Docs and tests as in the acceptance criteria.

### Done

- Migration `0008_side_chats.sql`: the trigger CHECK gets `side_chat` (the `writable_schema` steps of `0004`). `sessions.child_count` is a stored column. Three SQL triggers keep it (insert of a child, archive or restore of a child, delete of a child), so the cascade of a parent delete is right too. Each count change raises `rev` of the parent in the same statement. sqlx applies `0008` on a database that has `0009` already (tests: `migration_0008_applies_after_0009`, every pooled connection takes the new value). The version list test is `[1..=9]`.
- Protocol: `SessionTrigger::SideChat`, `Session.child_count` (not sent when 0), `StartSession.fork_from`, `CreateSideChatRequest`, `ListChildrenQuery`. Protocol constants are unchanged.
- Runner: `SessionConfig.session_id` and `fork_from`. `--session` wins. Else `--session-id <id>`, with `--fork <file>` when the parent file exists. The pi id is the Perry session id. `find_session_file` looks for `*_<id>.jsonl` (more than one file is an error) before a fork. `fork_from` must resolve inside the session directory (no `..`, no symbolic link out). The fake pi knows `--fork` and `--session-id`.
- Server: `POST /sessions/{s}/side-chats` and `GET /sessions/{s}/children` (`api/children.rs`). The create holds the parent lock, reads the parent again, and starts the fork. A failure before the process runs removes the row. A failed first prompt keeps the session with `prompt_error`. A direct archive, restore or delete of a child takes the lock of the parent first, then its own lock (the cascade in `archive_locked` takes only the child lock). Restore of a child needs a live parent (409). The delete of a project session now removes its children in the runner too. `GET /sessions/{s}/delegates` filters by trigger. `session_updated` goes out for the parent after each count change (create, archive, restore, rollback, delegate create, and a failed parent archive). `ensure_started` starts a side chat with `delegate: true` and, without a stored file, with `fork_from`.
- Client core: `Store::children`, `side_chats`, `load_children(parent, archived)`, `create_side_chat`, `server_children`. `delegates` and `server_delegates` return delegates only, so the UI does not show a side chat as a delegate before WI-051. The loads keep a child that an event added while the request was in flight.
- UI fixture: a side chat copies the transcript of its parent. It has the children list, `child_count`, the archive cascade and the restore rule.
- Docs: `docs/design.md` sections 5, 9.1, 9.2.2 (new), 11 and 14, and the protocol README.
- Tests: runner (fork flags, resume, retry, empty parent, bad paths), db (trigger counts, migration), server (`tests/side_chats.rs`, 13 tests), client core (3), fixture (1).

### Review (codex gpt-6.1-terra, high)

Fixed:

- `fork_from` check was a text prefix: now it rejects `..` and symbolic links out of the session directory.
- `load_children` and `load_delegates` dropped a child that an event added during the request: now they keep it (`touched` clock, as the session list does).
- `server_delegates` returned side chats and the UI would show them as delegates: it returns delegates only now.
- A failed parent archive left the old `child_count` in the clients: the error path publishes the parent.
- Renamed `open_delegates` to `open_children`.

Not changed:

- A side chat of a parent without a session file starts with a new pi id, so a retry after a partial failure can make a second empty session file. Nothing is lost, because the server sends no prompt before it stores the file. The orphan file is small.
- A failed create leaves the forked file in `/ws/sessions` (small). Nothing removes it.
- A side chat pi process gets the delegate service entry (`prepare_session(.., delegate = true)`) that nobody reads. It is a small memory entry until the runner stops.

## Follow-ups

- WI-051: the UI. Use `Session.child_count` for the card count (the mailbox counts cached delegates by `parent_session_id`). Use `Store::children` and `load_children` for the children tab, and `server_children` where all kinds are needed.
- Runner: do not make a delegate state entry for a side chat (needs a flag in `start_session`, or a `side_chat` start mode).
- Runner: remove the forked file of a side chat that failed to start (a `remove_session` option).
- A check on the local stack with the real model (by the orchestrator, after WI-051): the side chat knows the parent conversation.
