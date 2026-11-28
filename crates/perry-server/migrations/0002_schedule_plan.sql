-- Scheduler plan state (WI-016).
-- `revision` counts edits and scheduler commits. The scheduler compares it before it commits.
-- `queued_at` is the planned time of the one queued run (overlap = queue).
ALTER TABLE schedules ADD COLUMN revision INTEGER NOT NULL DEFAULT 0;
ALTER TABLE schedules ADD COLUMN queued_at TEXT;
