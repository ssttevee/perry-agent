# WI-037: Files API (runner and server)

- Status: done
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

### Plan (from codex gpt-6.1-terra, high effort; summary)

- Protocol: `fs {id, cwd, op}` and `fs_result {id, result}` in `runner.rs` (`FsOp`, `FsResult`). The server sends the stored session `cwd`, so no pi process is needed. REST types in `rest.rs`. Do not change the version constants.
- Runner: `daemon/fs.rs`. Canonical root, reject absolute paths and `..`, resolve symlinks and require the result under the root. Limits 5000 entries, 1 MiB file, 1 MiB diff. Run blocking work outside the async executor.
- Git: helpers in `perry-git`. Parse `status --porcelain=v2 -z` and `diff HEAD --numstat -z`. Empty tree for an unborn `HEAD`. Use `--` and literal pathspecs. Accept exit code 1 for `--no-index`.
- Server: `fs` in `RunnerClient` (default body, fake, pool), `api/files.rs` with `View`, error mapping. Client core: four calls. Fixture: four routes.
- Tests: temp repository and real linked worktree; list, read, binary, large, all change kinds, unborn `HEAD`, diffs, path escapes (`..`, absolute, symlink to another project, symlinked parent), leading-dash names, server rights and errors.

### What was done

- Protocol: `FsOp`, `FsResult`, the messages `fs` and `fs_result`, and the REST types for files and changes. The version constants are unchanged.
- `perry-git`: `Git::changes` and `Git::file_diff` (module `changes.rs`), and a capped output reader (`run_capped`) that kills git when the output is over the limit.
- Runner: `daemon/fs.rs` with the path rules and limits, dispatched in `conn.rs`. `RunnerClient::fs` in the runner client.
- Server: `api/files.rs` (four routes, `View` right), `RunnerClient::fs` (default body, fake, pool). The server sends the stored session `cwd`, so a stopped session works while the runner is up.
- Client core: `Api` calls and `ClientStore::session_files`, `session_file_content`, `session_changes`, `session_file_diff`.
- UI fixture: module `files.rs` with a small tree and one changed file.
- Docs: `docs/design.md` section 14 and the protocol README.

### Decisions

- The runner hides `.git` in lists and rejects any path with a `.git` component. This stops a `View` user from reading a remote URL with a token in `.git/config`. The spec did not say this.
- `diff` resolves only the parent of the path, so it works for a deleted file. Git shows a symlink as a link and never follows it.
- Counts of an untracked file come from the file (lines, at most 1 MiB). A larger untracked file has no counts.
- Status and numstat are limited to the session `cwd` (`rev-parse --show-prefix` and `--relative`), so a `cwd` below the repository root shows only its own files with `cwd`-relative paths.
- A file name that is not UTF-8 becomes lossy text and does not fail the list.
- Error codes of the runner: `invalid_path`, `not_found`, `not_a_directory`, `not_a_file`, `not_a_repository`, `git_failed`. The server maps them in `api/files.rs`.

### Review (codex gpt-6.1-terra, high effort)

- P1 `changes` paths relative to the repository root, not to `cwd`: fixed, with a test (`a_subdirectory_cwd_sees_only_its_own_changes`).
- P2 non-UTF-8 name fails the list: fixed (lossy text). The test runs on Linux only, because macOS refuses such names.
- P2 symlink race between the check and the use: not fixed. The runner trusts the agent user of the container (design section 8.4). The user of pi can already read the whole container. A fix needs `openat2` or `O_NOFOLLOW` per component. See the follow-ups.

### Not done

- Rename detection in `diff`: the diff of a renamed file shows an add, because the path filter hides the old path.
- A live test against a real server and runner (there is no such harness in this item).

## Follow-ups

- Close the symlink race with a component-wise `openat` walk (or `openat2` with `RESOLVE_BENEATH` on Linux).
- `diff` of a renamed file: pass the old path too, so that Git can detect the rename.
- Add `old_path` to the `diff` request if the Files tab needs it.
