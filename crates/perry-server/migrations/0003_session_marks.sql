-- Session marks (WI-030, design v2 section 4.4).
-- `activity_rev` counts the meaningful activity of a session: a recorded prompt, the end of
-- a run, the start of a UI request and the change to `error`. Nothing else changes it.
ALTER TABLE sessions ADD COLUMN activity_rev INTEGER NOT NULL DEFAULT 0;
ALTER TABLE sessions ADD COLUMN last_prompt_at TEXT;
ALTER TABLE sessions ADD COLUMN last_run_ended_at TEXT;

-- The settle and seen state of one session for one user.
CREATE TABLE session_marks (
    user_id       TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    session_id    TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    settled_rev   INTEGER,
    settled_at    TEXT,
    unsettled_at  TEXT,
    seen_rev      INTEGER,
    PRIMARY KEY (user_id, session_id)
);
CREATE INDEX session_marks_session ON session_marks(session_id);
