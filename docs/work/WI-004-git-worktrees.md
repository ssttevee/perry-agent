# WI-004: Git worktree library

- Status: done
- Wave: 1
- Depends on: WI-001
- Path: `crates/perry-git`
- Branch: ssttevee/git-worktree-library

## Goal

Give the runner the git operations it needs for projects and session worktrees (design section 11).

## Scope

- Clone a project (URL, optional credentials through env such as `GIT_SSH_COMMAND` or a credential helper), and init an empty repository.
- Create a worktree: `git worktree add -b perry/<slug> <path> <base>`. Generate a safe unique slug.
- Remove a worktree. Keep the branch if it has commits that are not in the base branch. Return what happened.
- Status of a worktree: branch, commits ahead and behind the base, count of changed files, a dirty flag.
- List worktrees of a project, and prune stale entries.
- Use the `git` CLI through `tokio::process` (not libgit2), so that behavior matches the user's git. Parse porcelain output.

## Out of scope

- Merge and push UI. Pull requests.

## Acceptance criteria

- Tests on temporary repositories cover each operation, with unmerged and merged branches.
- No network access in tests (clone from a local path).

## Log

**Plan review** (codex gpt-6.1-terra, high). Decisions:

- The crate uses small modules: `command`, `error`, `project`, `status`, `worktree`.
- All operations are async methods of a `Git` struct, not free functions. A `Git` value holds extra env variables for each child process. Callers use them for credentials (`GIT_SSH_COMMAND`). Tests use them to isolate the git config. This replaces the free functions plus `GitEnv` of the plan, because Rust 2024 forbids `set_var` without unsafe.
- The slug is 12 hex characters of a random UUID. The branch is `perry/<slug>`. The function retries on a collision.
- Parse `git worktree list --porcelain -z`, `git status --porcelain=v1 -z` and `git rev-list --left-right --count`. All work with git 2.39.
- Paths are `OsString` based (unix). Non-UTF-8 paths work.
- The caller picks all paths. The runner owns the layout of design section 8.2.

**Implemented**: `clone_project`, `init_project`, `create_worktree`, `remove_worktree`, `worktree_status`, `list_worktrees`, `prune_worktrees`. 4 unit tests and 20 integration tests pass. The tests use temporary repositories, a local-path clone, and their own git identity and config (`GIT_CONFIG_GLOBAL=/dev/null`, `GIT_CONFIG_NOSYSTEM=1`).

**Decisions**:

- `remove_worktree` decides "merged" with `merge-base --is-ancestor <branch> <base>`. It does not use `git branch -d`, because `-d` compares with HEAD of the main checkout, not with the base.
- `remove_worktree` has a `force` flag. Without it, git refuses a dirty worktree.
- `remove_worktree` returns `RemoveOutcome { worktree_removed, branch: Deleted | KeptUnmerged | Missing }`. If the directory is already gone, it prunes and reports `worktree_removed: false`.

**Code review** (codex gpt-6.1-terra, high). 3 findings. All fixed:

1. Race between the merged check and the branch delete. Fix: resolve the commit IDs first. Delete with `git update-ref -d <ref> <old-id>`, so a branch that moved is not deleted.
2. A relative `worktrees_dir` meant different paths for the crate and for git. Fix: make `worktrees_dir` and the worktree path absolute. Test added.
3. A bad base could fail after the worktree was removed. Fix: resolve the base and the branch before any change. Test added.

**Not done**: the tests do not run against git 2.39. The local git is 2.50. The code uses only old features (`worktree list -z` needs 2.36).

## Follow-ups

- WI-012: the runner must handle an error from `remove_worktree` after it removed the worktree (for example, `update-ref` fails). Call `remove_worktree` again. It reports `Missing` or `Deleted`.
- WI-012: pass git credentials to `Git::with_env`. Git error text (`stderr`) can contain a clone URL. Do not log a URL that has a token.
- The crate is unix only (`OsStringExt`). Revisit if a Windows runner appears.
- Optional: run the tests in CI with a git 2.39 container.
