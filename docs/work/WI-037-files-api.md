# WI-037: Files API (runner and server)

- Status: todo
- Wave: 8
- Depends on: —
- Path: `crates/perry-runner`, `crates/perry-git`, `crates/perry-protocol`, `crates/perry-server`, `crates/perry-client-core`, `ui/fixture`
- Branch:

## Goal

Let clients list and read the files of a session `cwd`, and get the changed files and their diffs. See `docs/design-v2.md` section 8.2.

## Scope

- Runner: the `fs` request with the ops `list`, `read` (1 MiB limit, binary check), `changes` (`git status` with the added and deleted line counts) and `diff` (unified diff against `HEAD`; untracked files from empty). Path checks: reject `..`, absolute paths, and symlinks that point out of `/ws`.
- Protocol: the runner messages and the REST types.
- Server: the four endpoints of section 8.2 (`View` right) in a new module `api/files.rs`.
- Client core: the four calls.
- UI fixture: the four endpoints with a small fake tree and one changed file.
- Docs: `docs/design.md` section 14 and the protocol README.

## Acceptance criteria

- Runner tests with a temp git repository: list, read, too large, binary, changes with counts, diff of a changed and an untracked file, path escape rejected (`..`, absolute, symlink out).
- Server tests: rights, error mapping, a session that is not running (the runner is up).
- Root and `ui/` pass fmt, clippy and tests.

## Log
