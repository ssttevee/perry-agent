# Perry design, iteration 8: develop Perry with Perry

Status: plan (2026-12-01). This file adds to `docs/design.md` and `docs/design-v2.md` to `docs/design-v7.md`.

## 1. Goal

The user wants to develop Perry with Perry, reliably and durably:

- An agent in a Perry workspace changes the Perry code, builds it and tests it.
- The tests run on Linux, macOS and Windows without manual steps.
- Perry updates itself to the new build. A bad build rolls back automatically.
- After each restart or update, the work continues without a manual step.

### Decisions

| Question | Decision |
|---|---|
| Which stack hosts the development? | One stack: the live stack hosts the development sessions and updates itself. A health check after each update rolls back a bad build. End-to-end tests run on throwaway stacks in the Docker daemon of the workspace container (`deploy/e2e.sh`). |
| Where does a build come from? | The agent builds the images in the workspace container (warm cache, minutes) and pushes them to a local registry service in the stack. The host pulls from it. |
| How do the tests run on three OSes? | With `run_on` calls on the executors, more than one call in one turn. There is no new tool. Section 6 lists the gaps that this iteration closes. |
| What happens to a turn that a restart stops? | Each update restarts the workspace container. Perry then sends one "continue" message to each turn that the restart stopped (section 4). The runner program is not replaced while it runs. |

### What the current code does (2026-12-01)

- A server restart is mostly safe. The workspace containers and the pi processes continue. `RunnerPool::restore` connects again, and the clients get a replay or a `gap`.
- A restart or recreate of the workspace container stops the running turn, and Perry loses the prompt queue, the pending UI requests and the terminals. The session becomes `stopped`. The next prompt resumes the pi session file. Nothing continues automatically.
- The image check recreates only idle workspace containers. A busy one gets `runner_image_outdated`.
- The workspace image has no Rust, rustup or Zig. It runs its own dockerd (privileged). There are no CPU or memory limits.
- Executors get the code as git bundles into one checkout for each session (`<root>/checkouts/<ws>/<session>/`). Each new session builds from a cold cache.
- No part of Perry updates itself. The server rejects an executor only for a different `EXECUTOR_PROTOCOL_VERSION`.

## 2. The development loop

1. The user makes a workspace "Perry dev" with the image `perry-workspace-dev` (section 3) and adds the Perry repository as a project. The executors for macOS and Windows have the label `os=macos` and `os=windows`.
2. The agent changes the code in a worktree.
3. The agent runs `scripts/check-all.sh` in the workspace container (Linux) and, in the same turn, with `run_on` on the macOS and Windows executors (section 6).
4. The agent runs `scripts/dev/images.sh` (section 5). It builds the server, workspace, workspace-dev and executor images with the tag `dev-<short sha>` and pushes them to the local registry.
5. The agent can run `deploy/e2e.sh` against the new images in the Docker daemon of the workspace container.
6. The agent calls the tool `perry_update` with the tag (section 7) and ends its turn.
7. Perry pulls the images, swaps the server, checks its health and rolls back on a failure. Then it recreates the workspace containers with the new images when they are idle.
8. Perry sends the result of the update to the session that asked for it ("updated to dev-1a2b3c4" or "rolled back: <reason>"). The agent continues from there.
9. Executors are updated with `run_on` and `perry-executor upgrade` (section 8), before the server update when the executor protocol changes.

A commit, a push or a release still needs the approval of the user. The agent asks in the session.

## 3. The development image

`docker/workspace-dev/Dockerfile` builds `perry-workspace-dev` `FROM` `perry-workspace` of the same tag. It adds:

- rustup with the toolchains that the repository pins: the root `stable` (with `rustfmt`, `clippy` and `wasm32-unknown-unknown`) and the `ui/` toolchain `1.100.0`. Pin the stable version in the image (for example `1.100.1`), so that a build does not change when Rust releases a new version.
- Zig 0.17.0 (with a SHA-256 check), as in `.github/workflows/desktop.yml`.
- The Linux packages that the UI build and tests need (the list from `scripts/release/desktop-linux.sh` and `.github/workflows/ci.yml`).
- `actionlint`, `shellcheck`, `cargo-zigbuild`.
- `CARGO_HOME=/ws/cache/cargo` and `SCCACHE_DIR=/ws/cache/sccache` (with `sccache` as `RUSTC_WRAPPER`). The caches are on the data volume, so they stay after a recreate.

