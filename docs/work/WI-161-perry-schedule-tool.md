# WI-161: The perry_schedule tool

- Status: in-progress
- Wave: 53
- Depends on: 158
- Path: `crates/perry-server` (the schedule actions in the agent action module), `docker/runner/pi/perry/` (a new part of the extension and its node test)
- Branch: `ssttevee/perry-schedule-tool`

## Goal

Implement the `perry_schedule` tool of section 6 of `docs/design-v10.md`. Use the code of the REST routes, not a copy. A schedule that a private session creates is private (WI-156).

## Scope

1. The actions `list`, `get`, `create`, `update`, `delete`, `run`, `runs`.
2. The extension part and the tool text.
3. Tests for each action, a private schedule, and the node test.

## Acceptance criteria

- `scripts/check-all.sh` passes on Linux, macOS and Windows.

## Log

## Follow-ups
