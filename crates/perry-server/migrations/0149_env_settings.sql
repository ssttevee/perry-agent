-- Environment settings (WI-149, design-v9 section 11).
--
-- `env_settings` holds the variables of the instance (`workspace_id` IS NULL) and of each
-- workspace. A workspace row with `unset = 1` removes the instance variable of the same name.
-- SQLite treats NULL values as different in a UNIQUE constraint, so two partial unique indexes
-- keep the names unique at each level.
--
-- `env_revisions` has the revision of each level. `level` is `instance` or a workspace id. A
-- level that has no row has the revision 0. The row stays when the list becomes empty, so a
-- revision never goes back.
--
-- The migration only adds tables (AGENTS.md "Database migrations").
CREATE TABLE env_settings (
    id           INTEGER PRIMARY KEY AUTOINCREMENT,
    workspace_id TEXT REFERENCES workspaces (id) ON DELETE CASCADE,
    name         TEXT NOT NULL,
    value        TEXT,
    unset        INTEGER NOT NULL DEFAULT 0,
    updated_by   TEXT NOT NULL,
    updated_at   TEXT NOT NULL,
    CHECK (unset IN (0, 1)),
    CHECK ((unset = 1 AND value IS NULL) OR (unset = 0 AND value IS NOT NULL)),
    CHECK (unset = 0 OR workspace_id IS NOT NULL)
);

CREATE UNIQUE INDEX env_settings_instance_name ON env_settings (name)
    WHERE workspace_id IS NULL;
CREATE UNIQUE INDEX env_settings_workspace_name ON env_settings (workspace_id, name)
    WHERE workspace_id IS NOT NULL;

CREATE TABLE env_revisions (
    level    TEXT PRIMARY KEY,
    revision INTEGER NOT NULL
);

-- The default of Perry: the only variable that Perry sets at the instance level.
INSERT INTO env_settings (workspace_id, name, value, unset, updated_by, updated_at)
VALUES (NULL, 'XDG_CACHE_HOME', '${PERRY_CACHE_DIR}/xdg', 0, 'system', '2026-12-04T00:00:00.000Z');
