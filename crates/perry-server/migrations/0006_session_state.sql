-- Session state fixes (WI-044).
--
-- - `sessions.rev`: a counter that each change of a session row raises. Clients use it to
--   keep the newest `Session` when an HTTP answer and a WebSocket event cross. The server
--   raises it in the SQL of each `UPDATE sessions` (an AFTER trigger would not show in
--   `RETURNING`).
-- - `worktrees.base_commit`: the commit that the session branch started from. A restore
--   uses it to make the branch again. Rows from before this migration have no value.
-- - `session_marks.version`: a counter that each change of a marks row raises.
ALTER TABLE sessions ADD COLUMN rev INTEGER NOT NULL DEFAULT 0;
ALTER TABLE worktrees ADD COLUMN base_commit TEXT;
ALTER TABLE session_marks ADD COLUMN version INTEGER NOT NULL DEFAULT 0;
