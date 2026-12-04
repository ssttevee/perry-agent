# WI-163: Workspace data on a host folder

- Status: done
- Wave: 55
- Depends on: –
- Path: `crates/perry-server` (the Docker code of the workspace containers, the config, the settings answer), `docs/deploy*.md` and `docs/design.md`
- Branch: `ssttevee/workspace-data-dir`

## Goal

Implement section 2 of `docs/design-v11.md`: the setting `[docker] workspace_data_dir` puts `/ws` of each workspace on a host folder, and an existing workspace moves at its next re-creation.

## Scope

1. The setting (config key and env), empty by default.
2. New containers: a bind mount of `<dir>/<workspace id>` at `/ws`. The folder is made through a helper container.
3. The move of an existing workspace at its next re-creation: copy, check, switch. The old volume stays. A failed copy keeps the volume and logs the error.
4. The start check of the folder (make a folder, set a mode).
5. The settings answer of a workspace names its data place.
6. Docs: the deploy docs (the setting, the file system rule, an example), `docs/design.md`.
7. Tests: with the fake Docker of the tests: a new workspace with the setting, a move, a failed move, no setting (no change).

## Acceptance criteria

- `scripts/check-all.sh` passes on Linux, macOS and Windows.

## Log

### What I did

- Added `[docker] workspace_data_dir` (env `PERRY_DOCKER_WORKSPACE_DATA_DIR`, empty by default). The runtime checks the path and the workspace ID.
- New `DockerApi::run_helper` (bollard: create, start, wait, logs, remove; no network, no privileges, entrypoint replaced). `ContainerInfo` has `ws_mount` (volume or folder).
- New containers get the bind mount `<dir>/<workspace id>:/ws`. A helper script (`docker/data_dir.rs`) makes the folder. An old volume moves at the next container creation: copy to a staging folder, check (entries, modes, owners, sizes, link counts, SHA-256), switch. The old volume stays. A failed copy or check keeps the volume and logs the error.
- State is in marker files next to the data, so there is no database change and no migration.
- Start check: a helper makes a folder, sets a mode and an owner and reads them back. A failure is logged.
- Protocol: optional field `data_place` (`volume` or `folder`) in the workspace answer. The server sets it from the mount of the container that it started.
- Docs: `docs/install-manual.md` (variable, section 6.1), `docs/perry-server.example.toml`, `docs/design.md` (8.1), `docs/design-v11.md` (section 2.1 has the decisions).
- Tests (fake Docker): no setting, new workspace with the setting, move, failed move, unknown helper failures, foreign volume, bad path, start check, removal, running helper, marker check that cannot run. Also a syntax check of the scripts and a protocol wire test.
- I ran the three scripts by hand in a Debian container with synthetic data: owners, modes, hard links, symlinks, fifo, sparse file, spaces in names, stale staging folder, foreign folder, repair of a missing marker.

### Codex

- Plan (gpt-6.1-terra, high): the retained volume needs durable state to find the current data. I used marker files. It asked for typed mounts; I kept `source:/path` strings and refuse a path with `:` or `,`.
- Review (same model): five findings, all fixed in `d73ce5f6`. (1) The moved marker could be missing after a commit: it is written first now, taken back on failure, and repaired when missing. (2) A helper could outlive the server and race a retry: one helper name for each workspace, and no start while one runs. (3) An empty wait result counted as success: now an error. (4) The check did not see lost hard links: link counts are compared now. (5) The old path with no setting depended on the image shell: the marker check is fail-open now (it logs a warning and uses the volume).

### What I did not do

- No removal of old volumes or of host folders (the workspace removal logs the folder).
- No move back to a volume, and no move from one folder to another.
- No check of extended attributes and ACLs (copied by `cp -a`, not compared).
- No run on Linux and Windows. The task said to run macOS only. The helper scripts run in the container, so the host OS does not change them.

### Checks

- `scripts/check-all.sh` on macOS: all steps ok (fmt, clippy, tests of both workspaces, deploy test, tools test, node test, wasm check).

### Orchestrator checks after the merge

- `main` at `85ffa1f4`: `scripts/check-all.sh` on Linux (11 steps) and Windows (10 steps) ok. macOS ok on the branch.
- The orchestrator changed the file system advice in `docs/install-manual.md` and section 2 of `docs/design-v11.md`: a local file system on a fast disk; no FUSE, union or network mount (speed, hard links, file watches, locks); no tool that moves the files while workspaces run.

## Follow-ups

- A command to list and remove old data volumes and old folders after a move.
- A move from a folder back to a volume, and from one folder to another.
- A Docker host path with a colon (for example a Windows path): use typed mounts instead of bind strings.
- A moved workspace whose old volume an admin removed before the setting changed or was removed: the server cannot see the move. Keep the marker in the database too (an additive column).
- Show the data place in the UI settings (the field `data_place` is in the API).
- A live test with the real helper (behind an env var and `#[ignore]`).
- Run `scripts/check-all.sh` on Linux and Windows.