The image is not part of the release. `scripts/dev/images.sh` builds it, and the release workflow does not.

A workspace uses it through the existing per-workspace image (`workspaces.runner_image`). The admin sets it in Settings > Workspace > General ("Image"). The override is the column `workspaces.image_override`. It is not `runner_image`, because the server writes the image of the last created container to `runner_image`.

### Resource limits

A cargo build can use all the CPUs and memory of the host, and the server runs on the same host. Add `[docker] cpus` and `[docker] memory` (default: no limit) and a per-workspace override. The dev workspace gets, for example, all CPUs minus one and 75% of the memory.

## 4. Continue after a restart

### When a turn counts as stopped

A turn is stopped by a restart when the session was `running` or `waiting_ui`, and then one of these occurred:

- The server finds that the workspace container has a new epoch (a recreate, a crash, a restart of the host or of Docker).
- `RunnerPool::restore` gets `unknown_session` for the session.
- The pi process of the session exits while it is busy (a crash). This is limited to one continue for each turn, so that a pi that crashes each time does not loop.

When the server finds the loss, it writes `interrupted_at`, `interrupt_reason` and the turn id to the `sessions` row in the same transaction that sets `stopped`. So the record stays after a server restart.

### What Perry does

When the workspace container is ready again, the server starts each interrupted session from its pi session file and sends this prompt as the system user:

> [Perry] Your last turn stopped because the workspace container restarted (<reason>). The last tool call may not have finished, and its result may be missing. Check the state of your work, and then continue the task.

For `waiting_ui`, the text also says that the question to the user got no answer.

Rules:

- One continue for each turn. A turn that stops again in the first 60 seconds after its continue is not continued again. The session shows "stopped by a restart" and a "Continue" button.
- A user who stopped the session (Stop, archive) cancels the continue.
- A workspace setting `auto_continue` (default on) turns it off.
- Delegate and side-chat child sessions are continued as other sessions. The parent gets the existing "runner restarted" failure for a delegate that was running, and its own continue prompt tells it to check.

### pi and a missing tool result

The pi session file can end with an assistant message that has tool calls and no tool results. The work item must test what pi 1.7.0 does with `--session` in that case (a live test behind `PERRY_PI_BIN`). If the model API refuses the history, the runner adds a tool result with the text "The tool call was stopped by a restart of the workspace container." for each open tool call before it starts pi. Do not change pi itself.

### What else must stay

- **The prompt queue.** The runner writes the queue of each session to `/ws/sessions/<session file>.queue.json` and reads it at start. A queued prompt goes after the continue prompt.
- **Terminals** stay lost. They end with `RunnerRestarted`, as now. (A durable terminal, for example with tmux or rex, is a later item.)

### As built (WI-112)

- **Data.** Migration `0112_continue_after_restart.sql` adds these columns to `sessions`: `interrupted_at`, `interrupt_reason` (`restart`, `unknown_session`, `process_exit`), `interrupted_turn_id` (the newest prompt), `interrupted_waiting_ui`, `continue_state` (`pending`, `manual`, `sent`) and `continued_at`. It adds `workspaces.auto_continue` (default 1). It adds the system user (`01900000-0000-7000-8000-000000000001`, name "Perry"). The user lists do not show it.
- **Record.** `Db::record_interruption` sets `stopped` and writes the loss in one transaction. It counts only a session that is `running` or `waiting_ui` and not archived. The state is `pending`, unless the setting is off or `continued_at` is less than 60 seconds old. Then it is `manual`. A start of the session (`idle`, `running`, `waiting_ui`) clears the record. `continued_at` stays.
- **Continue.** `sessions::continue_session` takes the session lock, claims the continue in the database (`pending` to `sent`, atomic) and sends the prompt as the system user. Four events start it: a `session_state` event with `stopped` and a `pending` row, the `RunnerConnected` event, the end of `restore` at the server start, and the "Continue" button. An archived workspace never starts a runner for it.
- **Cancel.** `POST /sessions/{s}/abort` and an archive clear the record under the session lock.
- **API.** `POST /sessions/{s}/continue` (the button; `409` when there is nothing to continue). `PATCH /workspaces/{ws}` takes `auto_continue`. The `Session` view has `interruption {at, reason, waiting_ui, continue_state}` while the session is `stopped`.
- **Queue.** The runner writes `<session file>.queue.json` at each `queue_update` (an empty queue removes the file). A new pi process reads it. The first plain prompt that pi accepts (the continue prompt) sends the saved prompts as steer and follow-up prompts. `abort` and `clear_queue` remove the file. `remove_session` removes it.
- **pi and a missing tool result.** pi 1.7.0 adds a tool result "No result provided" for an open tool call when it builds the request (`pi-ai` `transform-messages`). So the runner does not add tool results. See the log of WI-112.
### As built (WI-118)

