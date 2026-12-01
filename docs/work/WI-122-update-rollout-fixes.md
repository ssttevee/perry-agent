# WI-122: Fixes for the rollout of a self-update to the workspaces

- Status: done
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

### Log, part 2: idle runners with no connection (branch ssttevee/recreate-idle-runners)

What I did:

- Cause (from the live check): `restore` connects only to workspaces with a session that looks alive. After a server restart an idle runner has no pool slot. `runner_busy` said `NoConnection` (busy), and `check_image_drift_all` visited only the slots. So the runner never moved.
- Decision: I chose the second design, not "connect for the check". A connection from the check would need the resync, the connect hook and the settle time, and it can start a continue as a side effect. No connection means that no prompt can run through this server. So the index tells if the runner is needed. The reason: it is simpler and has no side effect on the runner.
- `busy_reason` no longer returns busy for "no slot". Without a slot it skips the connection and guard checks. It then checks the pending continues (new `BusyReason::PendingContinue`) and the index (`running` or `waiting_ui` session). A database error is busy. A slot that exists keeps the old rules (down, new connection, guards). The kind `no_connection` is gone.
- WI-112: a session that was `running` when the server stopped gets `stopped` with an interruption record (pending continue) from `restore` or `evict`. `PendingContinue` keeps the runner until the continue has run. A continue that has run holds the runner through its `running` session. So a recreate does not lose a turn. A new container has no pi process, so a turn that runs in the old one could not survive a recreate.
- New `BusyReason::Restoring` and `RunnerPool::set_restoring`: the app sets it before the restore, and clears it after `restore` and `continue_all`. Before that the pending continues are not yet recorded. This also covers the update rollout, which calls `check_image_drift_outcome` directly.
- `check_image_drift_all` visits the slots and the workspaces with a running container. New method `WorkspaceHost::running_workspaces` (default empty). `WorkspaceRuntime::running_workspaces` lists the managed containers that run. Under the lifecycle write lock, a workspace with no connection must be in this list, else the outcome is `Unknown`. So a stopped runner is never started by the check.
- Tests: five unit tests in `app/pool.rs` (idle no-slot runner is recreated, stopped container is not started, working session keeps it, pending continue keeps it, restore keeps it), `running_workspaces_lists_only_running_containers` in `docker/tests.rs`, and `an_idle_runner_without_a_connection_is_created_again` in `tests/app.rs` (full app with the fake host). They fail with the old behaviour (checked with a temporary patch).
- Code review (codex): a stopped workspace with no connection now gives `Unknown`, where it gave `Busy` before. The rollout does not retry for `Unknown`. I kept this. The old `Busy` for a stopped runner was by accident (a 30 times retry and a false "busy" note). The next start of a stopped container makes a new container from the current image (`ensure_running`). A failure of that start is then a normal start error, not a rollout fall-back of the override.
- A design child (codex) reviewed the plan. I used its points: the restore gate, the running check under the lock, no slot made by the check (`peek_slot`), and a database error is busy.

What I did not do:

- Terminals. A terminal command that runs in a container with no connection is not seen, so a recreate ends it. This is the same as an unwatched terminal on a connected runner today. I accept it. A fix needs a terminal list from the runner before the check.
- A test for the race "a prompt arrives while the check runs". The write lock and the second `busy_reason` call (with `last_use`) already cover this, and the code is unchanged.
- No test of `restore` with a gap. The restore flag is a plain switch.
- `last_use` split: still open (see Follow-ups).

What the orchestrator must check (live):

- After an update, the idle workspaces (Demo, Perry dev, Work) must move to the new image within about 5 minutes after the restore. The log shows `the runner uses an old image; it is created again`.
- A workspace with an old image and a session that works must stay (`kind="session_status"` or `session_guard`).

## Follow-ups

- Split `last_use`: passive reads must not set it.
- A test harness for `RunnerPool` with a fake runner connection, to test `busy_reason` end to end.
- (done in part 2) Check workspaces that have no pool slot or no connection in the image check.
- Terminals in a runner with no connection are not protected from a recreate. Ask the runner for its terminals before the check.

### 2026-12-01, orchestrator live check (update to dev-8d9e47d)

- The server swap worked: build `0.0.1+8d9e47d84fc0`, state `done`.
- The new server pulled the new override image `localhost:5050/perry-workspace-dev:dev-8d9e47d` in the rollout. (The pull phase ran in the old server, which did not have the fix yet.)
- No workspace moved in 8 minutes. No browser tab was open on them. The new log names the cause for all three workspaces (Demo, Perry dev, Work):
  `the busy reason of the runner changed ... kind="no_connection" reason=there is no connection to the runner`
- Cause: after a server restart, the pool has no connection to an idle runner. Nothing makes one until a user opens the workspace. The image check counts "no connection" as busy, so an idle workspace never moves. This also explains the old "Work" workspace.
- Status stays `review`. The fix is the next step (see Follow-ups).

## Follow-ups (orchestrator)

- The image check must handle a runner with no connection. For example: connect to the runner for the check without setting `last_use`, then use the normal rules (sessions, guards). Or: when there is no connection and the index has no `running` or `waiting_ui` session, the runner is idle. Keep the "connection came up a short time ago" rule for a new connection.

### 2026-12-01, orchestrator live check of part 2 (update to dev-37a82b3)

- The update was `done`. The server runs build `0.0.1+37a82b31229d`.
- No browser tab was open on the workspaces. All three idle workspaces moved to the new image in less than 40 s after the restore:
  - Demo: `localhost:5050/perry-workspace:dev-37a82b3`.
  - Perry dev (override): `localhost:5050/perry-workspace-dev:dev-37a82b3`.
  - Work: from the old `perry-runner:dev` to `localhost:5050/perry-workspace:dev-37a82b3`. This closes the backlog item of the "busy" Work workspace.
- The log shows "the runner uses an old image; it is created again" for each.
- Not checked live: a workspace with a running turn during an update (it must stay, and the continue must come).
