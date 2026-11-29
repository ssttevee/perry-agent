-- Conditional writes (WI-049).
-- `config_files.revision` counts the writes of one file. It starts at 1.
-- `schedules.edit_revision` counts the edits of a schedule through the API. The older column
-- `revision` also counts the commits of the scheduler, so a client cannot use it.
ALTER TABLE config_files ADD COLUMN revision INTEGER NOT NULL DEFAULT 1;
ALTER TABLE schedules ADD COLUMN edit_revision INTEGER NOT NULL DEFAULT 1;
