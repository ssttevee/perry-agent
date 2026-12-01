# WI-122: Fixes for the rollout of a self-update to the workspaces

- Status: in-progress
- Wave: 36
- Depends on: 114
- Path: `crates/perry-server/src/update/`, `crates/perry-server/src/app/pool.rs`, `crates/perry-server/src/docker/`, tests
- Branch: ssttevee/fix-update-rollout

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

## Follow-ups
