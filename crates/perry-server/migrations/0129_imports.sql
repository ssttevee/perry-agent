-- Session import (WI-129, `docs/import-format.md`).
--
-- The number 0129 is the work item number. It keeps this file apart from the migrations of
-- the work items that run in parallel.
--
-- Both columns are NULL for a session that was not imported, so an older server can insert
-- rows. An older server does not read them.
--   - `imported_from`: the identity of the thread in the source, as the JSON text of
--     `[source.app, thread.source_id]`. The unique index makes a second import of the same
--     thread in the same workspace fail (the route answers 409).
--   - `imported_source`: the JSON text of the `source` of the manifest (`app`, `version`,
--     `exported_at`). It is information only.
ALTER TABLE sessions ADD COLUMN imported_from TEXT;
ALTER TABLE sessions ADD COLUMN imported_source TEXT;

CREATE UNIQUE INDEX sessions_imported_from
    ON sessions (workspace_id, imported_from)
    WHERE imported_from IS NOT NULL;