- **Cause of a recreate.** When the server stops or recreates the workspace container itself (the admin recreate, the image check), the pool sets a stop cause on the connection first. A session that stops then gets the reason `recreate` or `new_image`, and not `process_exit`. The API shows both as `restart`. The continue prompt says "the workspace container restarted (it was created again)" or "(a new image)". The pool does not send the continue at once. The `RunnerConnected` event sends it, when the new runner is ready. After a recreate, the server connects to the new runner at once when a turn waits for its continue. Without such a turn, it does not start the workspace.
- **Dead container.** When the runner connection is lost, the pool starts one recovery task for the workspace. The task asks the host to start the container (`WorkspaceHost::recover`). The host starts it only when the database says that it should run (the state `starting`, `running` or `error`, the same rule as the reconcile), the workspace is not archived, and Docker does not show a running container. An admin stop, an idle stop, an archive and a recreate in progress give no start. A failed start (for example an image pull error) is tried again after 2, 5, 15 and 60 seconds, and then each 5 minutes. The task ends when the pool does not hold the connection any more. Each failure and each start is a log line. Then the continue follows as usual.
- **Open session page.** When the runner does not know a session after a restart (`unknown_session`), the server writes the interruption and then sends a `gap` for the session. (A gap at each runner stop is not sent: the reload of the entries would start a stopped workspace.) A resync that the runner answers with `unknown_session` gets the result `gap` with no epoch. The client then loads the entries again and follows the events of the new epoch. Before, the client got a plain error and did not know that the replay would not come.

- **Docker.** Workspace containers get the restart policy `unless-stopped`. The reconcile at the server start keeps a running container.

## 5. Local registry and dev builds

### Registry

The compose stack gets a `registry` service (`registry:3`, pinned) in the profile `dev`. `setup.sh --dev` turns the profile on.

- It stores the images in the volume `perry-registry`.
- It publishes its port only on the loopback of the host: `127.0.0.1:5050:5000`. (Port 5000 is in use on macOS.) The host Docker daemon trusts `localhost` registries over HTTP without a setting.
- The workspace containers reach it on the stack network as `perry-registry:5000`. The dockerd of the workspace container gets `--insecure-registry perry-registry:5000` from `entrypoint.sh` when `PERRY_DEV_REGISTRY` is set. The server sets that variable for the workspace containers when the registry is on.
- Garbage collection: `scripts/dev/registry-gc.sh` keeps the 5 newest `dev-*` tags for each image.
- There is no authentication. The registry is only on the loopback and on the stack network. (Hardening is out of scope, as before.)

### Build script

`scripts/dev/images.sh [--push] [--tag <tag>]`:

- The default tag is `dev-<short sha>`, with `-dirty` when the worktree has changes that are not committed.
- It builds `perry-server`, `perry-workspace`, `perry-workspace-dev` and `perry-executor` for the host architecture only, with `docker buildx` and the cache in `/ws/cache/buildkit`.
- It reuses `scripts/release/images.sh` where it can.
- `--push` pushes them as `perry-registry:5000/perry-<name>:<tag>`.

### Build identity

The server and the runner report a build id: `<version>+<git sha>` with `.dirty` when necessary, from `build.rs` (`PERRY_BUILD_ID` overrides it for the image build). `/api/v1/version` gets a `build` field. The health check of section 7 compares it.

## 6. Tests on three OSes with run_on

`run_on` already runs one command on one executor, with a time limit of up to 2 hours and the end of the output. pi runs more than one tool call of a turn at the same time. So three `run_on` calls in one turn are the test matrix. This iteration closes these gaps:

