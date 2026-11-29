# WI-037: Files API (runner and server)

- Status: in-progress
- Wave: 8
- Depends on: —
- Path: `crates/perry-runner`, `crates/perry-git`, `crates/perry-protocol`, `crates/perry-server`, `crates/perry-client-core`, `ui/fixture`
- Branch: ssttevee/implement-files-api

## Goal

Let clients list and read the files of a session `cwd`, and get the changed files and their diffs. See `docs/design-v2.md` section 8.2.

## Scope

- Runner: the `fs` request with the ops `list`, `read`, `changes` and `diff`, with the path rules, the Git rules and the limits of `docs/design-v2.md` section 8.2.
- Protocol: the runner messages and the REST types.
- Server: the four endpoints of section 8.2 (`View` right) in a new module `api/files.rs`.
- Client core: the four calls.
- UI fixture: the four endpoints with a small fake tree and one changed file.
- Docs: `docs/design.md` section 14 and the protocol README.

## Acceptance criteria

- Runner tests with a temp git repository and a real linked worktree: list (with `truncated`), read, too large, binary, changes (staged plus unstaged, rename, deleted, untracked, binary), unborn `HEAD`, diff of a changed, a deleted and an untracked file, diff `truncated`, path escape rejected (`..`, absolute, a symlink to another project under `/ws`, a symlinked parent directory).
- Server tests: rights, error mapping, a session that is not running (the runner is up).
- Root and `ui/` pass fmt, clippy and tests.

## Log
