# WI-111: Dev workspace image, cache dirs and resource limits

- Status: in-progress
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

## Follow-ups
