# WI-004: Git worktree library

- Status: in-progress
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

## Follow-ups
