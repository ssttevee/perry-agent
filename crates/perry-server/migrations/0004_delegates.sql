-- Delegates (WI-035, design-v2 section 7).
--
-- - `sessions.parent_session_id`: the parent of a delegate session.
-- - `sessions.delegate_key`: `<parent_session_id>/<toolCallId>`. It is unique, so a retried
--   `create_delegate` finds its session again.
-- - the trigger value `delegate`.
--
-- SQLite cannot change a CHECK constraint with ALTER TABLE. A rebuild of `sessions` is not
-- safe here: sqlx runs each SQLite migration in a transaction, where the pragma
-- `foreign_keys` has no effect. So the DROP of `sessions` would delete `session_prompts` and
-- clear `schedule_runs.session_id`. And a rebuild would have to list every column that a
-- parallel migration adds to `sessions`.
--
-- This migration uses the procedure of the SQLite manual for a change of a CHECK constraint
-- ("Making other kinds of table schema changes", the `writable_schema` steps). The change
-- does not touch the stored rows. The two ALTER TABLE statements that follow change the
-- schema cookie, so each connection reads the new schema.
ALTER TABLE sessions ADD COLUMN parent_session_id TEXT REFERENCES sessions (id) ON DELETE CASCADE;
ALTER TABLE sessions ADD COLUMN delegate_key TEXT;

PRAGMA writable_schema = ON;
UPDATE sqlite_schema
   SET sql = replace(
        sql,
        'CHECK (trigger IN (''manual'', ''schedule''))',
        'CHECK (trigger IN (''manual'', ''schedule'', ''delegate''))')
 WHERE type = 'table' AND name = 'sessions';
PRAGMA writable_schema = RESET;

CREATE UNIQUE INDEX idx_sessions_delegate_key ON sessions (delegate_key);
CREATE INDEX idx_sessions_parent ON sessions (parent_session_id, archived_at);
