# WI-159: The perry_session tool

- Status: in-progress
- Wave: 53
- Depends on: 158
- Path: `crates/perry-server` (the session actions in the agent action module), `docker/runner/pi/perry/` (a new part of the extension and its node test)
- Branch: `ssttevee/perry-session-tool`

## Goal

Implement the `perry_session` tool of section 6 of `docs/design-v10.md` with the levels of section 4.1. Use the code of the REST routes, not a copy.

## Scope

1. The actions `list`, `get`, `create`, `update` (title, model, thinking level, archived), `compact`, `fork`, `side_chat`, `abort`, `delete`.
2. The extension part and the tool text (which actions need a confirmation in a shared session).
3. Tests for each action, the levels, a private session, and the node test.

## Acceptance criteria

- `scripts/check-all.sh` passes on Linux, macOS and Windows.

## Log

## Follow-ups
