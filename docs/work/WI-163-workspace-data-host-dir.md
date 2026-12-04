# WI-163: Workspace data on a host folder

- Status: in-progress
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

## Follow-ups
