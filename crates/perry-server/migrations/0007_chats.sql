-- Chats: sessions without a project (WI-046).
--
-- `sessions.project_id` becomes nullable. A chat has no project, so it has no worktree and
-- no schedule. Its `cwd` is a directory `/ws/chats/<session id>/` that the runner makes.
--
-- SQLite cannot drop NOT NULL with ALTER TABLE, and a rebuild of `sessions` is not safe
-- (see migration 0004: sqlx runs each migration in a transaction, so the DROP would delete
-- `session_prompts` and clear `schedule_runs.session_id`). This migration uses the
-- `writable_schema` steps of the SQLite manual, as 0004 does. The change does not touch the
-- stored rows. The column definition is the one of migration 0001 (the spaces are the same).
-- The `CREATE INDEX` after the change raises the schema cookie, so each connection reads
-- the new schema.
PRAGMA writable_schema = ON;
UPDATE sqlite_schema
   SET sql = replace(
        sql,
        'project_id        TEXT NOT NULL REFERENCES projects (id) ON DELETE CASCADE',
        'project_id        TEXT REFERENCES projects (id) ON DELETE CASCADE')
 WHERE type = 'table' AND name = 'sessions';
PRAGMA writable_schema = RESET;

-- Lists of the chats of a workspace.
CREATE INDEX idx_sessions_chats
    ON sessions (workspace_id, archived_at, last_activity_at) WHERE project_id IS NULL;
