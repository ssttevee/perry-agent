# WI-006: Scheduler core

- Status: done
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

### Plan decisions (plan review by codex gpt-6.1-terra)

- Modules: `schedule`, `decision`, `clock`, `driver`, `error`. No tokio. `futures` is a dev-dependency for tests.
- Dependencies: `croner 3.0`, `chrono 0.4`, `chrono-tz 0.10`, `thiserror 2.0`.
- The traits use native `async fn`-style methods that return `impl Future + Send`.
- Accepted from the review: a pure `decide` function; an atomic `commit` with an expected-state check (`Conflict` outcome); a queue of one entry per schedule that releases even when nothing is due; no loop over missed times (the next time comes from one cron lookup).
- Changed from the review: the catch-up `skip` rule uses a `grace` window (default 60 s) so a late tick is not a missed run. The plan did not cover this.

### What I did

- Added `Schedule` (validated 5-field cron and IANA zone, `next_run_after`), `Overlap` and `CatchUp` enums, `decide`, `Clock` (`SystemClock`, `ManualClock`), the `ScheduleStore` and `RunLauncher` traits and `tick`.
- Tests: 33 in `tests/` (schedule, decision, tick). They cover every-minute cron, a daily cron in New York across both DST changes, both catch-up rules, all three overlap rules, queue release, a disabled schedule, an invalid cron, an invalid zone, launch failure, and a state conflict.
- `cargo fmt --check`, `cargo clippy -p perry-scheduler --all-targets -- -D warnings` and `cargo test -p perry-scheduler` pass.
- `Cargo.lock` changed (new dependencies). It is outside the item path but cargo needs the update. Another item can conflict on it: regenerate it with `cargo update -w` if needed.

### Decisions

- DST (behavior of `croner 3.0`, checked by tests): a time in the spring gap runs at the first valid time after the gap. A repeated time in the fall runs once, at the first instant.
- Seconds fields are not allowed in cron (the server ticks every 15 s).
- A disabled schedule: the decision clears `next_run_at` and the queue. `None` for an enabled schedule means "plan from now", so a re-enabled schedule does not catch up.
- `list_due` must return enabled schedules with `next_run_at` NULL or due, schedules with a queued run, and disabled schedules that still have a plan.

### Review (codex gpt-6.1-terra)

- High, fixed: `catch_up = skip` searched the cron again from the stored time. For a spring-gap run, this found the next day and dropped the run. The decision now trusts the stored time when it is inside the grace window. Tests added (decision and tick).
- High, fixed: `commit` compared only the plan state, so a schedule edit between `list_due` and `commit` could pass. `ScheduleState` now has `revision`. The store must bump it on each edit and each commit and compare it in `commit`. A tick test covers it.
- Medium, declined for this crate, added as a follow-up: recovery of a run that the store claimed but the launcher did not start (crash between the two steps). The fix needs storage and a runner query, so it belongs to WI-016.
- I did not start a second review. The fixes were small.

## Follow-ups

- WI-016: at startup, find `schedule_runs` rows with no `session_id` and no `finished_at` that are older than a short timeout. Close them with outcome `failed` (or launch them again), so they do not block `overlap = skip` or `queue`.
- WI-016: bump `ScheduleState.revision` on every schedule edit (API `PATCH`) and in each `commit`. Compare all fields of `ScheduleState` in `commit` in one transaction.
- WI-016: `POST /schedules/{id}/run` (manual run) is not in this crate. Decide if a manual run follows the `overlap` rule. If yes, add a `decide_manual` function.
- WI-016: the server must validate cron and time zone with `Schedule::new` on create and update, and skip (with a log) any stored row that no longer validates.
- Design: section 12 does not define the grace window for catch-up `skip`. The crate uses 60 s (`DEFAULT_GRACE`). Add this to the design.
