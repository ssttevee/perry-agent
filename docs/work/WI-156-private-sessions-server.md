# WI-156: Private sessions: server

- Status: done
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

- Done: migration `0156_private_sessions.sql` (`sessions.private`, `schedules.private`, both with a default). The rule is in `Session::visible_to` (users) and `Session::open_to_session` (agents). Every route of a session goes through `AppState::session_access`, which now gives 404 for a private session of another user, also to an admin, and before the check of the workspace right. Lists use `SessionFilter.viewer` and `ScheduleFilter.viewer` in SQL. `hidden_private` counts the sessions for an admin. `DELETE ?force=true` lets an admin delete. `PATCH {private:false}` shares a session with its children. Events use `publish_for_session` (owner only for a private session). Children, forks, schedule runs and sessions that `message_session` starts inherit `private`. `read_thread` (read, search, thread files), `list_linked_sessions`, `message_session`, thread links and the readable set follow section 2.2. `GET /version` sets `private_sessions: true`. Decisions are in `docs/design-v10.md` section 2.4. `docs/design.md` has the session model, the rights and the API outline.
- Tests: `crates/perry-server/tests/private_sessions.rs` (19 tests: owner, second user, admin, viewer role, all routes, lists, events, children, schedule and run, links, read, search, files, list, message, start, switch, forced delete, version) and `private_session_flag` in the wire tests (old client). The two migration lists in `db/tests.rs` have 156.
- Codex plan (gpt-6.1-terra, high): the list of exposure points. All its points are covered, except the attachments (see the design, "Not done").
- Codex review (gpt-6.1-terra, high), three findings:
  - Medium, fixed: the visibility check ran after the workspace right check, so a viewer got 403 for a private session. It runs first now (test added).
  - High, no change: import with a matching `source_id` could show or replace a private session. An imported session is always shared and a session cannot become private, so no private row can match. Revisit if a later item makes imports private.
  - Medium, no change by choice: a fork stays private when its source becomes shared. A fork is a separate top-level session; sharing it by side effect would weaken privacy. The owner shares each one.
- Merge: `main` (WI-157) was merged. WI-157 added `Session.private`, the create fields and `private_sessions`. The merge kept its protocol text and removed my duplicate of `Session.private`.
- Checks: `scripts/check-all.sh` on macOS (merged branch): all steps ok after the two migration lists got 156. Linux and Windows were not run (instruction).

### Orchestrator checks after the merge

- `main` at `b81e6256` (WI-156 and WI-157): `scripts/check-all.sh` on Linux (11 steps) and Windows (10 steps) ok. macOS ok on the branch.

## Follow-ups

- A workspace owner cannot remove a private schedule of another user (for example after the user left). Add an admin path like the forced delete of a session.
- The `perry_schedule` tool (WI-158 and later) must send `private: true` from a private session.
- Decide if the attachments of a workspace need an owner check for private prompts.
