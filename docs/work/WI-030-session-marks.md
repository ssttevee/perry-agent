# WI-030: Session marks (settle and seen)

- Status: done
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

### Plan (codex gpt-6.1-terra, effort high)

- Migration `0003`: three session columns and the `session_marks` table.
- Protocol: `Session` fields, `SessionMarks`, `PutSessionMarks`, `ServerMsg::SessionMarks`.
- Server: `db/marks.rs`; count `activity_rev` in `add_session_prompt`, a new run-end and UI-request update, and `update_session` (only the change to `error`); `api/marks.rs`; a hub method that sends to one user.
- Client core: API calls, store and cache for the marks, the `session_marks` event, and a pure helper module.
- Fixture: the two endpoints, the event, and the activity counter.
- Risks: double counts from a replay, races between a mark write and activity, a stale load.

### Done

- Migration `0003_session_marks.sql`.
- `activity_rev` changes only for: a recorded prompt (`add_session_prompt`, so user, schedule and delegate prompts all count), `agent_end` (`api/state.rs`, `Db::record_run_end`), the start of a UI request (`Db::record_ui_request`, after the hub accepted the request, so a replay does not count twice), and a change to `error` (SQL in `update_session`, only when the old status is not `error`). `last_run_ended_at` is also set for the change to `error`.
- `PUT /sessions/{s}/marks` runs in one transaction. The revision comes from the same statement as the write.
- `Hub::publish_to_user` sends `session_marks` to the connections of one user that subscribed to the workspace or the session.
- Client core: `mailbox` module (`mailbox_state`, `parse_time_ms`), marks in the store and the cache (`Change::SessionMarks`, `ClientStore::session_marks`, `marks_of`, `put_session_marks`). The cache needed no new table: the marks use the generic `docs` table with kind `session_marks`.
- Fixture: the two endpoints, the event, and `activity_rev` and the times.
- Tests: server (`tests/marks.rs`), client core (`mailbox` unit tests, `tests/marks.rs`, cache test), fixture end to end (`ui/desktop/tests/marks.rs`), protocol wire tests.
- Code review by codex gpt-6.1-terra (effort high). Fixed: a runner `agent_end` for a session of another workspace changed that session (now checked first); marks of a removed session stayed in the store memory (now pruned in `set_sessions`).

### Decisions and not done

- Auto-settle with an old `settled_rev`: section 4.4 says "no `settled_rev`". I read it as "not settled now". A `settled_rev` below `activity_rev` is out of date, so such a session can auto-settle 7 days after its last activity. Without this, a session that the user settled once and that had later activity would never auto-settle. The orchestrator must confirm the rule, or change the text of section 4.4.
- The working grace (2 s) applies only to `idle` and `stopped` sessions. `waiting_ui` and `error` are never working.
- The Active "return time" uses the four times of section 4.4 (`created_at`, `unsettled_at`, `last_prompt_at`, `last_run_ended_at`). Section 4.3 lists `last_activity_at` instead. I followed 4.4.
- A load of the marks and a `session_marks` event can cross: if the marks change twice during one workspace load, an older queued event can overwrite the newer loaded value. The marks have no version number. The next change or reconnect repairs it. Not fixed.
- The `session_marks` message does not use the resync or gap logic of the hub.
- The UI does not use the marks yet (WI-032).
- The `perry-ui` test `the_app_renders_cached_sessions_and_opens_one` failed once with "Detected activity on thread tokio-rt-worker" in a full run, and passed in all later runs. I did not change it.

## Follow-ups

- Add a version (for example `updated_rev`) to `SessionMarks`, so that the client can order a loaded value and an event.
- WI-032: use `mailbox_state` for the sidebar groups; call `put_session_marks` for "Settle", "Unsettle" and "seen".
- Confirm the auto-settle rule for an out-of-date `settled_rev` (see above).
- Delegate sessions (WI-035): record the delegate prompt with `add_session_prompt`, so that the counter works for them.
