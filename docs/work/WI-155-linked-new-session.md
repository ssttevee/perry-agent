# WI-155: message_session starts a new session in a linked workspace

- Status: done
- Wave: 50
- Depends on: 143
- Path: `crates/perry-server` (the workspace message code and the session creation), `crates/perry-protocol` (the runner request fields), `crates/perry-runner` (the loopback route), `docker/runner/pi/perry/workspaces.ts` (parameters and tool text), `docs/design.md`
- Branch: `ssttevee/linked-new-session`

## Goal

Implement section 12.2 of `docs/design-v9.md`: `message_session` with `project` and no `session` starts a new top-level session in a project of a linked workspace (or of the own workspace), with the text as the first prompt.

## Scope

1. Protocol: the new optional fields of the message request (`project`, `workspace`, `title`, and `session` optional), wire compatible. An old server gives a clear error.
2. Server: resolve the project, the rights of the user of the last prompt (use sessions in the target workspace), the limit of 5 new sessions for each asking session in one hour, the session creation with the same code path as the app (worktree, branch rules, default model, title), the first prompt with the sender note of section 5, and the `workspace_messages` row.
3. Extension: the parameters and the tool text. The answer has the new session id. Update the node test.
4. Tests: a new session in a linked workspace, in the own workspace, a project by name and by id, an ambiguous name, no link, an archived workspace, a user without the right, the limit, `title`, the sender note in the first prompt, a message to the new session after that.
5. Docs: `docs/design.md` (the tools of the extension), and the decisions of the implementation in `docs/design-v9.md` section 12.2.

## Acceptance criteria

- `scripts/check-all.sh` passes on Linux, macOS and Windows.
- Live: a session in Perry Dev starts a session in the Fabrum workspace, and that session answers.

## Log

- Plan: Codex (gpt-6.1-terra, high) made the plan. I followed it, with two changes: the record of a start has an empty target until the session exists (no refactor of the id creation), and the start reuses `create_session_core` and `deliver` as they are.
- Done: protocol fields (`runner.rs`), migration `0155`, the reservation with the start limit (`db/workspace_links.rs`), `message_or_start` and `start_session` (`api/workspace_links.rs`), the runner route, the extension parameters and tool text, `docs/design.md`, and `docs/design-v9.md` section 12.3 (decisions).
- Tests: wire tests, runner loopback tests, 9 new server tests (linked and own workspace, id, name, slug, ambiguous name, no link, archived workspace and project, user without the right, limit of 5 and the message limit, title, sender note, prompt user, record target, message to the new session, failed creation, failed first prompt, bad parameters), node tests.
- Review: Codex (gpt-6.1-terra, high) found 3 points. (1) The project id check gave 403 for an existing project and 404 for an unknown one: fixed, both give 404 now, with a test. (2) A race during the creation could leave a session without a right: the server now checks the project, the right, the link and the workspaces again before the first prompt, and the session gets no prompt then. I did not write a test for the timing, because the fake runner has no hook to change the state during the creation. (3) A failed record of the target was only logged: it is now an error with the session id.
- Not done: the live test (a session in Perry Dev starts a session in the Fabrum workspace). The orchestrator runs it. The Linux and Windows checks are for the orchestrator.
- Decisions: see `docs/design-v9.md` section 12.3.

### Orchestrator checks after the merge

- `main` at `ffbac888` (WI-154 and WI-155): `scripts/check-all.sh` on Linux (11 steps) and Windows (10 steps) ok. macOS ok on the branch.

## Follow-ups
