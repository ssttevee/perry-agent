# WI-149: Environment settings: server, runner and executor

- Status: in-progress
- Wave: 48
- Depends on: 140
- Path: `crates/perry-server` (migration `0149_env_settings.sql`, the db code, the routes, the config push), `crates/perry-protocol` (REST types, the runner and executor messages), `crates/perry-runner` (the environment of pi processes, terminals and session commands, the expansion), `crates/perry-executor` (the environment of commands and terminals, the expansion), `docker/workspace-dev/Dockerfile`, `docs/dev-with-perry.md`, `docs/executors.md`, `docs/design.md`
- Branch: `ssttevee/env-settings-server`

## Goal

Implement sections 11.1 to 11.5 and 11.7 of `docs/design-v9.md`: environment variable settings at the instance and the workspace level, with `{WORKSPACE}` replaced by the server and `${NAME}` expanded where the command runs (the workspace container or the executor). Perry sets only `XDG_CACHE_HOME=${PERRY_CACHE_DIR}/xdg` at the instance level, and `PERRY_CACHE_DIR=/ws/cache` in the workspace containers.

## Scope

1. The migration and the db functions (section 11.1), with the default instance row.
2. The merge and `{WORKSPACE}` (section 11.2), as one function with unit tests.
3. The routes, rights and errors of section 11.5, with a revision for each level. A change pushes the environment (all runners for the instance level).
4. The runner: the pushed environment goes into each new pi process, each new terminal and each session command (section 11.4). `PERRY_CACHE_DIR=/ws/cache`. The expansion of `${NAME}` and `$${` (section 11.3). A change marks idle pi processes stale (the WI-140 mechanism). The names of section 11.1 that Perry owns are never overridden.
5. The executor: the server sends the effective environment with each command and terminal. The executor expands `${NAME}` with its own environment and `PERRY_CACHE_DIR`, then applies its `[env]` table (which wins). Forward slashes on Windows. An old executor ignores the new field.
6. Section 11.7: move the tool variables out of `docker/workspace-dev/Dockerfile` into `docs/dev-with-perry.md` as example workspace settings. Update `docs/executors.md` (the order of the environment) and `docs/design.md`.
7. Tests: the merge (override, unset, `{WORKSPACE}`, `{{WORKSPACE}}`), the expansion (known, unknown, `$${`, no chains), the routes (rights, errors, revisions), the push and the stale mark, the executor order (settings, then `[env]`), Windows paths.

## Acceptance criteria

- `scripts/check-all.sh` passes on Linux, macOS and Windows.
- On the live server, a session shows `XDG_CACHE_HOME=/ws/cache/xdg`, and a `run_on` command on an executor shows its own expanded path.

## Log