1. **Warm caches.** The executor gives each command `PERRY_CACHE_DIR=<root>/cache/<workspace id>`. It is the same for all sessions of a workspace. `scripts/check-all.sh` uses `CARGO_TARGET_DIR=$PERRY_CACHE_DIR/target` (and `ui-target` for `ui/`) when it is set. Cargo locks a target dir, so two sessions at the same time wait for each other and do not break it. `perry-executor doctor` shows the cache size, and `uninstall --purge` removes it.
2. **`check-all.sh` on macOS and Windows.** It must pass on the macOS executor and on the Windows executor (Git Bash), or skip the parts that do not apply (for example the wasm check) with a clear message. It writes a short summary at the end (the steps, pass or fail, the failed tests), so that the end of the output that `run_on` returns is enough.
3. **Toolchains on executors.** `docs/executors.md` gets a section "Executors for Perry development" with the setup for macOS and Windows: rustup, Zig, Git Bash, Node. `perry-executor doctor --dev` checks them.
4. **Instructions for the agent.** `AGENTS.md` gets a section "Checks on three OSes". It tells the agent to run `scripts/check-all.sh` locally and with `run_on` on `os=macos` and `os=windows` in one turn, and how to read the summary.

## 7. Self-update with rollback

### Trigger

- `POST /api/v1/admin/update` (instance admin) with `{ "tag": "dev-1a2b3c4" }` or with explicit image references. It returns at once with an update id.
- The agent tool `perry_update` (in the Perry pi extension) calls it with the session id of the caller. The tool is only for the sessions of an instance admin.
- Settings > Instance > "Updates" shows the current build, the last updates and their results, and a field for a tag or a server image name.

### Steps

1. **Check.** The server pulls the new server image through the host Docker daemon (`localhost:5050/perry-server:<tag>`) before it changes anything. A failed pull ends the update with an error and no change.
2. **Record.** The server writes the update to the `updates` table: id, from images, to images, the session to tell, and the state `started`.
3. **Back up.** The server makes a consistent copy of the SQLite database (`VACUUM INTO`) next to it: `perry.db.pre-<update id>`.
4. **Swap.** The server starts a one-shot updater container from the pinned `docker:<version>-cli` image (it has the compose plugin). The updater mounts the Docker socket and the deploy directory at the same path as on the host (`PERRY_DEPLOY_DIR`, which `setup.sh` writes to `compose.env`). It runs `deploy/update.sh <update id>`:
   1. Write the new `PERRY_SERVER_IMAGE` to `compose.env`. Keep the old value in `.generated/update/<id>.env.prev`.
   2. Run `docker compose up -d perry-server`.
   3. Wait up to 120 seconds until `/healthz` answers and `/api/v1/version` reports the new `build`.
   4. On a failure: stop the server, put back the old `compose.env`, put back the database copy, run `docker compose up -d perry-server` again, and write the reason to `.generated/update/<id>.result`.
5. **Finish.** The server that starts (new, or old after a rollback) reads `.generated/update/<id>.result` (or finds itself healthy with the new build), and sets the state to `done` or `rolled_back`.
6. **Workspace images.** After `done`, the server makes the new workspace image the default (the `updates` row overrides `[docker] workspace_image`). A workspace with an image of the same repository (for example `perry-workspace-dev`) moves to the new tag. The image check then recreates each workspace container when it is idle. The agent ended its turn after `perry_update`, so the dev workspace is idle too. When a new workspace container does not get ready in 120 seconds, the server puts the old image back for that workspace and recreates it again.
7. **Tell.** The server sends the result to the session in the update row, after its workspace container is ready, as a system prompt: "[Perry] The update to dev-1a2b3c4 finished." or "[Perry] The update to dev-1a2b3c4 was rolled back: <reason>. The log is in <path>."

### Rules

- One update at a time. A second request gets `409`.
- An update that the server does not finish in 10 minutes is `failed`. The updater result file decides what happened.
- Database migrations must work with the old server for one version: add columns and tables, and do not remove or rename them in the same version. The database copy covers the rest. The writes of the seconds between the backup and a rollback are lost. This is accepted.
- The updater keeps the log in `.generated/update/<id>.log`.
- Without the `dev` profile, the same steps work with release tags from `ghcr.io` (`{ "tag": "0.0.2" }`). This is the base for an "update available" feature later.

### Implementation notes (WI-114)

These points are different from, or more exact than, the steps above.

