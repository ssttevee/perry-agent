# WI-006: Scheduler core

- Status: in-progress
- Wave: 1
- Depends on: WI-001
- Path: `crates/perry-scheduler`
- Branch: `ssttevee/scheduler-core`

## Goal

Pure logic for workspace schedules (design section 12). No database, no network.

## Scope

- Parse and check a cron expression and an IANA time zone (`croner`, `chrono-tz`).
- `next_run_after(schedule, instant)`. Handle DST changes.
- A decision function: given a schedule, the current time, the last planned time and the open runs, return the runs to start now and the new `next_run_at`. Apply `overlap` (`skip`, `queue`, `parallel`) and `catch_up` (`skip`, `run_once`).
- A `Clock` trait so tests control time.
- Traits for the server to implement later: `ScheduleStore` and `RunLauncher`, plus a `tick()` driver that uses them.

## Out of scope

- SQLite storage and the server loop (WI-016).

## Acceptance criteria

- Tests for: every-minute cron, daily cron in a DST zone, missed runs with each catch-up rule, each overlap rule, a disabled schedule, an invalid cron.

## Log

## Follow-ups
