# WI-016: Scheduler in the server

- Status: in-progress
- Wave: 3
- Depends on: WI-006, WI-010, WI-012
- Path: `crates/perry-server`
- Branch: ssttevee/scheduler-integration

## Goal

Run workspace schedules in the server (design section 12).

## Scope

- Implement `ScheduleStore` and `RunLauncher` on SQLite and the runner client.
- A 15-second tick loop. Schedule CRUD and `run now` endpoints. `schedule_run` WebSocket events.

## Notes from earlier items

- WI-006: a crash after the store claims a run, but before the launcher starts it, leaves an open run. That run blocks the `skip` and `queue` rules. Add recovery for stale claimed runs at server start.
- WI-006: the store must bump and compare `ScheduleState.revision`.
- WI-006: `catch_up = skip` uses a 60-second grace window. Make it a config value and document it.
- WI-002: map the schedule `worktree_mode` to the session `mode`: `fresh_worktree` gives `worktree` from the default branch, `fixed_branch` gives `checkout` of that branch, `checkout` gives `checkout`. Define the `outcome` values of a schedule run.
- WI-009: link a run to its session in this order: `claim_schedule_run`, then create the session with `schedule_run_id`, then `update_schedule_run` with `session_id`.
- Parallel items: WI-016 owns `src/scheduler/` and the schedule handlers. WI-018 owns the config and secrets handlers and the layer push. WI-021 owns `main.rs`, `src/app/` and the real `RunnerClient` adapter. A new `RunnerClient` trait method must have a default body that returns `RunnerError::Unavailable`, so that the parallel branches still build after the merge. The orchestrator connects the parts after the merges.
- Expose a function that starts the scheduler loop (for example `scheduler::spawn(state, config) -> JoinHandle`). Do not edit `main.rs`. Replace the 501 in `POST /schedules/{id}/run`.

## Acceptance criteria

- Tests with a fake clock and the fake runner.

## Log

## Follow-ups
