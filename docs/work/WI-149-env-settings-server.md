# WI-149: Environment settings: server, runner and executor

- Status: done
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

### Work log (implementation)

What was done:

- Migration `0149_env_settings.sql` (additive) with the instance default `XDG_CACHE_HOME=${PERRY_CACHE_DIR}/xdg`. The db code is in `db/env_settings.rs`. Each level has its own revision (`env_revisions`).
- The merge with `{WORKSPACE}` and `{{WORKSPACE}}` is one pure function (`layers/env.rs`) with unit tests.
- The REST types, the name rules and the shared `expand` function are in `perry-protocol` `env_settings.rs`. WI-150 can use them.
- The routes of section 11.5 (`api/env_settings.rs`), the new right `ManageEnv` (owner or admin), the errors `invalid_name`, `reserved_name`, `value_too_long`, `too_many` and 409 `revision_conflict`. A change pushes the environment (all workspaces for the instance level).
- The push: `sync_config` has the new optional field `env`. The runner keeps the map, expands `${NAME}` at each start of a pi process (also the short ones) and each new terminal, and sets `PERRY_CACHE_DIR=<ws root>/cache`. A changed map marks the idle pi processes stale.
- The executor: `exec_start` and `terminal_open` have the new field `env`. The order is: executor environment, settings, `[env]` table, `PERRY_CACHE_DIR`. Windows paths use forward slashes in the expansion. A terminal now gets `PERRY_CACHE_DIR` too.
- Section 11.7: the five tool variables left `docker/workspace-dev/Dockerfile`. `docs/dev-with-perry.md` shows them as workspace settings. `docs/executors.md`, `docs/design.md`, `docs/concepts.md` and `docs/design-v9.md` (section 11.8) are updated.
- Tests: db (revisions, races, empty list), merge, expansion (protocol, runner, executor), the routes (rights, errors, revisions, push, pending), the daemon (new process, stale mark, same push, reserved names), a terminal in the runner and in the executor, the executor order, wire tests for old and new JSON.

Not done:

- The live acceptance check (`XDG_CACHE_HOME=/ws/cache/xdg` in a session and an expanded path from `run_on` on an executor). It needs a live server and executor.
- The check on Linux and Windows (this run was on macOS only, as the task said).
- The settings pages (WI-150).

Decisions: see `docs/design-v9.md` section 11.8.

Check on macOS: run with `CARGO_PROFILE_DEV_DEBUG=0` and `CARGO_PROFILE_TEST_DEBUG=0` because the disk had 17 GB free.

### Orchestrator checks after the merge

- `main` at `d7e831d8` (WI-149 and WI-150 with WI-145 to WI-148 and WI-151): `scripts/check-all.sh` on Linux (11 steps) and Windows (10 steps) ok. macOS ok on the branch (the same code).
- Live check (dev.15): `GET /config/global/env` has the default `XDG_CACHE_HOME=${PERRY_CACHE_DIR}/xdg`; a new pi process in the workspace container has `PERRY_CACHE_DIR=/ws/cache` and `XDG_CACHE_HOME=/ws/cache/xdg`. Open: an executor command.

## Follow-ups

- WI-150: the settings pages. Use the types of `perry-protocol` `env_settings.rs`.
- The node discovery process of the pi extensions (`extensions.rs`) does not get the settings. Add them when a provider needs a variable there.
- A runner or executor that is offline gets the map only at the next connect or command. A visible "pending" state per target is not built.
- The `PUT` of a level replaces the whole list. A client that needs a single-variable change must read first. A `PATCH` route can follow when a client needs it.
- Merge of `main` (WI-150): the WI-149 `env_settings.rs` is the one shared file (see `docs/design-v9.md` section 11.8). The settings pages can listen to `Change::EnvSettings` to reload when another user changes a level.
