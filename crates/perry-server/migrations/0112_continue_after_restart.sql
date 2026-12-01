-- Continue after a restart (WI-112, design v8 section 4).
--
-- The number 0112 is the work item number. It keeps this file apart from the migrations of
-- the work items that run in parallel.
--
-- When a restart stops a turn, the server writes the loss to the `sessions` row in the same
-- transaction that sets `stopped`:
--   - `interrupted_at`: when the server found the loss.
--   - `interrupt_reason`: `restart` (a new runner epoch or a runner that is down),
--     `unknown_session` (the runner does not know the session) or `process_exit`.
--   - `interrupted_turn_id`: the id of the newest prompt of the session at that time.
--   - `interrupted_waiting_ui`: 1 when a question to the user had no answer.
--   - `continue_state`: `pending` (the server will continue the turn), `manual` (the user must
--     press "Continue") or `sent` (the server claimed the continue and sent it).
--   - `continued_at`: when the server last sent a continue prompt. It stays after the turn,
--     so the 60-second rule works after a server restart too.
ALTER TABLE sessions ADD COLUMN interrupted_at TEXT;
ALTER TABLE sessions ADD COLUMN interrupt_reason TEXT;
ALTER TABLE sessions ADD COLUMN interrupted_turn_id TEXT;
ALTER TABLE sessions ADD COLUMN interrupted_waiting_ui INTEGER NOT NULL DEFAULT 0;
ALTER TABLE sessions ADD COLUMN continue_state TEXT
    CHECK (continue_state IN ('pending', 'manual', 'sent'));
ALTER TABLE sessions ADD COLUMN continued_at TEXT;

-- The workspace setting `auto_continue` (default on).
ALTER TABLE workspaces ADD COLUMN auto_continue INTEGER NOT NULL DEFAULT 1
    CHECK (auto_continue IN (0, 1));

-- The system user: the sender of the continue prompts. It cannot sign in (no OIDC login has
-- this issuer). `list_users` and `search_users` do not return it.
INSERT OR IGNORE INTO users (id, oidc_issuer, oidc_sub, email, display_name, is_admin, created_at, last_seen_at)
VALUES ('01900000-0000-7000-8000-000000000001', 'perry:system', 'system', NULL, 'Perry', 0,
        '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z');
