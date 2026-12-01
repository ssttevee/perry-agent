# WI-122: Fixes for the rollout of a self-update to the workspaces

- Status: in-progress
- Wave: 36
- Depends on: 114
- Path: `crates/perry-server/src/update/`, `crates/perry-server/src/app/pool.rs`, `crates/perry-server/src/docker/`, tests
- Branch: ssttevee/recreate-idle-runners

## Goal

After a self-update, each idle workspace moves to the new image, also a workspace with an image override. Live findings of the update to `dev-897f05a` (2026-12-01):

1. **Override image not pulled.** The workspace "Perry dev" has the override `localhost:5050/perry-workspace-dev:dev-good2`. The update changed the override to `...-dev:dev-897f05a`, but did not pull that image. The server logged "the workspace image is not present; the runner keeps its container" and the workspace stayed on the old image. The orchestrator pulled the image by hand and used recreate.
2. **Idle workspace stays "busy".** The workspace "Demo" had no `running` or `waiting_ui` session and no command in its container. The first check after the server restart said "busy" (expected: the connection was new). The periodic check (every 300 s) did not move it during the next 10 minutes or more. The workspace "Work" (`01a22999`) has the same problem for a long time (backlog). The log shows the "busy" warning only one time, so the reason is not visible.

## Scope

- Pull each new override image in the update. Recommended: in the pull phase, before the server swap, so that a missing image fails early and changes nothing. A pull failure of an override must not fail the update for the other parts. Then keep the old override for that workspace and add a note to the result text. Decide with the plan, and write the decision in the log.
- Log the reason of each "busy" result at `debug` level (recent use, no connection, new connection, held guard with its kind, session status), and the reason at `info` when it changes.
- Find why Demo stays busy. Likely causes: a terminal guard that is never released after the client goes away, or a guard of a session that is not running. Fix the cause with a test (fake runner).
- Do not change the rule that a workspace with a running session stays on the old image.

## Acceptance criteria

- A test: an update with a retagged override pulls the new override image (fake Docker API), and a failed pull keeps the old override with a note.
- A test for the busy cause that you find.
- `scripts/check-all.sh` passes.
- The orchestrator repeats a live update: Demo and Perry dev move to the new image in 5 minutes when they are idle.

## Log

What I did:

- Override images. The pull phase (`prepare_and_launch`) now pulls each new override image before the swap. The code uses the shared helper `new_override_of`. A failed pull there only logs a warning. The update goes on.
- The rollout calls `ensure_image` before it sets a new override. It pulls the image when it is not present. When this fails, the workspace keeps its old override, and the result text gets a note ("The workspace X keeps Y because the new image is not available").
- Decision: I did not store the pull results in a migration (the plan of the design child proposed it). The rollout runs after the server restart, and the Docker daemon keeps the pulled images. So the rollout checks the image again with `inspect_image`. This needs no migration and is simpler.
- Busy reasons. `runner_busy` now returns `Option<BusyReason>` (recent use, no connection, connection down, new connection, session guard, terminal guard, session status in the index, index error). Each result is logged at `debug`. A change of the kind is logged at `info` ("the busy reason of the runner changed"), also the change to idle.
- Terminal guard race. `terminal_subscribe` took its guard after the runner call. An exit event of the terminal during the call released nothing, and the guard then stayed until the 6 hour limit. The guard is now taken before the call. A failed subscribe releases it only if this call took it (a second watcher keeps the guard of the first). The review found the second case.
- Tests: `an_update_pulls_the_new_image_of_a_retagged_override_before_the_swap`, `a_failed_pull_of_an_override_keeps_the_old_override_and_adds_a_note`, `the_rollout_pulls_an_override_image_that_the_pull_phase_missed`, and guard tests in `app/pool.rs`.

What I did not do:

- I did not prove the cause of the busy Demo workspace. The code has no test harness for the pool with a real runner connection, so I could not make a test of the full path. The live log only shows one reason line, so the cause stays open.
- I did not change `last_use`. Each call of `RunnerPool::client` (also the passive reads of a UI, for example `git` and `fs`) sets it, and then the workspace is busy for 30 seconds. A UI that polls more often than every 30 seconds keeps the workspace busy for ever. This is a strong candidate. A fix needs a split between passive reads and operations that start work.
- Other candidates in the code: a watched terminal in an open client (by design busy, quiet limit 6 hours), a stale `running` row in the index, a workspace with no connection (`NoConnection` is busy, and the check only covers workspaces that have a pool slot).
- Checks: only `scripts/check-all.sh` on macOS (no `run_on` tool). The test `removes_only_old_checkouts` failed once, and passed on the next run (known flaky). `a_restart_during_a_turn_sends_exactly_one_continue_prompt` failed once under load and passed three times alone.

What the orchestrator must check (live):

- Do the update to a new tag. Set the log level of `perry_server::app::pool` to `debug` if possible. Search the server log for "the busy reason of the runner changed" and "the image check: the runner is busy". The `kind` field names the reason.
- If the kind is `recent_use`: find the client that calls the runner at an interval under 30 seconds (UI polling). Then do the `last_use` follow-up.
- If it is `terminal_guard`: look at the `terminal` and `quiet` fields. Look for an open terminal tab or an old watcher.
- If it is `session_status`: the index has a session with `running` or `waiting_ui` that has no guard. Look at the row.
- Check that Perry dev gets the new override image, and that the pull phase logs "pull an image for the update" for it.

What the user must test:

- Update with an idle Demo and Perry dev, with no browser tab open on them. Both must move in 5 minutes. Then open a terminal in Demo and check that it stays busy while the tab is open.

## Follow-ups

- Split `last_use`: passive reads must not set it.
- A test harness for `RunnerPool` with a fake runner connection, to test `busy_reason` end to end.
- Check workspaces that have no pool slot or no connection in the image check (a running idle container with no connection stays busy).

### 2026-12-01, orchestrator live check (update to dev-8d9e47d)

- The server swap worked: build `0.0.1+8d9e47d84fc0`, state `done`.
- The new server pulled the new override image `localhost:5050/perry-workspace-dev:dev-8d9e47d` in the rollout. (The pull phase ran in the old server, which did not have the fix yet.)
- No workspace moved in 8 minutes. No browser tab was open on them. The new log names the cause for all three workspaces (Demo, Perry dev, Work):
  `the busy reason of the runner changed ... kind="no_connection" reason=there is no connection to the runner`
- Cause: after a server restart, the pool has no connection to an idle runner. Nothing makes one until a user opens the workspace. The image check counts "no connection" as busy, so an idle workspace never moves. This also explains the old "Work" workspace.
- Status stays `review`. The fix is the next step (see Follow-ups).

## Follow-ups (orchestrator)

- The image check must handle a runner with no connection. For example: connect to the runner for the check without setting `last_use`, then use the normal rules (sessions, guards). Or: when there is no connection and the index has no `running` or `waiting_ui` session, the runner is idle. Keep the "connection came up a short time ago" rule for a new connection.
