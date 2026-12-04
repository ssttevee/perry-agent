-- WI-158 (design-v10 section 4.2): the record of the changes that an agent makes with the
-- tools `perry_session`, `perry_config` and `perry_schedule`. The table is new, so an old
-- server ignores it. The columns have no foreign keys: a row must stay when the session or
-- the user is deleted.
--
-- `result` is `started` (the change is not finished), `done`, `failed`, `refused` (the level
-- or a right forbids it), `denied` (the user said no), `timeout` (no answer) or `cancelled`
-- (the session ended during the wait).
CREATE TABLE agent_actions (
    id TEXT PRIMARY KEY,
    workspace_id TEXT NOT NULL,
    session_id TEXT NOT NULL,
    user_id TEXT NOT NULL,
    tool TEXT NOT NULL,
    action TEXT NOT NULL,
    target TEXT NOT NULL,
    level TEXT NOT NULL,
    confirmed_by TEXT,
    result TEXT NOT NULL,
    created_at TEXT NOT NULL
);

CREATE INDEX agent_actions_workspace_created ON agent_actions (workspace_id, created_at);
CREATE INDEX agent_actions_session_created ON agent_actions (session_id, created_at);
