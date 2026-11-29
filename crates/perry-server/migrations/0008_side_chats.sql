-- Side chats and the children API (WI-047, design-v3 sections 5 and 6).
--
-- - the trigger value `side_chat`.
-- - `sessions.child_count`: the number of children (delegates and side chats) of a session
--   that are not archived. Triggers keep it up to date, so every path (the API, the cascade
--   of a delete) counts the same way. A change of the count also raises `rev` of the parent,
--   so a client that gets the parent in a later answer keeps the newer count.
--
-- This file has the number 0008 although 0009 exists in the history of the branches. sqlx
-- applies a migration that is not in the table `_sqlx_migrations`, also when a higher
-- version is there (the test `migration_0008_applies_after_0009` checks this).
--
-- The CHECK change uses the `writable_schema` steps of migration 0004 (see there for why a
-- table rebuild is not safe). The `CREATE TRIGGER` statements after it change the schema
-- cookie, so each connection reads the new schema.
PRAGMA writable_schema = ON;
UPDATE sqlite_schema
   SET sql = replace(
        sql,
        'CHECK (trigger IN (''manual'', ''schedule'', ''delegate''))',
        'CHECK (trigger IN (''manual'', ''schedule'', ''delegate'', ''side_chat''))')
 WHERE type = 'table' AND name = 'sessions';
PRAGMA writable_schema = RESET;

ALTER TABLE sessions ADD COLUMN child_count INTEGER NOT NULL DEFAULT 0;
UPDATE sessions SET child_count = (
    SELECT COUNT(*) FROM sessions c
     WHERE c.parent_session_id = sessions.id AND c.archived_at IS NULL);

-- A new child that is not archived.
CREATE TRIGGER sessions_child_insert AFTER INSERT ON sessions
WHEN NEW.parent_session_id IS NOT NULL AND NEW.archived_at IS NULL
BEGIN
    UPDATE sessions SET child_count = child_count + 1, rev = rev + 1
     WHERE id = NEW.parent_session_id;
END;

-- A child that is archived, or restored.
CREATE TRIGGER sessions_child_archive AFTER UPDATE OF archived_at ON sessions
WHEN NEW.parent_session_id IS NOT NULL AND (OLD.archived_at IS NULL) <> (NEW.archived_at IS NULL)
BEGIN
    UPDATE sessions
       SET child_count = child_count + CASE WHEN NEW.archived_at IS NULL THEN 1 ELSE -1 END,
           rev = rev + 1
     WHERE id = NEW.parent_session_id;
END;

-- A child that is deleted while it is not archived (a delete of its parent does this too).
CREATE TRIGGER sessions_child_delete AFTER DELETE ON sessions
WHEN OLD.parent_session_id IS NOT NULL AND OLD.archived_at IS NULL
BEGIN
    UPDATE sessions SET child_count = child_count - 1, rev = rev + 1
     WHERE id = OLD.parent_session_id;
END;
