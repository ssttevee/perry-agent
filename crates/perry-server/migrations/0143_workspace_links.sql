-- Workspace links (WI-143, design-v9 section 2).
--
-- A link joins two workspaces, both ways, until a person removes it. A row is one pair.
-- `workspace_a < workspace_b` (the ids as text) makes the pair unique.
--
-- `workspace_messages` records each message that a session sent to a session of a linked
-- workspace. It is for the rate limit and for a later audit view. The session and user ids are
-- plain text, so that the record stays when a session goes. `link_id` becomes NULL when the
-- link is removed.
--
-- The migration only adds tables (AGENTS.md "Database migrations").
CREATE TABLE workspace_links (
    id          TEXT PRIMARY KEY,
    workspace_a TEXT NOT NULL REFERENCES workspaces (id) ON DELETE CASCADE,
    workspace_b TEXT NOT NULL REFERENCES workspaces (id) ON DELETE CASCADE,
    created_by  TEXT NOT NULL REFERENCES users (id),
    created_at  TEXT NOT NULL,
    CHECK (workspace_a < workspace_b),
    UNIQUE (workspace_a, workspace_b)
);

CREATE INDEX workspace_links_b ON workspace_links (workspace_b);

CREATE TABLE workspace_messages (
    id              TEXT PRIMARY KEY,
    link_id         TEXT REFERENCES workspace_links (id) ON DELETE SET NULL,
    from_session_id TEXT NOT NULL,
    to_session_id   TEXT NOT NULL,
    sent_by         TEXT NOT NULL,
    created_at      TEXT NOT NULL
);

CREATE INDEX workspace_messages_sender ON workspace_messages (from_session_id, created_at);
CREATE INDEX workspace_messages_link ON workspace_messages (link_id, created_at);
