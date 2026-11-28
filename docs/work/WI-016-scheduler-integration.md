# WI-016: Scheduler in the server

- Status: todo
- Wave: 3
- Depends on: WI-006, WI-010, WI-012
- Path: `crates/perry-server`
- Branch: –

## Goal

Run workspace schedules in the server (design section 12).

## Scope

- Implement `ScheduleStore` and `RunLauncher` on SQLite and the runner client.
- A 15-second tick loop. Schedule CRUD and `run now` endpoints. `schedule_run` WebSocket events.

## Acceptance criteria

- Tests with a fake clock and the fake runner.

## Log

## Follow-ups
