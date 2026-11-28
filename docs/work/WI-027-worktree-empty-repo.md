# WI-027: Worktree sessions in an empty repository

- Status: done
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

Plan (from the design review with codex/gpt-6.1-terra, high effort):

- Choose the empty first commit at `git init`. `git worktree add --orphan` needs git 2.42 or later. The runner image installs git from Debian without a pin, and an orphan worktree has no common base for status and remove.
- Existing projects and clones of an empty remote keep no commit. Perry does not add one silently. A worktree session there returns `409 base_not_commit` with a clear message.

Done:

- `Git::init_project` makes an empty first commit with the author `Perry <perry@localhost>`. It uses `hash-object`, `commit-tree` and `update-ref`, so hooks, signing, the index and `GIT_AUTHOR_*` variables do not change the result. It adds no commit if HEAD already has one.
- `create_worktree` and `add_worktree` check the base first. They return the new `Error::BaseNotCommit`.
- The runner maps it to the code `base_not_commit`. The server maps that code to `409`. Other runner rejections stay `502`.
- Tests with a real local `git`: new project plus worktree create and remove, no git identity, hostile env and template hooks, existing repository, empty clone, and the 409 mapping in the server API test.
- Code review (codex/gpt-6.1-terra): 3 findings (commit added to an existing repository, env identity override, template hooks). All fixed in the plumbing approach.

Not done:

- Projects that Perry already made with `git init` before this change still have no commit. They get the 409 error. No repair step exists.
- No UI change.

## Follow-ups

- Add a way to repair an existing project without commits (for example a runner operation that makes the empty first commit). The UI can offer it when it gets `base_not_commit`.
- The UI can show the `base_not_commit` message with a hint.
