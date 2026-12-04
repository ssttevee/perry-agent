-- WI-156 (design-v10 section 2.1): private sessions. A private session is visible only to its
-- owner (`sessions.created_by`). A private schedule makes private sessions of its owner.
-- Both columns have a default, so an old server can still insert rows.
ALTER TABLE sessions ADD COLUMN private INTEGER NOT NULL DEFAULT 0;
ALTER TABLE schedules ADD COLUMN private INTEGER NOT NULL DEFAULT 0;
