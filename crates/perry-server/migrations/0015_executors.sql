-- Executors (WI-088, design-v6 section 4.1). An executor is a machine that runs commands
-- for sessions. `public_key` is the ed25519 key (base64). `capabilities` is the JSON of the
-- last `hello`. `user_labels` is a JSON object. `workspaces` is a JSON array of workspace ids,
-- or NULL for all workspaces. A revoked executor keeps its row (so the list can show it),
-- but its name is free again.
CREATE TABLE executors (
    id            TEXT PRIMARY KEY,
    name          TEXT NOT NULL,
    public_key    TEXT NOT NULL,
    capabilities  TEXT,
    user_labels   TEXT NOT NULL DEFAULT '{}',
    workspaces    TEXT,
    created_at    TEXT NOT NULL,
    last_seen_at  TEXT,
    last_address  TEXT,
    version       TEXT,
    revoked_at    TEXT
);

CREATE UNIQUE INDEX executors_name_live ON executors (name) WHERE revoked_at IS NULL;

-- One-time enrollment tokens. The table keeps the SHA-256 hash of the token, never the token.
CREATE TABLE executor_enrollments (
    token_hash  TEXT PRIMARY KEY,
    name        TEXT NOT NULL,
    created_by  TEXT NOT NULL,
    created_at  TEXT NOT NULL,
    expires_at  TEXT NOT NULL,
    used_at     TEXT,
    executor_id TEXT
);

-- The executors that ran an exec for a session. The server sends `checkout_remove` for
-- each pair when the session is archived or deleted. There is no foreign key: the pair
-- must outlive the session row until the executor confirms the removal.
CREATE TABLE executor_checkouts (
    session_id   TEXT NOT NULL,
    executor_id  TEXT NOT NULL,
    workspace_id TEXT NOT NULL,
    created_at   TEXT NOT NULL,
    -- Set when the session was archived or deleted: the removal is due.
    removal_due  INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (session_id, executor_id)
);

CREATE INDEX executor_checkouts_executor ON executor_checkouts (executor_id);
