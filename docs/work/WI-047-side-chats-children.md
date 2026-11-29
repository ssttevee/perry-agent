# WI-047: Side chats and the children list

- Status: todo
- Wave: 12
- Depends on: WI-044, WI-046
- Path: `crates/perry-runner`, `crates/perry-protocol`, `crates/perry-server`, `crates/perry-client-core`, `ui/perry-ui`, `ui/fixture`
- Branch:

## Goal

Add side chats and a list of the child sessions of a session. See `docs/design-v3.md` sections 5 and 6.

## Scope

- Migration `0008`: trigger value `side_chat`; `child_count` support (a column kept up to date, or a count in the list query).
- Runner: start pi with `--fork <parent file> --session-id <id>` for a side chat (check the flags against pi 1.7.0 `docs/cli.md`).
- Server: `POST /sessions/{s}/side-chats`, `GET /sessions/{s}/children`, `Session.child_count`, archive of a parent archives its side chats (reuse the delegate archive order and lock).
- Client core and the UI fixture (a fake fork that copies the parent messages).
- UI: the "Side chat" button (top bar and "+" menu), the `chat:<id>` tab with a prompt box and "Open in main view", the "Children" tab, the card count from `child_count`. Replace the WI-036 count from known delegates.
- Docs: `docs/design.md` sections 5, 9 and 14, and the protocol README.

## Acceptance criteria

- Runner test with a fake pi: the fork flags.
- Server tests: side chat create (rights, idempotency, parent rules), children list (both kinds, archived filter), `child_count`, archive cascade.
- GPUI tests: open a side chat, send a prompt in its tab, the children tab lists both kinds, open a child from it.
- A check on the local stack with the real model (by the orchestrator): the side chat knows the parent conversation.
- Root and `ui/` pass fmt, clippy and tests.

## Log
