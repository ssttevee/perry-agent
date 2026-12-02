# WI-125: Self-update for a server in one container

- Status: done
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

What I did:

- `docker/api.rs`, `bollard_api.rs`: new `DockerApi` calls with a default body that fails (so old fakes still compile): `inspect_container_full`, `inspect_image_full`, `create_container_body`, `rename_container`, `set_restart_policy`, `connect_to_network_with` and `kill_container`. `start_container` now treats HTTP 304 as success.
- `docker/spec_copy.rs` (new, pure): `build(old inspect, old image config, new image, update id, env replace)` gives the create body of the new container. It keeps env, labels, command, entrypoint, user, working directory, stop settings and the full `HostConfig`. It leaves out each value that equals a default of the OLD image, so the new image gives its own (`PERRY_BUILD_ID`, labels, health check). It replaces `PERRY_WORKSPACE_IMAGE`, `PERRY_RUNNER_IMAGE` and `PERRY_SERVER_IMAGE` when the old container has them. It binds the anonymous volumes of the old container by name (the image has `VOLUME /data`). It keeps the networks with user aliases and fixed addresses, and drops the short id alias, the MAC and the addresses. It refuses `--rm`, `host` and `container:` network modes.
- `update/container.rs` (new): the helper engine and `perry-server update-container --dir <dir> --id <id> [--resume]` (`main.rs`; it runs before the config load). It mirrors `update.sh`: plan (file `<id>.plan.json`, mode 0600, removed at the end), stop, restart policy `no`, rename to `<name>-pre-<id>`, create, connect the other networks, start, wait (image id check, no early exit, two good answers on the container address on the workspace network), result, remove the old container. Rollback: remove the new container, put back the database copy and delete the WAL files (only when the marker `<id>.newran` exists), rename back, put back the restart policy, start, check. The files and the result format are the same as in the Compose path. The Docker state decides each step, so a run after a stop continues. The helper acts only on the full id of the old container and on a container with the server name and the label `perry.update.server=<id>`.
- `update/settings.rs`, `update/mod.rs`: the mode. Compose labels or `PERRY_DEPLOY_DIR` give the old path (not changed). Otherwise the own container gives the one-container mode (`UpdateSettings.container`). The files are in `<data dir>/update`. Before the backup, `check_container_plan` checks that the container can be copied, that it is on the workspace network, and that the data and update directories are on mounts. The helper runs from the image id of the running server, with `VolumesFrom` the server container, the same user and groups, the workspace network and the restart policy `on-failure:5`. The watch, the resume (`--resume`), the rollout and the tell are the same code. The server removes a finished helper. It acts only on a helper container with the label of the update.
- Docs: `docs/install-manual.md` (section 8), `deploy/README.md` (pointer in 1c), `docs/design-v8.md` (notes for WI-125).
- Tests: 8 tests of the spec copy, 17 tests of the helper (good update, create fails, new server exits, no answer, stop fails, start of the old server fails, old container gone, container that cannot be copied, other image, missing new image, foreign container with the name, resume after the rename, resume with an existing new container, resume in `rolling_back`, old container started again, existing result, parameter check), 8 tests of the manager and the settings in the one-container mode.
- Review by a codex child: I fixed the write error of the marker file, the 304 on start, and the label check of the helper container. I did not change one finding: a database restore that fails is a warning and a note in the result, like `update.sh`. The migration rules of AGENTS.md say that the old server works with the database of the new version.
- Checks on this machine (macOS): `scripts/check-all.sh` passed (all 8 steps, before the review fixes; the Rust tests and clippy ran again after them). `bash deploy/tests/*.test.sh` passed (28, 68, 51). `deploy/e2e.sh` passed in 133 s.
- Live check (own names, a registry on an own port, a bind-mounted dev-auth config; see "What I did not do"): a server as one `docker run` with a bind-mounted config file and the volume. (1) An update to a new tag ended `done`: same name, ports, binds and restart policy, new image defaults (`PERRY_BUILD_ID`, label), `PERRY_WORKSPACE_IMAGE` replaced, old container and helper removed. A workspace with an override moved to the new workspace image. (2) An update to an image that exits at start ended `rolled_back` (the old container with its old id and restart policy, the database copy back). (3) A stop of the helper (`docker stop`, `docker kill`) in the middle: the new server started, and the update resumed and ended `done`; a stop during the rollback: the old server resumed it and ended `rolled_back`. I removed all containers, volumes, network, registry image and image tags of the check.

What I did not do:

- I ran `scripts/check-all.sh` on macOS only (the host of this run), not on Linux and Windows.
- The live check used the dev auth mode (a bind-mounted TOML file with `[auth] mode = "dev"`) and not an OIDC provider. The update code does not depend on the sign-in. The user was made an admin in the database.
- I did not run the Compose update (`deploy/update.sh` did not change; `deploy/tests/update.test.sh` and `deploy/e2e.sh` passed).
- No UI change. The Updates page shows the rows as before; the log path in a result is a path inside the container (`/data/update/<id>.log`).
- The BuildKit cache records with the ids `lw125-*` (about 1.4 GB) are still in the shared cache. `docker builder prune --filter id=...` is not accepted here. A `docker builder prune --filter until=1h` removes them later.

What the orchestrator must check:

- `scripts/check-all.sh` on Linux and Windows. `container.rs` has `cfg(unix)` code for the mode 0600 of the plan file.
- A server with a mounted config file whose `data_dir` is not `/data` (the check needs the data and update directories on mounts).
- A real OIDC sign-in in the one-container mode (WI-124 did this) and the Updates page in the browser.
- That the helper works with an image whose entrypoint passes the arguments to `perry-server` (the image of this repository does). An entrypoint that ignores the arguments starts a second server in the helper container. I saw this with a test image.
- The old and the new server container have the same published ports. While a new container exists and holds the ports, the old container cannot start by hand. A helper that stops with no server must be started again by Docker (the restart policy) or by the new server.

### Orchestrator checks after the merge

- `deploy/tests/*.test.sh`: all passed (28, 68, 51).
- `deploy/e2e.sh`: passed in 176 s.
- `scripts/check-all.sh` on Linux (dev workspace container): all steps ok except two tests in `crates/perry-server/tests/app.rs`: `a_restart_during_a_turn_sends_exactly_one_continue_prompt` and `a_runner_that_goes_away_releases_the_guards`. Both also fail about 2 times in 5 on the commit before this merge, so this item did not cause them. WI-126 fixes them.
- Windows: not run. The Windows executor is offline.

## Follow-ups

- Make the helper refuse to start when its entrypoint does not run `update-container` (for example an env flag that the server checks at start), so that a wrong entrypoint cannot start a second server on the same data.
- Show the mode (Compose or one container) and a log path that the user can read in Settings > Instance > Updates.
- A Linux executor container for the one-container mode, and the update of an executor.
- Remove a leftover `<name>-pre-<id>` container (a failed removal after `done`) at the next server start.
