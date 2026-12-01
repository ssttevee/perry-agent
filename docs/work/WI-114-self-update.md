# WI-114: Self-update with rollback

- Status: done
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

### What I did

1. **Database.** Migration `0114_updates.sql` and `db/updates.rs`: the table `updates` (states `pulling`, `started`, `done`, `rolled_back`, `failed`), a unique index that allows one running update, `Db::backup_into` (`VACUUM INTO`). I added the state `pulling` to the design: the request answers at once and a task pulls the images.
2. **Server.** New module `crates/perry-server/src/update/`: `UpdateSettings` (host paths from `PERRY_DEPLOY_DIR` or the Compose labels of the server container), `UpdateManager` (start, pull, record, backup, parameter file, updater container, watch of the result, resume, the 10-minute rule, rollout, tell). `POST /api/v1/admin/update` (`202`), `GET /api/v1/admin/updates`, both for instance admins. `ContainerSpec` got `command` and `auto_remove`. `WorkspaceRuntime` has a run-time default image (`set_default_image`); the newest `done` update sets it at start. `RunnerPool::check_image_drift_outcome` tells what the check did.
3. **Updater.** `deploy/update.sh` (POSIX `sh`, because `docker:<ver>-cli` is Alpine): steps, state files, `--resume`, rollback with the database restore through a helper container, a health check of the container image name and of `/api/v1/version`. `deploy/compose.yaml` passes `PERRY_DEPLOY_DIR` and others to the server and mounts `.generated/update`. `setup.sh` always writes `PERRY_DEPLOY_DIR`, makes `.generated/update`, and writes `PERRY_UPDATE_REGISTRY` with `--dev`.
4. **Tool.** `perry_update` in `docker/runner/pi/perry/update.ts`. New runner request `start_update` (protocol, runner loopback `POST /update`, server handler). The server checks that the session belongs to the workspace of the runner and that its creator is an instance admin now.
5. **UI.** Settings > Instance > Updates (`views/settings/updates.rs`), store and client calls in client-core (`http/updates.rs`, `store/updates.rs`), fixture routes.
6. **Docs.** `AGENTS.md` has the migration rule. `deploy/README.md` section 1c. `docs/design-v8.md` has "Implementation notes (WI-114)" with the differences from the design.
7. **Tests.** Server: 24 tests with a fake Docker, a fake host and a fake rollout (steps, `409`, `403`, `501`, done, rolled back, missing result with resume, 10-minute rule, pull failure, rollout and fallback, busy workspace, tell, API). `deploy/tests/update.test.sh` (43 checks, fake `docker`, runs in `check-all.sh`). JS: 6 tests. UI: 4 tests.
8. **Real test.** A throwaway compose project `wi114` (busy-box servers, the real `docker:27.5.1-cli` updater container with the socket and the same-path mount): a good update took 17 s (with the image pull). A bad image (exits at start) rolled back in 35 s with a 20 s limit; `compose.env` and the database copy were back (the WAL file was removed). I removed the project, the network, the volume and the images. The image `docker:27.5.1-cli` stays in the local Docker.
9. **Review.** A codex review found four points. I fixed all: a busy workspace that is changed late now has a fallback task; a final update without a session now gets its rollout after a restart (`told_at` marks the end of the rollout for all updates); only the newest `done` update sets the default image; the updater stops the new server (`docker kill` as a second try) and does not restore the database when the server still runs.

### What I did not do

- No run on Linux and Windows (no `run_on` tool in this session). `scripts/check-all.sh` passes on macOS.
- No update against the live stack, no push, no tag.
- The health check does not compare the `build` field of `/api/v1/version` (the updater does not know the new build id).
- The late fallback task of a busy workspace is in memory. A server restart in that time loses it.
- No UI for the notes of a workspace fallback (only in the result prompt).

### What the orchestrator must check (live acceptance)

