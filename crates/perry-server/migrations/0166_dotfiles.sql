-- Dotfiles (WI-166, design-v11 section 4).
--
-- `dotfiles` holds the files of the instance (`workspace_id` IS NULL) and of each workspace. A
-- path is relative to `$HOME` of the workspace container. A workspace row with `unset = 1`
-- hides the instance file of the same path for that workspace (it has no content).
--
-- `revision` comes from `revision_counter`, as for `config_files`, so `If-Match` works for one
-- file. The unique indexes ignore ASCII case, because macOS and Windows fold case. They are
-- partial, because SQLite treats NULL values as different in a UNIQUE constraint.
--
-- The migration only adds a table (AGENTS.md "Database migrations").
CREATE TABLE dotfiles (
    id           TEXT PRIMARY KEY,
    workspace_id TEXT REFERENCES workspaces (id) ON DELETE CASCADE,
    path         TEXT NOT NULL,
    content      TEXT,
    unset        INTEGER NOT NULL DEFAULT 0,
    updated_by   TEXT NOT NULL,
    updated_at   TEXT NOT NULL,
    revision     INTEGER NOT NULL,
    CHECK (unset IN (0, 1)),
    CHECK ((unset = 1 AND content IS NULL) OR (unset = 0 AND content IS NOT NULL)),
    CHECK (unset = 0 OR workspace_id IS NOT NULL)
);

CREATE UNIQUE INDEX dotfiles_instance_path ON dotfiles (lower(path))
    WHERE workspace_id IS NULL;
CREATE UNIQUE INDEX dotfiles_workspace_path ON dotfiles (workspace_id, lower(path))
    WHERE workspace_id IS NOT NULL;
