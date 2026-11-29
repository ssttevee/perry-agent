# WI-030: Session marks (settle and seen)

- Status: in-progress
- Wave: 8
- Depends on: —
- Path: `crates/perry-protocol`, `crates/perry-server`, `crates/perry-client-core`, `ui/fixture`
- Branch: ssttevee/implement-session-marks

## Goal

Store the per-user "settled" and "seen" state of sessions, so that the sidebar mailbox (WI-032) can group sessions. See `docs/design-v2.md` section 4.4.

## Scope

- Migration `0003`: session columns `activity_rev`, `last_prompt_at`, `last_run_ended_at`, and table `session_marks(user_id, session_id, settled_rev, settled_at, unsettled_at, seen_rev)` (section 4.4), cascade on delete.
- Server: add 1 to `activity_rev` (and set the times) only for the events of section 4.4: a recorded prompt, `agent_end`, a UI request start, and the change to `error`.
- Protocol: the new `Session` fields, `SessionMarks`, `PutSessionMarks {settled: Option<bool>, seen: Option<bool>}`, the client WebSocket message `session_marks`.
- Server:
  - `GET /workspaces/{ws}/session-marks` (`View`) → `{items}` for the caller.
  - `PUT /sessions/{s}/marks` (`View`) → the new marks. Put the handlers in a new module `api/marks.rs`.
  - Send `session_marks` only to the WebSocket connections of the same user.
- Client core: load the marks with the sessions of a workspace, keep them in the store and the cache, apply `session_marks` events, and a command to set them. Expose one helper with the rules of section 4.4: the group (with the order of precedence) and "done (unread)" for a session, its marks and a time `now`.
- UI fixture: the two endpoints and the event.
- Docs: `docs/design.md` sections 5 and 14, and `crates/perry-protocol/README.md`.

## Acceptance criteria

- Server tests: rights, per-user isolation (user B does not see the marks of user A), WebSocket event only to the same user, `activity_rev` changes for a prompt, `agent_end`, a UI request and `error`, and does not change for an idle stop, usage and tool events. Settle during a run, then the run ends → not settled.
- Client core tests for the helper: settled, unsettled by activity, explicit unsettle, auto-settle after 7 days, `waiting_ui` and `error` stay Active also when settled, the working grace, done/unread with `seen: false`.
- Root and `ui/` pass fmt, clippy and tests.

## Log