Prepare: the live stack needs the server of this branch first, because the old server has no update code.
1. Add `PERRY_DEPLOY_DIR=<absolute deploy dir>` to `deploy/.generated/compose.env` (it has it since WI-113). Add `PERRY_UPDATE_REGISTRY=localhost:5050` (optional, it is the default with the dev registry). `mkdir deploy/.generated/update`.
2. Build and push the images of this branch (`scripts/dev/images.sh --push --tag dev-<A>` in the dev workspace). Put `perry-server:dev-<A>` in `compose.env` (`PERRY_SERVER_IMAGE`) and run `docker compose ... up -d` once (the compose file now mounts `.generated/update`). Check `curl .../api/v1/version`.
3. Make a second tag `dev-<B>` of the same code (or a new commit) and a bad tag: for example `docker tag` of an image whose server exits at start (a `perry-server` image with `CMD ["false"]`, pushed to `localhost:5050/perry-server:dev-bad`; the workspace and executor images of `dev-bad` can be the images of `dev-<A>` pushed under that tag).
Good update (the agent in the dev workspace, or `curl -X POST .../api/v1/admin/update -d '{"tag":"dev-<B>"}'` with an admin cookie):
4. Expect `202` and then Settings > Instance > Updates shows "Pulling", "Updating", "Done". Write the time from the request to `done`.
5. The server restarts. `curl .../api/v1/version` has the new build. The dev workspace container is created again (new image), and the session gets "[Perry] The update to dev-<B> finished." (`docker logs perry-perry-server-1` shows the steps). `deploy/.generated/update/<id>.log` and `.result` exist. The Linux executor container (if it runs) has the new image.
Bad update:
6. Start the update to `dev-bad`. Expect: the server goes away, comes back with the old image after about 2 minutes, the update is `rolled_back`, the session gets "[Perry] The update to dev-bad was rolled back: the new server did not run and answer in 120 seconds. The log is in ...". The database copy `perry.db.pre-<id>` is in the volume `perry-data`. Write the times.
7. Check WI-119: after the update the open session page must show the new turn.
8. Do not run the live test while another update runs (`409`).

### What the user must test

- Settings > Instance > Updates in the desktop app and the web app: the list, the "Update" button with the second click, the state text while the server restarts (the page loses the connection for a short time).
- The agent flow: ask the agent to build, push and call `perry_update`. The agent must end its turn, and the result message must arrive after the restart.

### Notes for other work items

- Files of other items that I changed in a small way: `crates/perry-client-core/src/{http,store}.rs` (one `mod updates;` line each) and new files `http/updates.rs`, `store/updates.rs`; `app/pool.rs` (`check_image_drift_outcome` and `DriftOutcome`, the old function calls it); `api/sessions.rs` (new `send_system_prompt`); `crates/perry-server/src/db/tests.rs` (the migration list has 114).
- A new migration of WI-119 must also be added to the list in `db/tests.rs`.

### Orchestrator live check (2026-12-01)

Prepare: `scripts/dev/images.sh --push --tag dev-0995de3` in the Demo workspace container (warm cache: 444 s; the cold run in WI-113 took 1344 s). On the host: `dev-good2` = the same images under a new tag; `dev-bad` = a server image `FROM ...:dev-0995de3` with `ENTRYPOINT ["/bin/false"]` (workspace and executor images of `dev-0995de3`). `PERRY_SERVER_IMAGE=localhost:5050/perry-server:dev-0995de3` in `compose.env`, then `docker compose ... up -d perry-server`.

1. **First update from an agent:** the Demo agent did not have `perry_update`, because the workspace container still ran the image from before WI-114 (the tool is in the pi extension of the workspace image). Expected for the first update. The good update came from the admin API instead.
2. **Good update** (`POST /api/v1/admin/update {"tag":"dev-good2"}`): `202` with the state `pulling`. The updater log: swap at +1 s, healthy at +3 s, `done` at +4 s. The Linux executor container moved to `perry-executor:dev-good2`. The Demo workspace container was busy at the first image check and moved to `perry-workspace:dev-good2` 30 s later. The other workspace (`01a22999`) stays on its old image, because the server counts it as busy (the known backlog item about open terminals).
3. **Bad update from the agent** (new Demo session: "call perry_update with dev-bad, then end your turn"): the agent called the tool and ended its turn. The server went away (502). At +127 s the updater started the rollback ("the new server did not run and answer in 120 seconds"), put back `compose.env` and the database copy `perry.db.pre-<id>` (volume `perry_perry-data`), and started the old server. `rolled_back` at +130 s. The session got "[Perry] The update to dev-bad was rolled back: ... The log is in ...", and the agent replied with the result.
4. **Settings > Instance > Updates** lists both updates with their states and the log path. Finding: the build shows twice on the page ("Server build ..." at the top and "Current build: ...").

Not checked: a second request during an update (`409`), the resume of a stopped updater.

## Follow-ups

- Keep the late fallback of a busy workspace in the database, so a restart does not lose it.
- Show the update steps (pull, swap, check) in the Updates page, and the notes of a workspace fallback.
- Compare the `build` field of `/api/v1/version` with the expected build id (the registry image could carry it as a label).
- "Update available" for release tags from `ghcr.io` (design v8, section 7, last rule).
- `perry-executor upgrade` of other machines is WI-117/other items, not this one.
- Updates page: the build shows twice ("Server build ..." and "Current build: ..."). Keep one. (Live check, 2026-12-01.)
- The first update after a release that adds `perry_update` cannot come from the agent, because the old workspace image has no tool. Document it in `docs/dev-with-perry.md` (WI-117). (Live check, 2026-12-01.)
