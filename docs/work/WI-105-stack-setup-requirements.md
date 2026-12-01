# WI-105: Server stack setup and the requirements docs

- Status: done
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

### What I did

- Server (`crates/perry-server/src/docker`): `DockerApi::pull_image` (bollard `create_image`, it reads the full stream and reports errors inside the stream). `WorkspaceRuntime::ensure_image` pulls `[docker] runner_image` only when it is not local. It runs at `startup` (a failure is only logged) and at the start of `create` (a failure gives `RuntimeError::ImagePull`, the workspace state `error` and an error log line). The next start tries again.
- Default runner image rule (`default_runner_image`): a release build (no debug assertions) with a version without `-` uses `ghcr.io/ssttevee/perry-runner:<CARGO_PKG_VERSION>`. A debug build, or a version with a `-` suffix, uses `perry-runner:dev`. An explicit `runner_image` always wins. Tests cover the rule, the pull, the pull failure, the retry and the start with a failed pull.
- `deploy/setup.sh`: the host checks (Docker, Docker Engine 24+, Compose v2, `openssl`, `curl`, HTTPS port, executor port, privileged container, free disk). Each failed check prints one `fix:` line. Options: `--check` (checks only), `--skip-pull`, `--build` (dev images), `--force`. It pulls the server, runner, Authelia and Caddy images that are not local. It writes `PERRY_VERSION`, `PERRY_SERVER_IMAGE`, `PERRY_EXECUTOR_IMAGE` and `PERRY_EXECUTOR_PORT` to `compose.env`, and the runner image to `perry-server.toml`. The version comes from `PERRY_VERSION`, then `deploy/VERSION` (the archive), then the root `Cargo.toml`.
- `deploy/compose.yaml` uses the release images. The build sections moved to `deploy/compose.build.yaml` (dev only, not in the archive). `executor.sh` pulls the release executor image, and builds only for a `:dev` image. `lan.sh` clears the new variables from its environment.
- `scripts/release/deploy-archive.sh [version] [dir]` makes `perry-deploy-<version>.tar.gz` (same bytes on each run). It leaves out `e2e/`, `e2e.sh`, `.generated`, `compose.build.yaml`, and it adds `VERSION`.
- Docs: new `docs/concepts.md` (names, picture, requirements). `docs/executors.md` intro uses the same names. `deploy/README.md` has the "First run (release archive)" section, and the old section 1 is now 1a "Build from a checkout".
- Checks I ran on this Mac (arm64, OrbStack): `setup.sh --check` passes with free ports and fails with the fix line for a used port (9443 of the live stack, 7443). The archive unpacked in a temp directory, `setup.sh` ran there with other ports (18643, 17643), a temp `PERRY_GEN_DIR`, project `perry105` and local images; the stack started healthy, `/api/v1/version` answered through Caddy, and I removed it with `down -v` (no `perry105` network or volume is left). The pull of an image that does not exist prints the error and the fix.

### Check results

- `scripts/check-all.sh`: fmt, clippy and the root tests pass (the root run had one flaky failure of `terminal_input_over_the_rate_limit_gets_an_error_and_is_dropped`, a timing test; the host load was above 130; it passes alone, and a second full `cargo test --all-features` passed). The UI wasm check passes. The UI tests had only the known flaky tests fail (`a_one_mebibyte_single_line_draws_in_wrap_mode` in each run, `manage_servers_keeps_the_workspace_and_instance_groups` in some); I did not change UI code. The `--docker` step did not run.
- The codex review gave four findings. I fixed three (the `--build` pull, the bash 3.2 array in `executor.sh`, the upgrade steps). The fourth (the startup pull failure has no UI text) is in Follow-ups.

### What I did not do

- I did not pull real `ghcr.io` images. They are not published yet, so the default pull path is tested only with a name that does not exist.
- The startup pull failure is only in the log. The workspace has no error text field, so the UI sees the failure only as the runner state `error` after a start. A field in the DB and API needs a schema change (see Follow-ups).
- I did not change UI strings (WI-104 owns them), the root README (WI-108), or `docs/executors.md` install section.
- Not tested: `executor.sh linux` with the release image, and the macOS bash 3.2 path of `executor.sh` after the review fix (checked with `bash -n` only). `setup.sh --check` and `deploy-archive.sh` ran with `/bin/bash` 3.2.57.

### Settings UI names that differ from `docs/concepts.md`

The UI uses "Runner" for two things:

- `ui/perry-ui/src/views/settings/mod.rs:1284` "Runner", `:1316` "Recreate runner", `:1632` "Runner image is out of date", `views/fork.rs:20`, `pi_settings.rs`, `extensions.rs`: all name the home runner (the workspace container). Concepts name it "Home runner".
- `views/settings/runners.rs` ("Runners", "Add runner", "Waiting for the runner"): name the executor machine. Concepts name it "Runner (executor)". This is the same word.
- `views/dialogs.rs:420` "Runner image (optional)": the home runner image.
- `views/panel/terminal.rs:167` "The runner restarted." (home runner) and `:168` "The runner lost its connection." (executor).

Suggestion for WI-104: use "Home runner" in the workspace settings and terminal messages, and keep "Runners" for the instance page.

### What the orchestrator must check

- The live stack: its `compose.env` has no `PERRY_VERSION` or `PERRY_EXECUTOR_IMAGE`. `compose.yaml` now defaults the executor image to `ghcr.io/ssttevee/perry-executor:latest`. Before the next `executor.sh linux` on the live stack, add `PERRY_EXECUTOR_IMAGE=perry-executor:dev` to its `compose.env`. Its `PERRY_SERVER_IMAGE` is already set, so the server is not affected. After the merge, `up -d --build` on the live stack builds nothing, because the build sections are in `compose.build.yaml`: use `-f deploy/compose.yaml -f deploy/compose.build.yaml`.
- `deploy/e2e.sh` was not changed. It passes explicit local images, so no pull happens. I did not run it (it starts a stack). Run it once.
- WI-102 must publish images with the tags `<version>` (`0.0.1`) for `perry-server`, `perry-runner` and `perry-executor`, so that the defaults match. The Docker server image builds a release binary, so a dev server image would default to the `ghcr.io` runner. `setup.sh` always writes `runner_image` into the config, so the stack is not affected.
- `scripts/release/deploy-archive.sh` is for the release workflow (WI-108): `scripts/release/deploy-archive.sh "$VERSION" dist`.

### What the user must test (Windows or Linux)

- Linux host with native Docker Engine: `./setup.sh --check`, then the First run steps. Check the disk check (it reads `DockerRootDir`), the port checks (`lsof` or `nc` may be missing: then the check only uses `docker ps`) and the privileged check on a rootless Docker (it must fail with the fix line).
- Windows: the server host needs WSL2 or Linux. `setup.sh` is a bash script. Test it in WSL2 with Docker Desktop (the Docker root dir is then in the VM, and the disk check reads the WSL disk).
- After the images are published: `./setup.sh` from the real archive, with the pull from `ghcr.io`, on amd64 and arm64.

## Follow-ups

- Show the runner image pull error in the UI: add an `runner_error` text field to the workspace row and the API (schema change), and show it in the workspace settings. Today only the state `error` and the log show it.
- Show a server-level warning (instance health or Settings) when the startup pull fails.
- `setup.sh` has no Windows (PowerShell) version. Add a note or a script if Windows hosts for the server become a goal.
- A `deploy/upgrade.sh` could do the upgrade steps of section 1 (edit `compose.env` and the config).
