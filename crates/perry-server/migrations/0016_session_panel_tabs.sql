-- The tab list of the right panel of a session (WI-097, design v6 section 11.3).
-- All users of the session share one list. `tabs` is a JSON array. `rev` counts the changes.
-- A session with no row has the empty list and revision 0.
CREATE TABLE session_panel_tabs (
    session_id TEXT PRIMARY KEY REFERENCES sessions(id) ON DELETE CASCADE,
    tabs       TEXT NOT NULL,
    rev        INTEGER NOT NULL
);
