# WI-028: Repair projects without a first commit

- Status: in-progress
- Wave: 7
- Depends on: WI-027
- Path: `crates/perry-git`, `crates/perry-runner`, `crates/perry-protocol`, `crates/perry-server`, `crates/perry-client-core`, `ui/perry-ui`
- Branch: ssttevee/repair-first-commit-project

## Goal

Projects that Perry made with `git init` before WI-027 have no commit. A worktree session there gets `409 base_not_commit`. Let a user repair such a project from the app.

## Scope

- Runner: an operation that makes the empty first commit in a project with an unborn HEAD. Reuse the WI-027 plumbing (`Perry <perry@localhost>`, no hooks, no signing). A project that already has a commit: no change, report that.
- Server: `POST /projects/{id}/initial-commit` (editor or owner). It answers the new state. Map the runner result to clear statuses.
- Client core: an API call for it.
- UI: when "New session" with "New worktree" fails with `base_not_commit`, the dialog shows the message with a hint and a "Make first commit" button. After success, the user can create the worktree session at once.
- Docs: design section 11 and the API outline in section 14.

## Acceptance criteria

- Tests with a real local `git` for the runner operation (unborn HEAD, existing commit).
- A server API test for the endpoint and its rights.
- A GPUI test (fixture server) for the dialog hint and button. Update the UI fixture to answer `base_not_commit` and the new endpoint.
- Root and `ui/` pass fmt, clippy and tests.

## Log

Plan (from the design review with codex/gpt-6.1-terra, high effort):

- `perry-git`: add `Git::make_initial_commit(path) -> Result<bool>`. `init_project` calls it. It uses `update-ref` with an expected old value of zero, so a concurrent commit stays safe.
- Protocol: `GitOp::InitialCommit { repo_path }`, `GitResult::InitialCommit { created }`, REST `InitialCommitResponse { created }`.
- Server: `POST /projects/{id}/initial-commit` (editor or owner) uses the existing `RunnerClient::git`. It answers `200 {"created": bool}`. Runner errors keep the existing status mapping.
- Client core: `HttpClient::initial_commit`.
- UI: the New session dialog shows the `base_not_commit` message, a hint and a "Make first commit" button. A successful repair keeps the dialog open for a retry.
- Fixture: per-project unborn state, `409 base_not_commit`, and the new endpoint.
- If the project already has a commit, the result is `created: false`. The UI then tells the user to check the base branch.

## Follow-ups
