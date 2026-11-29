-- Side chats, version 2: merge back (WI-066). A side chat adds its text to the next prompt of
-- its parent. A row is pending while `delivered_at` is NULL. A cancel or a replace deletes the
-- row. A delivered row stays as a record.
CREATE TABLE session_merges (
    id                TEXT PRIMARY KEY,
    parent_session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    side_chat_id      TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    text              TEXT NOT NULL,
    created_by        TEXT NOT NULL REFERENCES users(id),
    created_at        TEXT NOT NULL,
    delivered_at      TEXT
);

-- At most one pending merge for each parent.
CREATE UNIQUE INDEX session_merges_pending
    ON session_merges (parent_session_id) WHERE delivered_at IS NULL;

CREATE INDEX session_merges_side_chat ON session_merges (side_chat_id);
