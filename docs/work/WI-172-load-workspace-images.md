# WI-172: Load images built in a workspace into the Docker of the host

- Status: done
- Wave: 59
- Depends on: –
- Path: `crates/perry-server` (a new admin route, `docker/`, `update/`), `crates/perry-runner`, `crates/perry-protocol`, `docker/runner/pi/perry/update.ts`, `scripts/dev/images.sh`, `docs/dev-with-perry.md`, `docs/design-v11.md` (a new section), `docs/install-manual.md` section 8
- Branch: `ssttevee/load-workspace-images`

## Goal

An agent that develops Perry in a Perry workspace builds the images in the Docker daemon of the workspace container (`scripts/dev/images.sh`). The server update (`perry_update`, `POST /admin/update`) uses images of the Docker of the host. The images of the workspace daemon are not visible to the host.

Design v8 section 5 moves the images through a local registry. A user does not want to run a registry. Give a second path with no registry: the server copies the images from the Docker daemon of a workspace into the Docker of the host. Then the agent does the full loop in Perry: change, check, build, load, update.

## Scope

1. A way for the server to read `docker save <images>` from the Docker daemon of a workspace container as a stream. Do not hold the archive in memory, and do not send it as messages of the runner link (`MAX_LINK_MESSAGE_BYTES` is 15 MiB, and the images have several GB). Choose the transport in the plan: for example an HTTP route of the runner listener with the runner token, or a Docker exec of the server in the workspace container. Say why.
2. The server loads the stream into the Docker of the host (bollard `import_image`). The answer lists the loaded image names and ids.
3. Route: `POST /api/v1/admin/images/load` `{workspace, images: [name]}`. Only an instance admin. 400 for a bad name, 404 for an image that is not in the workspace daemon, 502 or 507 with the Docker error for a failed load.
4. Agent tool: a new tool `perry_load_images` (or an option of `perry_update`), with a list of image names. It loads from the workspace of the session. The level is the same as the update (design v10 section 4.1). After the load, the agent calls `perry_update` with the full name of the loaded server image.
5. The update with a full local server image name must find the matching local workspace image (and move a dev override to the matching local `perry-workspace-dev` image, as design v8 section 7 does for a registry). Check what the update does today with names that have no registry prefix (`perry-server:dev-<sha>`), and fix the gaps.
6. `scripts/dev/images.sh` without `--push` already builds local images. Make sure its names fit the load and the update. Print the next step (the load and the update) at the end.
7. A failed load changes nothing on the host except the layers that Docker kept. A stream that breaks gives a clear error.
8. Docs: `docs/dev-with-perry.md` section 2 step 5 (build in the workspace, load, update; the registry stays as the other path), a new section in `docs/design-v11.md`, and `docs/install-manual.md` section 8.
9. Tests: the route with a fake Docker (load, a missing image, not an admin), the transport, the tool, the name rules of point 5.

## Acceptance criteria

- `scripts/check-all.sh` passes on Linux, macOS and Windows.

## Log

**Plan.** I asked Codex (`gpt-6.1-terra`, effort high) for a plan before the code. The plan chose a Docker exec of the server. I followed it, with one change (see "Level").

**Transport: a Docker exec of the server in the workspace container.** The server finds the running container by its Perry labels, resolves each name to an image ID with `docker image inspect`, and runs `docker image save -- <ids>` (no shell, no TTY). The output goes chunk by chunk through a queue of 4 entries into bollard `import_image_stream`. Reasons: the server already has the Docker socket; no new archive endpoint, no new use of the runner token; a clear end (the exit code of `docker save`); it works with Docker Desktop. A runner HTTP route would need a second channel next to the link, and it has sent its headers when the save fails. Details are in `docs/design-v11.md` section 6.

**What I did.**
- `DockerApi`: new calls `exec_collect`, `exec_stream`, `import_image_stream` and `tag_image`, with the bollard code (`docker/api.rs`, `docker/bollard_api.rs`). The stderr of an exec is bounded to 64 KiB.
- `docker/load_images.rs`: the name rules, the container check, the resolve step, the save and the load, the check of the IDs in the host, and the tags last. The save uses IDs, so the archive has no names. A load that fails before the tag step changes no name of the host.
- `UpdateManager::load_images`: one load at a time (409), and a deadline of 40 minutes. The deadline drops the stream, so the save ends and the lock is free.
- Route `POST /api/v1/admin/images/load` (instance admin; 400, 403, 404, 409, 502, 503, 507). Runner request `load_images` and answer `images_loaded` (only names and ids on the link), runner route `POST /load-images` (wait 45 minutes), pi tool `perry_load_images` (uses `node:http`, because `fetch` stops after 5 minutes without headers).
- `scripts/dev/images.sh` prints the load and update steps. The names already fit (`perry-<name>:<tag>`).
- Docs: `docs/dev-with-perry.md` section 2 step 5, `docs/design-v11.md` section 6, `docs/install-manual.md` section 8.
- Tests: names, the load with chunks and tag order, a missing image, a failed save, a broken stream, no space, an archive without an image, a container that is not usable, busy, the deadline, the route (admin, codes), the runner request, the runner route, the wire format, the pi tool, and an update with the local names.

