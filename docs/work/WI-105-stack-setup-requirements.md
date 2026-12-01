# WI-105: Server stack setup and the requirements docs

- Status: in-progress
- Wave: 30
- Depends on: —
- Path: `deploy/`, `docs/concepts.md`, `docs/executors.md` (not the install section), `[docker]` config and the runner pool start check in `crates/perry-server`
- Branch: ssttevee/server-stack-requirements

## Goal

See `docs/design-v7.md` sections 3 and 6. A new user must be able to start the stack from the release archive with few steps, and must understand what each part needs.

## Scope

- `docs/concepts.md`: the names and the requirements table of design-v7 section 3, with a short picture (text diagram) of server, home runner containers and executors. Use the same names in `deploy/README.md` and `docs/executors.md`. Check the UI strings in Settings that name these things and list differences in the log (do not change UI code that WI-104 owns).
- `deploy/compose.yaml` and `setup.sh`: use `ghcr.io/ssttevee/perry-server:${PERRY_VERSION}` and the matching runner image by default. Keep a dev path that builds from the checkout (`--build`, or `PERRY_SERVER_IMAGE=perry-server:dev`). The executor service of the compose file uses the release executor image.
- `setup.sh` preflight checks with one fix line each: Docker reachable, Compose v2, `openssl`, `curl`, the HTTPS port is free, privileged containers work (`docker run --rm --privileged` of a tiny image), free disk space. Then it pulls the images. An option skips the pull.
- `scripts/release/deploy-archive.sh`: make `perry-deploy-<version>.tar.gz` from `deploy/` without `e2e`, `.generated` and test files. The archive sets `PERRY_VERSION` to its version.
- Server: when `[docker] runner_image` is not set, a release build uses `ghcr.io/ssttevee/perry-runner:<version>`; a debug build or a version with a `-dev` suffix uses `perry-runner:dev` (choose a simple rule and document it). At start and before a runner is made, the server pulls a missing image. When the pull fails, the error is clear in the log and in the workspace runner state that the UI shows.
- `deploy/README.md`: a "First run" section from the release archive (download, `./setup.sh`, `docker compose up -d`, open, sign in), then LAN mode, a real domain, and the dev build. Do not rewrite the root README (WI-108 does that).

## Acceptance criteria

- `setup.sh` with the preflight on this Mac passes, and a check that fails (for example a wrong port) prints the fix.
- The deploy archive builds, and a fresh copy of it in a temp directory runs `setup.sh` in a dry mode (do not start a second stack that uses the ports of the live stack; use other ports and remove it at the end, or only run the checks).
- Server tests for the default runner image rule and the pull error.
- `scripts/check-all.sh` passes.

## Log

## Follow-ups
