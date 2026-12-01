# WI-111: Dev workspace image, cache dirs and resource limits

- Status: review
- Wave: 33
- Depends on: —
- Path: `docker/workspace-dev/`, `crates/perry-server` (docker config, workspace settings API), `ui/perry-ui` (workspace and instance settings), `docs/perry-server.example.toml`, `docs/concepts.md`
- Branch: ssttevee/dev-workspace-image

## Goal

See `docs/design-v8.md` section 3. An agent in a workspace with the image `perry-workspace-dev` can build and test all of Perry (`scripts/check-all.sh` passes in it). A cargo build cannot use all the resources of the host.

## Scope

- `docker/workspace-dev/Dockerfile`: `FROM` `perry-workspace` (build arg `BASE_IMAGE`, default `perry-workspace:dev`). Add rustup with the pinned stable (rustfmt, clippy, `wasm32-unknown-unknown`) and `1.100.0` for `ui/`, Zig 0.17.0 with a SHA-256 check, the Linux packages for the UI build and tests (see `scripts/release/desktop-linux.sh` and `.github/workflows/ci.yml`), `actionlint`, `shellcheck`, `cargo-zigbuild`, `sccache`.
- Put `CARGO_HOME`, the sccache dir and other caches under `/ws/cache/` (the data volume). Keep `RUSTUP_HOME` in the image.
- Check the workspace user: the files that the agent writes must belong to the user that runs pi.
- Resource limits: `[docker] cpus` (float) and `[docker] memory` (for example `"12g"`), default no limit. A per-workspace override in the `workspaces` table (migration that only adds columns), the admin API and Settings > Workspace > General. Pass them as `NanoCpus` and `Memory` in `HostConfig`. A change takes effect at the next recreate; say so in the UI.
- Settings > Workspace > General: let an instance admin change the per-workspace image (the `runner_image` column exists). Check what the API has now.
- Docs: `docs/concepts.md` (the dev image and the limits), the example config.

## Acceptance criteria

- `docker build -f docker/workspace-dev/Dockerfile .` works on arm64 (the Mac with OrbStack). Give the image size in the log.
- In a container of the image (privileged, as the server makes it), `scripts/check-all.sh` passes on a fresh clone. Give the time of a cold and of a warm run in the log.
- Server tests for the limits (config, override, `HostConfig`). UI test for the new fields.
- `scripts/check-all.sh` passes.

## Log

### What I did

- `docker/workspace-dev/Dockerfile` (and a README): `FROM ${BASE_IMAGE}` (default `perry-workspace:dev`). It adds rustup in `/opt/rustup` with `1.100.1` (linked as `stable`, so the root `rust-toolchain.toml` does not download another version) and `1.100.0` for `ui/`, both with rustfmt, clippy and `wasm32-unknown-unknown`. It also adds Zig 0.17.0 and `actionlint` 1.7.12 (both with a SHA-256 check, for arm64 and amd64), the apt packages of `ci.yml`, `shellcheck`, `cargo-zigbuild` 0.24.1 and `sccache` 0.20.1. `CARGO_HOME=/ws/cache/cargo`, `SCCACHE_DIR=/ws/cache/sccache`, `RUSTC_WRAPPER=sccache`, `CARGO_INCREMENTAL=0`.
- Built on arm64 (OrbStack): image size is 3.69 GB (base `perry-workspace:dev` is 1.62 GB). Build time is about 5.5 minutes. In a container I checked the toolchain selection (`stable` gives 1.100.1, a directory with `channel = "1.100.0"` gives 1.100.0), Zig, `actionlint`, `shellcheck`, `sccache` and `cargo`.
- User: the runner and pi run as `root` in the base image (there is no `USER`, and the entrypoint starts dockerd). So the files of the agent and the caches belong to `root`. I did not change this.
- Server: `[docker] cpus` and `memory` (new `docker/limits.rs`, checked at start, binary units, at least 6m and 0.001 CPU). Per-workspace columns in the migration `0111_workspace_overrides.sql` (only adds columns). `PATCH /workspaces/{ws}` takes `image_override`, `cpus_override` and `memory_override` (strings; an empty string clears; instance admin only, also in a mixed request; bad values give 400). The limits go into `ContainerSpec.limits` and then into `HostConfig` as `NanoCpus` and `Memory`.
- **Decision: `image_override` is a new column.** `runner_image` is only the image of the last created container (`create` writes it). The old API accepted it in `PATCH`, but the runtime ignored it. A real override in that column would be overwritten at once, or it would freeze a workspace on an old image after a self-update. The runtime now uses the override for `ensure_image`, the image comparison and `create`. A stopped container is replaced when the override changes. An override that is not local is pulled first, and a failed pull is an error (found in the review).
- UI: Settings > Workspace > General has the rows Image, CPU limit and Memory limit for an instance admin (shown value or "Instance default", a Change button, Save and Cancel). The hint text and the flash after a save say that the change takes effect when the container is created again. The model function `build_override_request` checks the text. `ui/fixture` handles the new PATCH fields.
- Docs: `docs/concepts.md`, `docs/perry-server.example.toml`, `docker/workspace-dev/README.md`, and one sentence in `docs/design-v8.md` section 3 about `image_override`.
- Tests: limits parsing and resolution, `HostConfig` mapping, config validation, override and clear with recreate, image override (and pull) in the runtime, API (admin only, bad values, clear), the migration list tests, `build_override_request`, and two UI tests (admin sets and clears; non-admin cannot).
- The codex review found two things. I fixed both: the pull of an image override, and the order of checks in the fixture.
- `scripts/check-all.sh` passes in the worktree (after the merge of `main`, see the last commit).

