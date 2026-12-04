# WI-156: Private sessions: server

- Status: in-progress
- Wave: 51
- Depends on: –
- Path: `crates/perry-server` (migration `0156_private_sessions.sql`, the session and schedule db code, every session route, the WebSocket events, `api/linked_read.rs`, the workspace message code, thread links), `crates/perry-protocol` (the `private` field), `docs/design.md`
- Branch: `ssttevee/private-sessions-server`

## Goal

Implement sections 2.1 and 2.2 of `docs/design-v10.md`: a private session is visible only to its owner, only the owner prompts it, its children and schedules are private, and other sessions cannot read it or message it (except a private session of the same owner).

## Scope

1. The migration and the db code (`sessions.private`, `schedules.private`).
2. The create routes (session, chat) take `private`. The `Session` type has `private`.
3. One central check for the visibility of a session, used by every route of a session, the lists, the WebSocket events and the subscriptions. Another user gets 404. Do not add the check route by route without a shared helper.
4. Admin delete with `?force=true`, and the count of hidden private sessions in the list of an admin.
5. Children: delegates, side chats, forks inherit `private` and the owner. A schedule created from a private session is private, and its runs are private sessions of its owner.
6. `read_thread` (read and search), `message_session`, `list_linked_sessions` and thread links follow section 2.2.
7. `PATCH /sessions/{s}` `{private: false}` (owner only, one way, the children follow).
8. Tests: each rule of section 2.2 (a second user, an admin, the owner), the events, the children, a schedule run, read and search, a message, the switch, an old client that ignores the field.
9. Docs: `docs/design.md` (the session model and the rights) and the limit of section 2.2.

## Acceptance criteria

- `scripts/check-all.sh` passes on Linux, macOS and Windows.
- On the live server, a private session of one user is not visible to a second user.

## Log

## Follow-ups
