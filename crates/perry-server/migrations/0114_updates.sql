-- Self-update (WI-114, design v8 section 7).
--
-- One row for each update. The row is written before anything changes, and the database
-- copy `perry.db.pre-<id>` is made after the row has the state `started`. So a rollback
-- restores a database that has the row in the state `started`, and the old server finishes it.
--
-- `pulling`: the server pulls the images. Nothing has changed yet.
-- `started`: the updater container runs, or must be started again (`deploy/update.sh --resume`).
-- `done`, `rolled_back`, `failed`: final states. `failed` also means: the update did not finish
-- in time, or could not start.
--
-- At most one update is `pulling` or `started` (the unique index). A second request gets 409.
CREATE TABLE updates (
    id TEXT PRIMARY KEY,
    tag TEXT,
    from_server_image TEXT NOT NULL,
    to_server_image TEXT NOT NULL,
    from_workspace_image TEXT NOT NULL,
    to_workspace_image TEXT NOT NULL,
    from_executor_image TEXT NOT NULL,
    to_executor_image TEXT NOT NULL,
    -- The session that gets the result prompt. NULL for an update from Settings.
    session_id TEXT REFERENCES sessions(id) ON DELETE SET NULL,
    state TEXT NOT NULL CHECK (state IN ('pulling', 'started', 'done', 'rolled_back', 'failed')),
    reason TEXT,
    backup_path TEXT,
    created_at TEXT NOT NULL,
    finished_at TEXT,
    -- When the server sent the result prompt (or found that it cannot).
    told_at TEXT
);
CREATE UNIQUE INDEX updates_one_running ON updates ((1)) WHERE state IN ('pulling', 'started');
CREATE INDEX updates_created ON updates (created_at);
