-- Side chats, version 2 (WI-063). The id of the last pi entry that came from the parent when
-- the side chat forked. The runner reads it from the forked file. NULL for other sessions.
ALTER TABLE sessions ADD COLUMN fork_entry_id TEXT;
