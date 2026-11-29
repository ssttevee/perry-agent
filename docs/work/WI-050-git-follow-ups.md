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
