-- Perry server schema (design section 5).
-- IDs are UUID v7 text. Times are UTC RFC 3339 text with a fixed format.
-- Booleans are integers 0 or 1.

CREATE TABLE users (
    id            TEXT NOT NULL PRIMARY KEY,
    oidc_issuer   TEXT NOT NULL,
    oidc_sub      TEXT NOT NULL,
    email         TEXT,
    display_name  TEXT,
    is_admin      INTEGER NOT NULL DEFAULT 0 CHECK (is_admin IN (0, 1)),
    created_at    TEXT NOT NULL,
    last_seen_at  TEXT NOT NULL,
    UNIQUE (oidc_issuer, oidc_sub)
);

CREATE TABLE api_tokens (
    id            TEXT NOT NULL PRIMARY KEY,
    user_id       TEXT NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    kind          TEXT NOT NULL CHECK (kind IN ('web_session', 'desktop', 'cli')),
    token_hash    BLOB NOT NULL UNIQUE,
    name          TEXT,
    created_at    TEXT NOT NULL,
    last_used_at  TEXT,
    expires_at    TEXT
);
CREATE INDEX idx_api_tokens_user ON api_tokens (user_id);
CREATE INDEX idx_api_tokens_expires ON api_tokens (expires_at);

CREATE TABLE workspaces (
    id                   TEXT NOT NULL PRIMARY KEY,
    slug                 TEXT NOT NULL UNIQUE,
    name                 TEXT NOT NULL,
    owner_id             TEXT NOT NULL REFERENCES users (id) ON DELETE RESTRICT,
    runner_state         TEXT NOT NULL DEFAULT 'none',
    runner_container_id  TEXT,
    runner_image         TEXT,
    created_at           TEXT NOT NULL,
    archived_at          TEXT
);
CREATE INDEX idx_workspaces_owner ON workspaces (owner_id);

CREATE TABLE workspace_members (
    workspace_id  TEXT NOT NULL REFERENCES workspaces (id) ON DELETE CASCADE,
    user_id       TEXT NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    role          TEXT NOT NULL CHECK (role IN ('owner', 'editor', 'viewer')),
    added_by      TEXT NOT NULL REFERENCES users (id) ON DELETE RESTRICT,
    added_at      TEXT NOT NULL,
    PRIMARY KEY (workspace_id, user_id)
);
CREATE INDEX idx_members_user ON workspace_members (user_id, workspace_id);

CREATE TABLE projects (
    id              TEXT NOT NULL PRIMARY KEY,
    workspace_id    TEXT NOT NULL REFERENCES workspaces (id) ON DELETE CASCADE,
    slug            TEXT NOT NULL,
    name            TEXT NOT NULL,
    git_url         TEXT,
    default_branch  TEXT,
    path            TEXT NOT NULL,
    created_at      TEXT NOT NULL,
    archived_at     TEXT,
    UNIQUE (workspace_id, slug)
);
CREATE INDEX idx_projects_workspace ON projects (workspace_id, archived_at);

CREATE TABLE worktrees (
    id           TEXT NOT NULL PRIMARY KEY,
    project_id   TEXT NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
    path         TEXT NOT NULL,
    branch       TEXT NOT NULL,
    base_branch  TEXT NOT NULL,
    created_at   TEXT NOT NULL,
    removed_at   TEXT
);
CREATE INDEX idx_worktrees_project ON worktrees (project_id, removed_at);

CREATE TABLE schedules (
    id             TEXT NOT NULL PRIMARY KEY,
    workspace_id   TEXT NOT NULL REFERENCES workspaces (id) ON DELETE CASCADE,
    project_id     TEXT REFERENCES projects (id) ON DELETE CASCADE,
    name           TEXT NOT NULL,
    cron           TEXT NOT NULL,
    timezone       TEXT NOT NULL,
    prompt         TEXT NOT NULL,
    model          TEXT,
    worktree_mode  TEXT NOT NULL
        CHECK (worktree_mode IN ('fresh_worktree', 'fixed_branch', 'checkout')),
    branch         TEXT,
    overlap        TEXT NOT NULL CHECK (overlap IN ('skip', 'queue', 'parallel')),
    catch_up       TEXT NOT NULL CHECK (catch_up IN ('skip', 'run_once')),
    enabled        INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1)),
    next_run_at    TEXT,
    created_by     TEXT NOT NULL REFERENCES users (id) ON DELETE RESTRICT,
    created_at     TEXT NOT NULL
);
CREATE INDEX idx_schedules_workspace ON schedules (workspace_id);
CREATE INDEX idx_schedules_due ON schedules (enabled, next_run_at);

