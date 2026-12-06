# WI-172: Load images built in a workspace into the Docker of the host

- Status: in-progress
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

## Follow-ups
