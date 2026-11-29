# WI-050: Git follow-ups

- Status: in-progress
- Wave: 13
- Depends on: WI-049
- Path: `crates/perry-runner`, `crates/perry-git`, `crates/perry-server`, `crates/perry-scheduler`
- Branch: ssttevee/git-schedule-follow-ups

## Goal

Do the git row of `docs/design-v3.md` section 7.

## Scope

- Git credentials for pi sessions: the runner writes a credential helper (or `GIT_CONFIG_*` env with a store file of mode 0600) from the `git.<host>` secrets, so that `git push` and `git fetch` in a session work. Do not show the secret in logs or in pi env dumps where avoidable.
- `GitOp::Checkout`, so that `fixed_branch` schedules work (a schedule run checks out the branch in the project checkout or in a worktree, as the design says).
- Check that the schedule `PATCH` of WI-049 (with `If-Match`) covers the scheduler's own writes, and that a `fixed_branch` schedule edit keeps the branch valid.

## Acceptance criteria

- Runner tests with a local bare repository: push with a credential through the helper (the secret does not show in the logs), checkout of a fixed branch.
- A scheduler test: a `fixed_branch` run uses the branch.
- Root passes fmt, clippy and tests.

## Log

### Plan (codex gpt-6.1-terra, high)

1. Credentials: put the `git_env` variables (the path of the credential file, not the secret) in the session env and in the terminal env. Keep the user git config. Test the file mode, the replace and the log.
2. Checkout: add `GitOp::Checkout { repo_path, branch }` and `GitResult::Checkout { commit }`. Use a local branch if it exists. Else fetch from `origin` and track. Reject a dirty tree. Never force. Add error codes.
3. Scheduler: call checkout before `create_session_core` in `launch_run`. A failure fails the run. Guard a project checkout that a live session uses.
4. Schedule edit: check that scheduler writes do not change `edit_revision`. A mode change to `fixed_branch` needs a branch. Test a stale `If-Match` after a scheduler tick.
5. Run all checks, update the work item and the index.