CREATE TABLE schedule_runs (
    id           TEXT NOT NULL PRIMARY KEY,
    schedule_id  TEXT NOT NULL REFERENCES schedules (id) ON DELETE CASCADE,
    session_id   TEXT REFERENCES sessions (id) ON DELETE SET NULL,
    planned_at   TEXT NOT NULL,
    started_at   TEXT,
    finished_at  TEXT,
    outcome      TEXT
);
CREATE INDEX idx_schedule_runs_schedule ON schedule_runs (schedule_id, planned_at);

CREATE TABLE sessions (
    id                TEXT NOT NULL PRIMARY KEY,
    workspace_id      TEXT NOT NULL REFERENCES workspaces (id) ON DELETE CASCADE,
    project_id        TEXT NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
    pi_session_id     TEXT,
    pi_session_file   TEXT,
    title             TEXT,
    cwd               TEXT NOT NULL,
    worktree_id       TEXT REFERENCES worktrees (id) ON DELETE SET NULL,
    model             TEXT,
    status            TEXT NOT NULL DEFAULT 'idle'
        CHECK (status IN ('idle', 'running', 'waiting_ui', 'error', 'stopped')),
    trigger           TEXT NOT NULL DEFAULT 'manual' CHECK (trigger IN ('manual', 'schedule')),
    schedule_run_id   TEXT REFERENCES schedule_runs (id) ON DELETE SET NULL,
    created_by        TEXT NOT NULL REFERENCES users (id) ON DELETE RESTRICT,
    created_at        TEXT NOT NULL,
    last_activity_at  TEXT NOT NULL,
    archived_at       TEXT,
    cost_usd          REAL NOT NULL DEFAULT 0 CHECK (cost_usd >= 0),
    tokens_in         INTEGER NOT NULL DEFAULT 0 CHECK (tokens_in >= 0),
    tokens_out        INTEGER NOT NULL DEFAULT 0 CHECK (tokens_out >= 0)
);
CREATE INDEX idx_sessions_workspace
    ON sessions (workspace_id, archived_at, last_activity_at);
CREATE INDEX idx_sessions_project
    ON sessions (project_id, archived_at, last_activity_at);
CREATE INDEX idx_sessions_run ON sessions (schedule_run_id);

CREATE TABLE session_prompts (
    id          TEXT NOT NULL PRIMARY KEY,
    session_id  TEXT NOT NULL REFERENCES sessions (id) ON DELETE CASCADE,
    user_id     TEXT NOT NULL REFERENCES users (id) ON DELETE RESTRICT,
    kind        TEXT NOT NULL CHECK (kind IN ('prompt', 'steer', 'follow_up')),
    text        TEXT NOT NULL,
    sent_at     TEXT NOT NULL
);
CREATE INDEX idx_session_prompts_session ON session_prompts (session_id, sent_at);

CREATE TABLE config_files (
    id            TEXT NOT NULL PRIMARY KEY,
    scope         TEXT NOT NULL CHECK (scope IN ('global', 'workspace')),
    workspace_id  TEXT REFERENCES workspaces (id) ON DELETE CASCADE,
    path          TEXT NOT NULL,
    content       TEXT NOT NULL,
    updated_by    TEXT NOT NULL REFERENCES users (id) ON DELETE RESTRICT,
    updated_at    TEXT NOT NULL,
    CHECK ((scope = 'global' AND workspace_id IS NULL)
        OR (scope = 'workspace' AND workspace_id IS NOT NULL))
);
CREATE UNIQUE INDEX uq_config_global_path
    ON config_files (path) WHERE scope = 'global';
CREATE UNIQUE INDEX uq_config_workspace_path
    ON config_files (workspace_id, path) WHERE scope = 'workspace';

-- owner_id is a workspace ID for scope 'workspace' and a user ID for scope 'user'.
-- SQLite cannot give one column two foreign keys. The code checks the owner.
-- Triggers below remove the secrets of a deleted workspace or user.
CREATE TABLE secrets (
    id               TEXT NOT NULL PRIMARY KEY,
    scope            TEXT NOT NULL CHECK (scope IN ('global', 'workspace', 'user')),
    owner_id         TEXT,
    name             TEXT NOT NULL,
    value_encrypted  BLOB NOT NULL,
    updated_at       TEXT NOT NULL,
    CHECK ((scope = 'global' AND owner_id IS NULL)
        OR (scope <> 'global' AND owner_id IS NOT NULL))
);
CREATE UNIQUE INDEX uq_secrets_global_name
    ON secrets (name) WHERE scope = 'global';
CREATE UNIQUE INDEX uq_secrets_owned_name
    ON secrets (scope, owner_id, name) WHERE scope <> 'global';

CREATE TRIGGER trg_workspace_delete_secrets AFTER DELETE ON workspaces
BEGIN
    DELETE FROM secrets WHERE scope = 'workspace' AND owner_id = OLD.id;
END;

CREATE TRIGGER trg_user_delete_secrets AFTER DELETE ON users
BEGIN
    DELETE FROM secrets WHERE scope = 'user' AND owner_id = OLD.id;
END;