**Level.** Codex proposed a row in the level table of design v10 (private: confirm, shared: no). I did not do this. The item says "same as the update", and `perry_update` is not in that table: it checks that the session creator is an instance admin, and it has no confirmation. `perry_load_images` does the same. This is also why it uses its own runner request and not `AgentAction`. A change of the level is a decision of the user. The user kept this level (2026-12-06): a load changes no running container, and a confirmation must be on `perry_update` too if it is added later.

**Point 5 (names without a registry prefix).** I checked the update code. `perry-server:dev-<sha>` is already a full image name (it has `:`), the siblings are `perry-workspace:dev-<sha>` and `perry-executor:dev-<sha>`, the dev override moves to `perry-workspace-dev:dev-<sha>`, and the images are used from the local Docker with no pull. I found no bug, so I made no change in `update/`. A test now covers the whole flow. Two limits remain: a value with no `:` and no `/` is read as a tag of a registry (the docs and the tool text say to give the tag), and an override image that is not in the host only gives a warning (see Follow-ups).

**Codex review (`gpt-6.1-terra`, effort high) of `068ac218..2b0112d3` (the review ran once; I did not ask for a second review of the fixes).** Findings and state:
- High: a stopped caller (tool abort, runner disconnect or timeout) leaves the server task running. Fixed: a server deadline of 40 minutes in `UpdateManager::load_images` (shorter than the 45 minutes of the runner route), with a test that uses a stalled stream. I did not add a signal from the runner to the server for an abort or a disconnect; the deadline covers it. Open (low): a stalled load holds the lock until the deadline.
- Medium: the exec reader noticed a dropped consumer only at the next stdout chunk. Fixed: it waits on `tx.closed()` too. No unit test, because it needs a real Docker daemon.
- Medium: names such as `a..b` passed the check. Fixed: the check follows the Docker grammar for path components and registries. Tests added.
- Low: `conflict` became 502 on the runner route. Fixed, with a runner test. The test also showed that the body of `POST /load-images` must refuse unknown fields (as `/agent-actions` does), so the body cannot name a session. Fixed.
- Low: the manual and the tool text said a failed load changes no name. Fixed: they say "before the tag step", and the manual names the rare tag failure.

**Checks.** `scripts/check-all.sh` on macOS with `CARGO_BUILD_JOBS=4` and `PERRY_SKIP_UI=1`: all steps pass (fmt, clippy, test, deploy, dev tools, pi extension). I skipped the four `ui/` steps because this machine cannot clone the ghostty source (no SSH key for the git fetch in the build script of `libghostty-vt-sys`); this is not a Zig problem. This item changes no file in `ui/`, and the UI does not use the runner enums. I did not run the Linux and Windows checks. The orchestrator runs them.

Orchestrator (2026-12-06): checks of the merge `82f4d102`.
- Linux, in a Perry workspace container (dev image): all steps pass except one executor test, `without_a_running_executor_the_swap_is_direct`, that failed with `ETXTBSY`. This was a race in `check_binary` of the executor (not in this item). Fixed in `01ff496f` (the spawn tries again on `ETXTBSY`); the upgrade tests then passed 8 times in the container.
- Windows: all checks passed, including the `ui/` steps.

Fix (image IDs of two stores). In production the workspace Docker uses the containerd image store (`.Id` is the digest of the image index), and the host uses the classic store (the ID is the config digest). So the host never had the ID of the workspace, and the load failed with "the archive did not contain the image". Now `load_images` saves and loads one archive for each distinct image, and takes the host ID from the one `Loaded image ID:` line of the load answer. `DockerApi::import_image_stream` returns the reported IDs, and the `quiet` option is off. An answer with no ID, or with more than one ID, is an error and nothing is tagged. The names get the IDs of the host, and `LoadedImage.id` is the host ID. The fake Docker now gives other IDs to the host. Planned with and reviewed by `gpt-6.1-terra`. Shared layers are sent once for each archive; this costs some time, not space.

## Follow-ups

- Tell the agent when a workspace override image (for example `perry-workspace-dev:<tag>`) is not in the host Docker. Today the update logs a warning, the rollout fails after 120 seconds, and the workspace keeps its old image. A check in the update start could name the missing image at once.
- Pass an abort or a disconnect of the runner to the server, so a stalled load stops at once and not at the deadline.
- Copy images from an executor Docker (images built with `run_on`) into the host.
- Show the progress of a load (bytes) in the app and in the tool answer.
- A live test with a real Docker daemon for the exec, the stream and the cancel (`#[ignore]`, behind an env var).
- `perry_update` could accept a name with no tag (for example `perry-server`) as `:latest`. Today it reads this as a registry tag.
