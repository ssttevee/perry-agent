# WI-155: message_session starts a new session in a linked workspace

- Status: in-progress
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

## Follow-ups
