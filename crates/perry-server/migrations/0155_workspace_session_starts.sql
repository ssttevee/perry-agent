-- WI-155 (design-v9 section 12.2): a message can start a new session.
-- The column marks the record of such a start. The limit of 5 starts for each sender session in
-- one hour counts these rows. The column has a default, so an old server can still insert rows.
ALTER TABLE workspace_messages ADD COLUMN is_session_start INTEGER NOT NULL DEFAULT 0;

CREATE INDEX workspace_messages_starts ON workspace_messages (from_session_id, is_session_start, created_at);
