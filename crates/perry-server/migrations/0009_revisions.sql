-- Conditional writes (WI-049).
-- `config_files.revision` is a number that changes at each write of the file.
-- `schedules.edit_revision` counts the edits of a schedule through the API. The older column
-- `revision` also counts the commits of the scheduler, so a client cannot use it.
ALTER TABLE config_files ADD COLUMN revision INTEGER NOT NULL DEFAULT 1;
-- Each write of a config file takes the next value of this counter as its revision. A revision
-- is never used twice, also not after a delete and a new file with the same path.
CREATE TABLE revision_counter (
    id    INTEGER PRIMARY KEY CHECK (id = 1),
    value INTEGER NOT NULL
);
INSERT INTO revision_counter (id, value) VALUES (1, 1);
ALTER TABLE schedules ADD COLUMN edit_revision INTEGER NOT NULL DEFAULT 1;
