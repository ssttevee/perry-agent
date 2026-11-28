# WI-016: Scheduler in the server

- Status: done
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
- The loop is `Scheduler::run` with an injected clock (`Scheduler::with_clock`). `Scheduler::tick_once` is one step for tests. `spawn(state, config)` uses the system clock.

### What I did

- `db`: migration `0002_schedule_plan.sql` (`schedules.revision`, `schedules.queued_at`, `schedule_runs.claimed_by`). New methods: `list_due_schedules`, `commit_schedule_plan`, `claim_manual_run`, `finish_schedule_run`, `list_open_runs`, `get_session_of_run`, `count_open_runs`. `update_schedule` bumps `revision` and clears `queued_at` when the cron, zone, overlap or enabled flag changes.
- `api/sessions.rs`: the session creation logic is now `create_session_core` (shared with the scheduler). `send_prompt` is `pub(crate)`. `api::mapping` and `api::sessions` are `pub(crate)`.
- `api/schedules.rs`: `run_now` calls `scheduler::run_now`. `PATCH` plans again only when the cron, zone or enabled flag changes. A rename no longer moves a due plan.
- `src/scheduler/`: `SchedulerConfig`, `Scheduler`, `spawn`, `run_now`, `SqliteStore`, `SessionLauncher`, startup `recover`, and run completion (`reconcile` and a runner `SessionState` listener).
- `config.rs`: new `[scheduler]` section: `enabled` (true), `tick_interval_secs` (15), `catch_up_grace_secs` (60), `unseen_run_timeout_secs` (300).
- `schedule_run` events go to the workspace topic and the session topic after a claim, a skip, a start and a finish.
- Tests: `tests/scheduler.rs`, 22 tests with `ManualClock`, in-memory SQLite and `FakeRunner`. They cover the due run and the prompt, no double run, checkout mode, `fixed_branch` and missing project, runner failure rollback, all three overlap rules, queue release, both catch-up rules, the grace window, DST in New York, tick against edit conflict, a disabled schedule, an invalid stored schedule, completion (success, failed, cancelled, timeout, event path), recovery (stale claim, orphan session, started run, manual run), run now, and events.
- `cargo fmt --check`, `cargo clippy --workspace --all-targets --all-features -- -D warnings` and `cargo test -p perry-server -p perry-scheduler` pass.

### Decisions

- Outcome values: `NULL` while open, then `success`, `failed`, `skipped`, `cancelled`. `skipped` rows are created finished. Coalesced queue entries get no row.
- A run finishes `success` when the session settles to `idle` after the scheduler saw it `running`. If no `running` state was seen, `idle` ends the run after `unseen_run_timeout_secs`. This guards against a lost event. A run can end as `success` without proof in that case.
- After a restart, started runs count as seen running.
- Recovery closes the open runs that another process claimed (`claimed_by` differs from this process token) as `failed`. It links an orphan session if one exists. It does not launch again, because pi may have the prompt.
- Run now reads `overlap` inside the claim transaction. It can run a disabled schedule.
- `fixed_branch` fails the run: the runner has no checkout operation. A schedule with no project fails the run.

### Wiring for `main.rs` (WI-021)

```rust
let state = AppState::with_hooks(db, runner, hooks, &config.api);
let scheduler = perry_server::scheduler::spawn(state.clone(), &config.scheduler);
// On shutdown: scheduler.abort();
```

`ServerConfig` already has the `scheduler` field. The orchestrator must renumber `migrations/0002_schedule_plan.sql` if another branch adds a `0002` migration.

### Code review (codex gpt-6.1-terra) and result

- High, fixed: recovery compared `planned_at` with the start time, so a manual run could look stale. Runs now carry `claimed_by` (a process token). Recovery uses it.
- High, fixed: if `get_schedule` failed after the plan commit, `commit` returned an error and the claims stayed open. The lookup for events is now best effort.
- Medium, fixed: run now used the overlap rule from an older read. The claim SQL now reads `overlap`. A test covers it.
- Medium, fixed in part: `started_at` now comes from the clock after the prompt is accepted. Declined: success only after an observed `running` state, with no timeout. A lost event would block `skip` and `queue` for ever.
- Not tested: a database read failure after the plan commit (no fault injection in `Db`).
- No second review: the fixes were small.


## Follow-ups

- Protocol and runner: add `GitOp::Checkout` so `worktree_mode = fixed_branch` can work. Until then the run fails.
- Design: a schedule with no project cannot start a session. Decide if the API must require a project, or if a workspace-wide schedule picks a project.
- Design: add the outcome values, the grace window (`catch_up_grace_secs`) and the run now rule to section 12.
- A `PATCH` reads the schedule, then writes. Two parallel edits can overwrite each other. Add a revision check to `update_schedule`.
- Runner events: a session state event that carries the `schedule_run_id` or an explicit abort would let the scheduler tell `cancelled` from `failed` and drop the timeout guard.
- Run now returns after the prompt is accepted. A long worktree creation holds the HTTP request. Consider a `202` reply and a run that starts in the background.
- Run now with `overlap = queue` returns 409 while a run is open. A queued manual run needs a protocol decision.
- Notifications (design section 12): the `schedule_run` event exists. No ntfy or Gotify target yet.