### What I did not do

- The cold and warm `check-all` run inside the image. The orchestrator runs it (see below). My first cold run was stopped when the host disk went under 15 GB (the `target` directory in the container was 12 GB and still growing). I have no timings.
- `scripts/dev/images.sh`: it belongs to WI-113. The README of the image has the two `docker build` lines.
- The "New workspace" dialog still sends `runner_image`. The server stores it, but the runtime does not use it. See the follow-ups.
- No auto detection of a changed limit on a running container. A change applies at the next recreate (this is in the UI text).

### What the orchestrator must check

- Migration number `0111` and the two lists of versions in `crates/perry-server/src/db/tests.rs` (`migrations_0003_and_0004_keep_existing_data`, `migration_0008_applies_after_0009`). Another branch that adds a migration changes the same lines.
- `perry-protocol` got optional fields only (`Workspace`, `UpdateWorkspaceRequest`).
- Run the in-container check (below) when the disk allows it.

### The in-container run (for the orchestrator)

Free about 30 GB first. The `target` directory is about 12 GB. Use a new, empty volume. The image `perry-workspace-dev:wi111` exists on the host (rebuild it with `docker build -f docker/workspace-dev/Dockerfile -t perry-workspace-dev:wi111 .` if it is gone).

```sh
# 1. A clean clone of the branch on the host (nothing of the worktree, no target directory).
rm -rf "$TMPDIR/wi111-src" && git clone -q <worktree-or-repo-path> "$TMPDIR/wi111-src"

# 2. A privileged container, as the server makes it. PERRY_RUNNER_STUB=1 starts dockerd and sleeps.
docker volume create wi111-ws
docker run -d --name wi111-dev --privileged --memory 12g --cpus 6 \
  -e PERRY_RUNNER_STUB=1 -e CARGO_BUILD_JOBS=4 \
  -v wi111-ws:/ws -v wi111-docker:/var/lib/docker \
  -v "$TMPDIR/wi111-src":/src-ro:ro perry-workspace-dev:wi111
sleep 10; docker logs wi111-dev 2>&1 | tail -2        # expect "dockerd is ready"

# 3. Put the repository on the data volume (a fresh clone).
docker exec wi111-dev git clone -q /src-ro /ws/perry

# 4. Cold run (the volume has no cache). Some tests make git commits, so set the author.
run='cd /ws/perry && export GIT_CONFIG_GLOBAL=/dev/null CARGO_NET_GIT_FETCH_WITH_CLI=true \
  GIT_AUTHOR_NAME=ci GIT_AUTHOR_EMAIL=ci@example.invalid GIT_COMMITTER_NAME=ci GIT_COMMITTER_EMAIL=ci@example.invalid; \
  s=$(date +%s); scripts/check-all.sh > /ws/$0.log 2>&1; echo "exit $? seconds $(( $(date +%s)-s ))" | tee -a /ws/$0.log'
docker exec wi111-dev bash -c "$run" cold

# 5. Warm run: same container, same volume (the target directory and the caches stay).
docker exec wi111-dev bash -c "$run" warm

# 6. A run with an empty target directory but a warm sccache and cargo registry (what a recreate gives).
docker exec wi111-dev bash -c 'rm -rf /ws/perry/target'
docker exec wi111-dev bash -c "$run" sccache-only
docker exec wi111-dev sccache --show-stats | head -12

# 7. Clean up.
docker rm -f wi111-dev; docker volume rm wi111-ws wi111-docker; docker builder prune -f --filter until=1h
```

The time is the line `exit 0 seconds N` at the end of each log (`/ws/cold.log`, `/ws/warm.log`, `/ws/sccache-only.log`). Known flaky tests: run again when only those fail. Watch `df -h /` during the cold run.

### What the user must test

- In the desktop app (admin account): Settings > Workspace > General shows the three rows. Set "CPU limit" 2 and "Memory limit" 4g, then "Recreate container". Then run `docker inspect perry-ws-<id> --format '{{.HostConfig.NanoCpus}} {{.HostConfig.Memory}}'` (expect `2000000000 4294967296`). Clear the values, recreate, expect `0 0`.
- Set "Image" to `perry-workspace-dev:dev` (build it first, see the README of the image), recreate, and check `docker inspect` for the image.
- With a non-admin account the rows do not show.

## Follow-ups

- The "New workspace" dialog (and `CreateWorkspaceRequest.runner_image`) sets `runner_image`, which the runtime does not use. Make it set `image_override`, or remove the field from the dialog.
- Show the instance default values (`[docker] cpus`, `memory`, `workspace_image`) next to "Instance default" in the settings. The API has no read endpoint for them.
- Show a hint when the limits of a running container differ from the settings ("applies at the next recreate").
- `docker/workspace-dev/` image: build and push it in the WI-113 `scripts/dev/images.sh`. Update `RUST_STABLE_VERSION` when the repository pins another version.
