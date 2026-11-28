# WI-027: Worktree sessions in an empty repository

- Status: in-progress
- Wave: 6
- Depends on: WI-011, WI-016
- Path: `crates/perry-git`, `crates/perry-runner`, `crates/perry-server`, `ui/perry-ui` (only if the UI default changes)
- Branch: ssttevee/fix-empty-repo-worktrees

## Goal

A new session with "New worktree" in a new project fails. The error is `502 git worktree failed (255): fatal: not a valid object name: 'main'`. A project that Perry makes with `git init` has no commits, so the base branch does not exist.

## Scope

- Make worktree sessions work in a new project. Options (the plan review picks one):
  - Make an empty first commit when Perry creates a project with `git init` (author `Perry <perry@localhost>`, or the git identity of the runner).
  - Or, for an unborn HEAD, add the worktree with `git worktree add --orphan` (git 2.42 or later) and record the branch.
- Clone projects with an empty remote have the same problem. Handle them the same way, or return a clear error.
- Return a client error status (for example 409 with a clear message) for a git failure that the user can fix, not 502.
- Keep existing projects working.

## Acceptance criteria

- A test with a real `git` (no network): create a project with `git init`, then create a worktree session. It works.
- A test for the error status mapping.
- Root workspace passes fmt, clippy and tests. `deploy/e2e.sh` is not required.

## Log

## Follow-ups
