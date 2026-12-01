# WI-114: Self-update with rollback

- Status: in-progress
- Wave: 35
- Depends on: 112, 113, 118
- Path: `crates/perry-server` (updates table, admin API, updater container, workspace image rollout), `deploy/update.sh`, `docker/runner/pi/perry/` (tool `perry_update`), `ui/perry-ui` (Settings > Instance > Updates), `docs/`
- Branch: ssttevee/self-update

## Goal

See `docs/design-v8.md` section 7. An agent calls `perry_update` with a tag. Perry swaps the server, checks its health, rolls back on a failure, moves the workspaces to the new image and tells the session the result.

## Scope

- `updates` table and `POST /api/v1/admin/update`, `GET /api/v1/admin/updates`. One update at a time (`409`).
- Steps 1 to 7 of section 7: pull first, record, `VACUUM INTO` backup, one-shot updater container (`docker:<version>-cli`, pinned) with the Docker socket and `PERRY_DEPLOY_DIR` at the same path, finish at the next start, workspace image rollout with a fallback to the old image, the result prompt to the session.
- `deploy/update.sh <id>` and `--resume <id>`: each step writes its state first. Log in `.generated/update/<id>.log`, result in `.generated/update/<id>.result`.
- Tool `perry_update` in the Perry pi extension: only for sessions of an instance admin. It returns the update id and tells the agent to end its turn.
- Settings > Instance > Updates: current build, the last updates and their results, a tag field and an "Update" button.
- The Linux executor container of the stack gets the new `perry-executor` image in the same update.
- Release tags from `ghcr.io` work the same way without the dev profile.
- Write the rule for migrations (section 7, "Rules") into `AGENTS.md`.

## Acceptance criteria

- Server tests with a fake Docker runtime: the steps, the `409`, the result at the next start (done, rolled back, missing result → resume), the workspace image fallback, the result prompt.
- A shell test for `deploy/update.sh` with a fake `docker` on the `PATH`: success, health failure → rollback, resume.
- On the live stack (orchestrator, with the user): an update to a good tag, and an update to a tag whose server exits at start → rollback. Give the times in the log.
- `scripts/check-all.sh` passes.

## Log

## Follow-ups
