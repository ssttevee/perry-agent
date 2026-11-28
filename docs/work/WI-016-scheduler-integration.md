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

### Plan decisions (plan review by codex gpt-6.1-terra)

- Migration `0002_schedule_plan.sql` adds `schedules.revision` and `schedules.queued_at`. This is a small additive change in `db`. The orchestrator must renumber it if another branch also adds `0002`.
- `commit` is one SQL transaction. It compares `revision`, `next_run_at`, `queued_at` and the open run count. It bumps the revision. `skipped` times become finished run rows with outcome `skipped`. Coalesced times get no row.
- Every schedule edit bumps `revision` (in `db::update_schedule`).
- Run outcome is `NULL` while the run is open. Terminal values: `success`, `failed`, `skipped`, `cancelled`. The first terminal write wins.
- A run is finished only after the prompt was accepted (`started_at` is set). A session that settles to idle finishes the run as `success` only if the scheduler saw the session running. `error` and `stopped` give `failed`. A deleted session gives `cancelled`.
- `fixed_branch` fails the run with a clear error, because the runner has no git checkout operation. A schedule with no project fails the run. `fresh_worktree` gives a worktree from the default branch. `checkout` gives a checkout.
- Stale claims at startup: link an orphan session if one exists, else close the run as `failed`. No relaunch.
- `run now` follows `overlap`: `skip` and `queue` return 409 when a run is open. `parallel` always starts. It does not change `next_run_at`.
- The loop is `run_loop(clock, ...)` with an injected clock. `spawn(state, config)` uses the system clock.

## Follow-ups
