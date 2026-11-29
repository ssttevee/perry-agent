# WI-050: Git follow-ups

- Status: done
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

### Done

- Credentials: pi sessions get `GIT_CONFIG_COUNT/KEY_0/VALUE_0` (`credential.helper=store --file='<ws>/.config/git-credentials'`) from `secret_ops::git_env`, through `build_session_env` in `daemon/conn.rs`. The runner values win over the `env` of the server. The variables hold the path only, so an env dump shows no secret. The user git config stays active. The helper path is shell-quoted, because git runs a helper through `sh` (review finding: a path with a space).
- `perry-git`: `Git::checkout_branch(repo, branch)`. A local branch is used as it is (no reset, no pull). A branch that only `origin` has is fetched and tracked. It refuses a dirty tree (tracked files only, untracked files do not block), a branch that another worktree has, and a missing branch. New errors: `BranchMissing`, `DirtyTree`, `BranchInUse`.
- Protocol: `GitOp::Checkout {repo_path, branch}` and `GitResult::Checkout {commit}`. Runner codes `branch_missing`, `dirty_tree`, `branch_in_use`. The server maps them to 409. Protocol version constants are unchanged. No migration.
- Scheduler: `launch_run` for `fixed_branch` takes a lock for each project, fails if a checkout session is busy (status `running` or `waiting_ui`, or its schedule run is still open), runs the `checkout` op, then starts a normal checkout session. A failed checkout fails the run (no session, no prompt).
- Schedule `PATCH`: checked that all scheduler writes leave `edit_revision` alone (`revision` only). The branch name now follows the git ref rules (`is_branch_name`), on create and on edit. Mode `fixed_branch` needs a branch.
- Tests: runner (`checkout_a_fixed_branch_from_a_bare_origin`, `git_with_the_session_environment_uses_the_credential_file` with a path that has a space and a quote, session env unit test), `perry-git` checkout tests, scheduler tests (checkout first, failed checkout, busy checkout), `a_fixed_branch_edit_keeps_the_branch_valid`.
- Review (codex gpt-6.1-terra, high): fixed the open-run busy check and the helper path quoting. Not fixed, see below: the race with a normal session.

### Not done

- The credential test uses `git credential fill` and a local push. The push to a bare path does not call the helper. A test against an HTTP server that needs authentication is not in this item.
- Terminals (PTY shells) do not get the git variables.
- The busy check and the checkout are not atomic against a user who sends a prompt to an idle checkout session at the same moment (review finding 1). The per-project lock covers only `fixed_branch` launches.

## Follow-ups

- Give terminal shells the git credential variables (`TerminalConfig` env).
- Make the checkout guard atomic with every checkout session start and prompt (a lock in `send_prompt` or in the session start path).
- A runner test with a local HTTP git server that needs a password, to prove the helper call and that the log has no secret.
- SSH deploy keys are still not supported.
