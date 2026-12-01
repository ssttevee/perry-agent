# WI-110: One name for each thing: workspace container and executor

- Status: todo
- Wave: 32
- Depends on: 109
- Path: `ui/perry-ui` (strings), `ui/fixture`, the Perry pi extension text (`docker/runner/pi/perry/`), `crates/perry-server` (config key, default image), `docker/`, `scripts/release/images.sh`, `.github/workflows/`, `deploy/`, `README.md`, `docs/concepts.md`, `docs/executors.md`, `deploy/README.md`, `docs/release.md`, `CHANGELOG.md`
- Branch:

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

## Follow-ups
