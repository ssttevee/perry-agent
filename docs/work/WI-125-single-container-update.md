# WI-125: Self-update for a server in one container

- Status: in-progress
- Wave: 39
- Depends on: 114, 122, 124
- Path: `crates/perry-server` (`update/`, `main.rs`, `docker/`), `docs/install-manual.md`, `deploy/README.md` (section 1c, only a pointer), `docs/design-v8.md` (section 7, a short note)
- Branch: ssttevee/single-container-update

## Goal

WI-124 made a server that runs as one container (`docker run`, no Compose). Its self-update is "not available" today, because the update (WI-114) runs `deploy/update.sh` with `docker compose`. Add a self-update with automatic rollback for this mode. The behavior for the user must be the same as in the Compose stack: Settings > Instance > Updates, `POST /api/v1/admin/update`, the `perry_update` tool, the database copy, the rollback, the resume after a stop, and the move of the workspaces to the new workspace image (WI-122).

## Design (proposal; ask the codex planner to check it)

1. The server finds its mode at start: Compose (labels `com.docker.compose.*` or `PERRY_DEPLOY_DIR`) or one container (WI-124 found its own container id). The Compose path does not change.
2. In the one-container mode, the server pulls the new images first (as today), writes the update record, and makes the database copy `perry.db.pre-<id>`. The update files go to `<data_dir>/update/` (there is no deploy directory).
3. The server starts a helper container from its OWN current image (the old image, known to work), with the Docker socket and the data volume. The helper runs a new subcommand of the server binary, for example `perry-server update-container --id <update id>`. It uses the Docker API (bollard), not a shell script. The helper joins the workspace network, so that it can reach the new server by name.
4. The helper:
   1. Inspects the old server container and its image.
   2. Builds the spec of the new container from the inspect data, with the new image: environment, labels, command, entrypoint, user, working directory, health check, exposed ports, binds and mounts, port bindings, restart policy, networks with aliases, and the other host settings. Leave out the values that came only from the OLD image (for example `Env` entries, labels, `Cmd` and `Entrypoint` that equal the defaults of the old image), so that the new image gives its own defaults (for example `PERRY_BUILD_ID`). Set `PERRY_WORKSPACE_IMAGE` (and the old name, if set) to the new workspace image when the update changes it.
   3. Stops the old container, renames it to `<name>-pre-<update id>`, creates the new container with the old name, and starts it.
   4. Waits up to the update timeout until the new container runs, `/api/v1/version` answers, and the build is the new one.
   5. On success: writes the result file and removes the old container. On failure: stops and removes the new container, puts back the database copy, renames the old container back, starts it, and writes the result file.
   6. Writes a log to `<data_dir>/update/<id>.log`. It must be safe to run again after a stop in the middle (`--resume`), like `update.sh --resume`.
5. The server that starts (new, or old after a rollback) reads the result, sets the update to `done` or `rolled_back`, moves the workspaces to the new image (or puts the old image back), and tells the session. This is the same code as for Compose.
6. The helper container is removed at the end (`auto_remove`, or the server removes it at its next start).

## Scope

- The steps above, with unit tests for the spec copy (inspect data in, create spec out; image defaults left out; env replace), the result and resume states, and the failure paths (create fails, start fails, health fails, the old container is gone).
- The Updates page and the API: no "not available" in the one-container mode. Show the mode if it helps.
- Docs: `docs/install-manual.md` (how the update works, what it needs, how to update by hand), a pointer in `deploy/README.md` section 1c, and a note in `docs/design-v8.md` section 7.

## Out of scope

- A Linux executor container in the one-container mode (there is none).
- Updates of containers that other tools manage (for example a Compose stack that the server cannot see). The Compose path stays as it is.

## Acceptance criteria

- `scripts/check-all.sh` passes on Linux. The orchestrator runs it on macOS and Windows.
- A live check with one `docker run` server (own names, network, volume, ports; an OIDC provider that you start for the test):
  1. An update to a new tag (two local image tags of the server and the workspace image, for example built from this branch with different `PERRY_BUILD_ID` values) ends `done`, the new container has the same name, ports, volumes and environment (with the new image defaults), and a workspace moves to the new workspace image.
  2. An update to a bad image (it exits at start) ends `rolled_back`, the old container runs again with its old name, and the database copy is back.
  3. A stop of the helper in the middle, then a server start: the update resumes or rolls back, and does not stay in progress.
- `deploy/e2e.sh` and `bash deploy/tests/*.test.sh` pass (the Compose path does not change).

## Log

## Follow-ups
