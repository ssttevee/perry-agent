-- Idempotent session create (WI-034, design v2 section 6.3).
-- A draft makes one `client_request_id`. A second create with the same id from the same
-- user returns the same session.
ALTER TABLE sessions ADD COLUMN client_request_id TEXT;
CREATE UNIQUE INDEX sessions_client_request
    ON sessions(created_by, client_request_id)
    WHERE client_request_id IS NOT NULL;
ALTER TABLE sessions ADD COLUMN create_error TEXT;
