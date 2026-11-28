-- Scheduler plan state (WI-016).
-- `revision` counts edits and scheduler commits. The scheduler compares it before it commits.
-- `queued_at` is the planned time of the one queued run (overlap = queue).
ALTER TABLE schedules ADD COLUMN revision INTEGER NOT NULL DEFAULT 0;
ALTER TABLE schedules ADD COLUMN queued_at TEXT;

-- `claimed_by` is the token of the server process that created the run. At startup the
-- scheduler closes the open runs that another process claimed.
ALTER TABLE schedule_runs ADD COLUMN claimed_by TEXT;
