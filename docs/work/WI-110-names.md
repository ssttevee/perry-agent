# WI-110: One name for each thing: workspace container and executor

- Status: done
- Wave: 32
- Depends on: 109
- Path: `ui/perry-ui` (strings), `ui/fixture`, the Perry pi extension text (`docker/runner/pi/perry/`), `crates/perry-server` (config key, default image), `docker/`, `scripts/release/images.sh`, `.github/workflows/`, `deploy/`, `README.md`, `docs/concepts.md`, `docs/executors.md`, `deploy/README.md`, `docs/release.md`, `CHANGELOG.md`
- Branch: ssttevee/workspace-executor-names

## Goal

See `docs/design-v7.md` sections 3 and 11. The UI and the docs must not use "runner" alone. The container of a workspace is the "workspace container". A remote machine that runs `perry-executor` is an "executor". The workspace image is published as `ghcr.io/ssttevee/perry-workspace`.

## Scope

- UI strings: find all user-visible strings with "runner" (`rg -i runner ui/perry-ui/src ui/web/src ui/desktop/src`). Change each one to "workspace container" or "executor" by its meaning. The WI-105 log lists the main ones. Update the tests and the fixture that check these strings.
- The text that the agent sees: the `run_on` tool description and its errors in the Perry pi extension, and the server error messages for `run_on` (`no_match`, `offline`).
- Image: rename the published workspace image to `perry-workspace` in `scripts/release/images.sh`, `.github/workflows/images.yml`, `release.yml`, the OCI title and description in `docker/runner/Dockerfile`, `deploy/` (compose, `setup.sh`, `.env` names with the old name as a fallback), and the server default (`ghcr.io/ssttevee/perry-workspace:<version>`, dev `perry-workspace:dev`).
- Config: `[docker] workspace_image`, with `runner_image` as an alias that logs a warning. Update `docs/perry-server.example.toml`.
- Docs: `README.md`, `docs/concepts.md`, `docs/executors.md`, `deploy/README.md`, `docs/release.md`, `CHANGELOG.md`. Leave the older design files (`design*.md` before v7) and the work item logs as they are.
- The live stack uses `runner_image = "perry-runner:dev"` and the local tag `perry-runner:dev`. The alias must keep it working without a change.

## Acceptance criteria

- `rg -i -w runner` over the UI sources finds no user-visible string. List the internal names that stay.
- Server tests for the new key, the alias and the default image.
- `actionlint` passes. `scripts/check-all.sh` passes.

## Log

What I renamed:

- UI strings (`ui/perry-ui`, `ui/fixture`): "workspace container" for the container of a workspace, "executor" for the remote machine. The Instance page is now "Executors" with "Add executor". The workspace row says "Workspace container", "Recreate container" and "Container image is out of date". The terminal messages are "The workspace container restarted." and "The executor lost its connection."
- Agent text: the `run_on` and `list_runners` descriptions, the labels and the errors in `docker/runner/pi/perry/runners.ts`. The `perry-runner` messages and the server messages for `run_on` (`no_match`, `offline`) say "executor".
- Server API errors say "workspace container". The shared errors (`runner_unavailable`, `runner_timeout`, `runner_error`) say "the workspace container or the executor", because both use the same error type.
- Image: `scripts/release/images.sh` and `images.yml` use the image name `workspace` (it builds `docker/runner/Dockerfile`). The old name `runner` is no longer valid there. The OCI title is `perry-workspace`. `check-all.sh` builds `perry-workspace:check`.
- Config: `[docker] workspace_image`. `runner_image` is a serde alias. `main.rs` logs a warning when the file has the old key (`docker::uses_legacy_image_key`). Both keys in one file is an error. The defaults are `ghcr.io/ssttevee/perry-workspace:<version>` and `perry-workspace:dev`.
- Deploy: `PERRY_WORKSPACE_IMAGE` first, then `PERRY_RUNNER_IMAGE` as the old name, in `setup.sh`. `setup.sh` writes `workspace_image`. `e2e.sh` and the smoke test use the new names. The default executor name in `executor.sh` is now `executor`.
- Docs: README, concepts, executors, deploy README, release, example config, CHANGELOG.

Tests: server tests for the new key, the alias (`runner_image = "perry-runner:dev"` selects that exact image), both keys, the detection helper and the defaults. The UI, fixture and pi extension tests use the new text.

Internal names that stay: crate and binary `perry-runner`, `RunnerRequest` and the protocol types, `runner_state`, `runner_image` and `runner_image_outdated` in the API JSON and the database, the tool name `list_runners` and the `/runners` loopback path, `docker/runner/` and `Dockerfile.runner`, `PERRY_RUNNER_TOKEN`, element ids such as `recreate-runner`, the Rust names `RunnerState`, `runners.rs`, and the `runner` key in the `run_on` result text that the UI parses. The BuildKit cache id `perry-runner-target-*` also stays.

What I did not do:

- I did not run `deploy/e2e.sh`, `docker/runner/smoke-test.sh` or `setup.sh` (they need Docker and a stack). I only ran `bash -n` on them and `images.sh --dry-run`.
- I did not change the older design files, the work item logs, `docs/research/` or `crates/perry-protocol/README.md`.
- I did not rename the live local image `perry-runner:dev`. The live stack config still works through the alias.
- Rust doc comments and tracing logs in the server and runner crates still say "runner" in many places.

## Follow-ups

- Make the local tag `perry-workspace:dev` on the live host before the live stack changes its config. Until then, the live config keeps `runner_image = "perry-runner:dev"`.
- Run `deploy/e2e.sh` and `docker/runner/smoke-test.sh` once.
- Rename `list_runners` to `list_executors` (with an alias) when a protocol change is next planned.
- Rename the internal `runner` types and the API fields in a later breaking release.
