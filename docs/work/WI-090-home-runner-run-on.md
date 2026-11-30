# WI-090: Home runner: snapshots, run_on, list_runners, sync back

- Status: done
- Wave: 24
- Depends on: 087
- Path: `crates/perry-runner`, `docker/runner/pi/perry/`
- Branch: `ssttevee/runner-snapshots-run-on`

## Goal

The home runner side of remote commands. See `docs/design-v6.md` section 5.

## Scope

- Snapshots (5.2 step 2) with a temporary index, refs `refs/perry/snapshots/<session>/<n>`, keep the last 20.
- Bundles (5.2 step 3) with a base of the last snapshot that the executor acknowledged for the session (kept in memory and in a small file under the session's `.perry` state, so that a runner restart does not send everything again).
- The file rules (5.3): `.perry/sync.toml`, the `include` and `exclude` of the call, forced files, the 10 MiB limit.
- Loopback API and the pi extension tools `list_runners` and `run_on` (5.1), with abort that sends `ExecCancel`, the output limit, parallel calls.
- Sync back (5.2 step 7) with `git merge-tree --write-tree` and a write of only the changed paths; conflicts in the result.
- A server request "sync a snapshot to executor X for session S" for terminals on executors (WI-088 sends it), if the protocol from WI-087 has it.

## Acceptance criteria

- Rust tests with a fake server: snapshot contents (untracked yes, ignored no, a forced `.env` as a forced file, `exclude`), incremental bundles, a merge of a result with and without a conflict, cancel.
- Extension tests (`index.test.mjs` style) for the two tools.
- `scripts/check-all.sh` passes.

## Log

- Plan (codex design child): two modules (`snapshot.rs` for git, `exec.rs` for state and routing), the session `cwd` comes from `start_session` and `fork_session` (also kept in the state file, so that `executor_sync` works after a restart), the HTTP API is `GET /runners`, `POST /exec`, `GET /exec/{id}/result` (long poll) and `POST /exec/{id}/abort`, and one state file for each session. I took all of it, with these changes: I did not add a special case for submodules (see "Not done"), and I use my own small gitignore matcher instead of a new crate.
- Done, `crates/perry-runner/src/snapshot.rs`:
  - Snapshot of the worktree with a temporary index in the git directory (a copy of the real index, then `git add -A`). `write-tree`, `commit-tree` with `HEAD` as parent (none in an empty repository). The identity of the commit is fixed (`Perry <perry@localhost>`), so it does not need the git config of the user. The branch, `HEAD` and the real index do not change.
  - Refs `refs/perry/snapshots/<session>/<n>`, the last 20 stay. A worktree that did not change since the last snapshot reuses it (same tree and same parent): no new commit, and an empty bundle when the executor has it.
  - File rules (5.3): `.perry/sync.toml`, the `include` and `exclude` of the call (the call wins; in one set an `exclude` wins over an `include`), gitignore syntax (`*`, `?`, `[a-z]`, `**`, `!`, a trailing `/`, a leading `/`). `exclude` also removes tracked files from the snapshot. `include` adds ignored files as forced files (not in the commit; regular files only; more than 10 MiB is an error).
  - Bundle: `git bundle create - <snapshot ref> --not <base>`; no base means the whole history. `None` when the base is the snapshot.
  - Sync back: the result bundle is unbundled, and the result commit must be a child of the snapshot. The runner makes a commit of the worktree now with the snapshot as parent, and runs `git merge-tree --write-tree --name-only -z --no-messages <worktree commit> <result>`. The merge base is then the snapshot, with no `--merge-base` option (that option needs git 2.40). Then `diff-tree` of the worktree tree and the merged tree gives the changed paths. Only these paths are written (temporary file in the same directory, then rename; mode 755 or 644; symbolic links; deletes remove empty parent directories). A path with a conflict stays as it is. Also not written, and reported as conflicts: a path below or above a conflict (a directory and file clash, git names it `path~<id>`), a path with a symbolic link as a parent, a file that exists in the worktree but is ignored (the snapshot had no such file), and a file that changed in the worktree after the merge looked at it (checked with `git hash-object` before each write).
  - Git version: the runner image (`docker/runner/Dockerfile`) is `node:22-bookworm`, so git is the Debian bookworm version 2.39.x. `merge-tree --write-tree` (2.38) and `rev-parse --path-format` (2.31) are available. I ran the tests with git 2.50 on the Mac; I did not run them with 2.39.
- Done, `crates/perry-runner/src/exec.rs` and `delegates.rs`:
  - Loopback API (the same token as `delegate`): `GET /runners` (`ListExecutors`), `POST /exec {target, command, timeout_s?, sync_back?, include?, exclude?}` returns `{exec_id}` at once, `GET /exec/{id}/result` waits at most `poll_wait` and returns `{status: "running"}` or the result, `POST /exec/{id}/abort`. A call of another session gets 404.
  - Flow: `ResolveExecutor` first, then the snapshot (one at a time for each session), then the bundle for this executor (base: the last snapshot that it acknowledged), then `ExecStart` with `target: "id:<uuid>"` and the chunks right after it (`RunnerRequests::submit` and `wait`, so that the response time starts after the upload). State of the call is registered before the start goes out, so early output is not lost. Calls to different executors run at the same time.
  - `ExecOutput` is kept as the last 50,000 characters (offsets are checked: repeated bytes are dropped, a gap is marked in the text). The result has `exit_code`, `duration_ms`, `output`, `output_truncated`, `error` (`timeout`, `cancelled` or a text), and for `sync_back` the files that came back, the deleted ones, the conflicts (with the reason), and `result_ref` (`refs/perry/results/<session>/last`), so that the agent can read the runner version of a conflicting file with `git show`.
  - A result is complete after `ExecExit` and all its chunks. `ExecFailed` after an `ExecExit` with missing chunks gives "the result of sync_back did not arrive" and no merge. A lost server connection (`connection_lost`) fails the open calls with `disconnected`.
  - The acknowledged snapshot of (session, executor) is set when `ExecExit.snapshot_applied` is true, also when the command failed. It is in `<ws root>/.perry/exec/<session>.json` (with the session `cwd`), written with a temporary file and a rename, and a ref `refs/perry/acked/<session>/<executor>` keeps the commit. The test of a restart (a new daemon, the same files) checks it. When the base is not in the repository, the runner sends everything. When an exec fails before the snapshot is applied, the runner sends the whole history once more (an executor that lost its checkout).
  - Abort: `ExecCancel` after the start is queued, and never before it. An abort during the upload, or before the start, ends the call without a start, or with a cancel. A stalled upload ends after 20 minutes. The call ends with the `ExecExit` of the executor (`cancelled`).
  - `ExecutorSync`: `sync_executor` makes a snapshot, sends a sync-only `ExecStart` (no `command`, no forced files) pinned to `id:<uuid>` (no `ResolveExecutor`: the id is known), and answers `ack` when `snapshot_applied` is true, else `error` with the code `sync_failed` and the text of the failure.
  - `conn.rs`: the exec messages go to `Execs::on_message` (the reader never waits), `set_cwd` at `start_session` and `fork_session`, `remove_session` deletes the state file, `connection_lost` at the end of a connection.
- Done, `docker/runner/pi/perry/runners.ts`: `list_runners` and `run_on` for all sessions (also depth 1 and side chats, like `read_thread`). The descriptions tell the model when to use a runner, the target syntax, the 600 and 7200 second limits, `sync_back`, `include` for ignored files such as `.env`, `exclude`, parallel calls and the 50,000 character limit. A non-zero exit, a timeout and a failure are error results. An abort sends `POST /exec/<id>/abort` and waits at most 30 seconds for the cancelled result. `index.test.mjs` and `side-chat.test.mjs` list the new tools.
- Tests: `crates/perry-runner/tests/snapshots.rs` (11 tests with real git: contents, empty repository, rules, forced files and the 10 MiB limit, reuse and 20 refs, full and incremental bundles, clean and conflicting merges, deletes, mode bits, symbolic links, ignored local file, not a child) and `tests/exec.rs` (11 tests with a fake server on the runner WebSocket: list, resolve then pinned start, incremental bundles, restart, lost checkout retry, abort, abort before the start, parallel calls, server errors and a lost connection, `sync_back` with a conflict, a cut result, `executor_sync`). Unit tests for the matcher and the output tail. `runners.test.mjs` (8 tests). Tests use their own git identity and `GIT_CONFIG_GLOBAL=/dev/null`.
- Review (codex review child), four findings, all fixed:
  - High: sync back could overwrite an edit that the user made while the merge ran. Fix: a check of the file against the worktree commit before each write; a changed file stays and is a conflict. The check and the write are not one atomic step (a window of a few milliseconds is left).
  - High: `ExecCancel` could go before `ExecStart`. Fix: `submit` and `wait` are two steps, the call sets `started` after the start is queued, and the abort handler sends `ExecCancel` only after it.
  - Medium: no limit for a stalled upload. Fix: 20 minute limit, and an abort ends it.
  - Medium: a linked worktree on another file system made the rename fail. Fix: the temporary file is in the directory of the target.
- Not done:
  - Submodules: a gitlink goes in the snapshot, but the executor gets no content for it (git does not need the objects of a gitlink commit). A merge result does not write a gitlink.
  - Forced files are listed with `git ls-files -o -i --exclude-standard`, which walks ignored directories such as `target/` when an include rule exists. It can take a second on a big tree.
  - The refs `refs/perry/*/<session>` stay after a session is removed (only the state file goes). A clean-up of refs is a follow-up.
  - No live test with a real executor (WI-092). No run with git 2.39.
  - I did not change `crates/perry-protocol` or the server side `client.rs`. `RunnerClient` still ignores the exec messages (`TODO(WI-090)` in `client.rs`): WI-088 owns the server side. My tests use a plain WebSocket as the server.
- Checks: `main` merged (it was up to date). `scripts/check-all.sh`: fmt, clippy and all root tests pass. In `ui/` one timing test failed in each of two runs (`views::settings::tests::manage_servers_keeps_the_workspace_and_instance_groups`, then `views::panel::tests::a_one_mebibyte_single_line_draws_in_wrap_mode`, 530 ms under load with four builds at once). `ui/` has no change from this item. A third run of `cargo test` in `ui/` passed. I did not run the wasm check separately after the third run (the script ran it only after tests; the ui tests failed first), and I did not run `--docker`.

## Follow-ups

- Remove the refs `refs/perry/{snapshots,acked,results}/<session>` when a session is removed.
- Make the check of a file before the write of sync back atomic (for example with a lock file), or use `git apply` on a patch.
- A list of ignored files for `include` without a walk of big directories (use the include patterns as a pathspec).
- A shallow first bundle for big repositories (design 5.2 step 3).
- WI-092: check `merge-tree` with the real git 2.39 of the runner image.

