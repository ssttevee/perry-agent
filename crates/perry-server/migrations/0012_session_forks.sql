-- Fork from a message (WI-064). The id of the session that this session was forked from. The
-- value is not a foreign key: it stays when the source session is deleted. NULL for all other
-- sessions.
ALTER TABLE sessions ADD COLUMN forked_from TEXT;
