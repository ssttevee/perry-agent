# WI-030: Session marks (settle and seen)

- Status: todo
- Wave: 8
- Depends on: —
- Path: `crates/perry-protocol`, `crates/perry-server`, `crates/perry-client-core`, `ui/fixture`
- Branch:

## Goal

Store the per-user "settled" and "seen" state of sessions, so that the sidebar mailbox (WI-032) can group sessions. See `docs/design-v2.md` section 4.4.

## Scope

- Migration: table `session_marks(user_id, session_id, settled_at NULL, seen_at NULL)`, primary key `(user_id, session_id)`, foreign keys with `ON DELETE CASCADE`.
- Protocol: `SessionMarks {session_id, settled_at, seen_at}`, `PutSessionMarks {settled: Option<bool>, seen: Option<bool>}`, the client WebSocket message `session_marks`.
- Server:
  - `GET /workspaces/{ws}/session-marks` (`View`) → `{items}` for the caller.
  - `PUT /sessions/{s}/marks` (`View`) → the new marks. Put the handlers in a new module `api/marks.rs`.
  - Send `session_marks` only to the WebSocket connections of the same user.
- Client core: load the marks with the sessions of a workspace, keep them in the store and the cache, apply `session_marks` events, and a command to set them. Expose a helper that answers "settled", "done (unread)" for a session and a time `now` (the 7-day auto-settle rule is here, in the client).
- UI fixture: the two endpoints and the event.
- Docs: `docs/design.md` sections 5 and 14, and `crates/perry-protocol/README.md`.

## Acceptance criteria

- Server tests: rights, per-user isolation (user B does not see the marks of user A), settle then new activity → not settled, WebSocket event only to the same user.
- Client core tests for the helper (settled, unsettled by activity, auto-settle after 7 days, done/unread).
- Root and `ui/` pass fmt, clippy and tests.

## Log