- **The request answers at once.** `POST /api/v1/admin/update` writes the row in the state `pulling` and answers `202` with it. A task pulls the server, workspace and executor images and the updater image. A failed pull sets the row to `failed` with the reason. Nothing else changed, and the session gets the result prompt. The `409` check uses a unique index on the rows `pulling` and `started`.
- **Images.** A tag means `<registry>/perry-<name>:<tag>`. The registry is `PERRY_UPDATE_REGISTRY`, or `localhost:5050` when the dev registry is on, or `ghcr.io/ssttevee`. A request can give the three images instead.
- **The files of an update** are in `.generated/update/` (mounted in the server at `/var/lib/perry/update`): `<id>.params` (the server writes it before the updater starts), `<id>.state`, `<id>.env.prev`, `<id>.reason`, `<id>.log` and `<id>.result`. The first line of the result is `done`, `rolled_back` or `failed`.
- **`update.sh` is POSIX `sh`.** The image `docker:<version>-cli` is Alpine and has no `bash`. The script needs `docker compose` and `wget`.
- **The health check** does not compare the `build` field of `/api/v1/version`: the updater does not know the build id of the new image. It checks that the server container runs, does not restart, has the new image name in its config, and that `/api/v1/version` answers. It needs two good checks in a row.
- **Rollback** stops the server, puts back `compose.env`, restores the database copy in the data volume with a helper container (`docker run` with the volume of the Compose label `com.docker.compose.volume=perry-data`), and starts the old server. The old server finds the row in the state `started` (the copy was made after the row was written) and the result file `rolled_back`.
- **At start**, the server finishes a row that is `started`: it reads the result. With no result and no running updater container (`perry-updater-<id>`), it runs `update.sh --resume <id>`. After two launches with no result the row is `failed`. A row `pulling` at start is `failed`: the server stopped during the pull.
- **Workspace images.** The newest `done` update gives the instance default workspace image (it replaces `[docker] workspace_image`). A workspace override that points to `perry-workspace` or `perry-workspace-dev` moves to the new tag. The rollout calls the image check of each workspace (a busy workspace is tried again for 120 seconds). When the new container does not get ready, the workspace gets its old image again (as an override) and is created again.
- **The tell.** The server sends the result prompt after the rollout. An update that has a session and no `told_at` is told again at the next start. A session that is gone or archived counts as told.

### Implementation notes (WI-127): an update to a local image

- **Pull or local.** An image that comes from a tag is pulled, because a tag can move. An image name (the API fields `server_image`, `workspace_image` and `executor_image`, or the single field) uses the image from the local Docker, and the server pulls it only when it is missing. A pull that fails stops the update before the first change, as before. The updater image of the Compose mode is always pulled. The choice lives in the update task. It is not in the database, because a server that restarts does not repeat the check.
- **One field.** The `tag` field of the API, the field of the Updates page and the `perry_update` tool take a tag or a full server image name. A value with `/` or `:` is an image name. The server then uses `<prefix>perry-workspace:<tag>` and `<prefix>perry-executor:<tag>` with the prefix and the tag of the server image. A server image with a digest and no tag has no tag to copy, so the request must give the other images. The row has no tag then, and the Updates page shows the server image.
- **Same image.** After the server gets the target server image, it compares its image ID with the image ID of the container that runs now (Compose and one container). Equal IDs fail the update before the first change. A tag that moved to the same image fails the same way.
- **Workspace overrides.** A workspace override of this stack moves to the registry prefix and the tag of the new workspace image (before, always to the registry of the tags). The override image is also used from the local Docker for an image name.

### Implementation notes (WI-125): a server in one container

A server that runs as one `docker run` container (WI-124) has no Compose project, so step 4 differs. The other steps, the update row, the files, the result format, the resume, the rollout and the tell are the same code.

- **Mode.** The server uses the Compose path when `PERRY_DEPLOY_DIR` or the Compose labels exist. Otherwise it uses the one-container mode when it finds its own container. A listen address on the loopback interface turns the update off.
- **Helper.** The updater is a container from the image of the running server (by image ID), with `VolumesFrom` the server container (same data volume and Docker socket), the same user, and the workspace network. It runs `perry-server update-container --dir <update dir> --id <id> [--resume]`. It uses the Docker API (bollard), not a shell. It has the restart policy `on-failure`. The server removes it when the update is final.
- **Swap.** The helper makes the plan (the create body from the inspect data, with the defaults of the old image left out), stops the old container, sets its restart policy to `no`, renames it to `<name>-pre-<id>`, creates the new container with the label `perry.update.server=<id>`, connects its other networks and starts it. It checks the new server by the address of the container on the workspace network, with the image ID check and two good answers.
- **Rollback.** It removes the new container (it must be stopped first), puts back the database copy only when the new container ran (and removes `perry.db-wal` and `perry.db-shm`), renames the old container back, puts its restart policy back, starts it and checks it. When the old container is gone the result is `failed`.
- **Safety.** The helper acts only on the old container (the full ID in the parameter file) and on a container with the server name that has the label of its own update. Another container with that name is never changed. The plan file has the environment of the server. It has the mode 0600 and the helper removes it at the end.
- **Resume.** The Docker state decides each step, and the file `<id>.state` is a log. A state `rolling_back` stays until the rollback ends.

## 8. Executor upgrade

- `perry-executor upgrade --binary <path>`: check that the file runs (`<path> --version`), copy it next to the current program, and swap them when no command runs. Then start again:
  - Linux and macOS: `exec` the new program with the same arguments.
  - Windows: rename the running `.exe` to `.old`, move the new one in, start it, and exit. The next start deletes `.old`.
- `perry-executor upgrade --release <version>`: download the archive of the GitHub release for the target, check it against `SHA256SUMS`, and then do the same.
- For a dev build, the agent builds the executor on the executor itself with `run_on` (`cargo build -p perry-executor --release`, with the warm cache of section 6) and then runs `perry-executor upgrade --binary <path>`. The upgrade happens after the `run_on` command ends.
- The Linux executor of the stack is a container. `perry_update` updates it with the image (`perry-executor:<tag>`).
- **Protocol range.** The server accepts the executor protocol versions from `EXECUTOR_PROTOCOL_MIN` to `EXECUTOR_PROTOCOL_VERSION`. The executor accepts the same range for the server. A change that is not compatible raises both numbers in two steps. So the update order (executors first, or the server first) does not break the connection.

## 9. Recovery cases

| Case | What happens |
|---|---|
| The server restarts or crashes | As now. The sessions continue. Executor commands that were running fail, and the agent sees the error. |
| The workspace container restarts or crashes | Section 4: the interrupted turns get one continue. The queue stays. |
| The workspace container is dead and Docker does not start it (`docker kill`, an out-of-memory kill) | The server notices the lost connection and starts the container with a back-off (section 4, WI-118). Then the continue follows. |
| An admin recreates the container, or the image check does | The reason is `restart` with the cause "created again" or "a new image". The server connects to the new runner at once, and the continue follows. |
| The host or Docker restarts | Compose starts the stack (`restart: unless-stopped`). The workspace containers get `restart: unless-stopped` too, and the server reconciles them at start. Then section 4. |
| A new server build does not start | The updater rolls back (section 7). The session gets the reason. |
| The updater stops in the middle | Each step writes its state first. A new run of `deploy/update.sh --resume <id>` (the server starts it at its start when the update row is `started` and the result file is missing) completes or rolls back. |
| A new workspace image does not start | The server puts the old image back for that workspace (section 7, step 6). |
| An executor upgrade fails | The old program stays. `upgrade` changes nothing until the new program runs `--version`. |

## 10. Work items

| WI | Title | Depends on |
|---|---|---|
| WI-111 | Dev workspace image, cache dirs and resource limits | — |
| WI-112 | Continue the turns that a restart stopped; keep the queue | — |
| WI-113 | Local registry, `scripts/dev/images.sh` and the build id | 111 |
| WI-114 | Self-update with rollback (`perry_update`, `deploy/update.sh`, Settings > Updates) | 112, 113, 118 |
| WI-115 | `perry-executor upgrade`, the protocol range and `PERRY_CACHE_DIR` | — |
| WI-116 | `check-all.sh` on macOS and Windows, the summary, `AGENTS.md` and the executor docs | 115 |
| WI-117 | Bootstrap: the "Perry dev" workspace on the live stack and the first full loop (orchestrator, with the user) | 111–116 |

WI-111, WI-112 and WI-115 can run in parallel.

## 11. Later

- A durable terminal (tmux or rex) so that a terminal also survives a restart.
- Replace the runner program without a restart of pi (fd handoff), if the continue of section 4 is not enough.
- An "update available" notice for release versions.
- GUI checks of the desktop app on the macOS executor.
- Authentication for the registry and an allow list for `perry_update`.
