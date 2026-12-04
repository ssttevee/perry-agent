# WI-161: The perry_schedule tool

- Status: done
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

- Added the seven actions of `perry_schedule` in `agent_actions/schedule.rs`. Each action calls the REST function with the user of the call. The level table did not change.
- A schedule of a private session is private. The tool sets `private` and the model cannot. A shared session never reaches a private schedule.
- `update` sends the revision of the plan as `If-Match`. `execute` checks the identity of the target again.
- Added the extension part `schedule-tool.ts` (11 minute wait) with `schedule-tool.test.mjs`. Changed one line each in `index.ts`, `index.test.mjs`, `side-chat.test.mjs` and `agent_actions/tests.rs`.
- Tests: `schedule_tests.rs` (15 tests) and the node test.
- Codex plan (`gpt-6.1-terra`): used for the privacy rules and the test list. Codex review: no bypass. Two minor findings, both fixed (a `null` of `project` in an update, and the tests of the plan checks).
- Decisions: `docs/design-v10.md` section 7.5.
- Checks: `scripts/check-all.sh` passed on macOS. I did not run it on Linux and Windows.
- Not done: no test with a real pi. The work item says the checks must pass on Linux and Windows too.

### Orchestrator checks after the merge

- `main` at `dcf0717f` (WI-159 to WI-162): `scripts/check-all.sh` on Linux (11 steps) and Windows (10 steps) ok. macOS ok on each branch; clippy, the node tests and the agent action tests ok on the merge.

## Follow-ups

- Run `scripts/check-all.sh` on Linux and Windows.
- `delete` and `run` have no revision precondition in the REST routes.
- The WI-160 agent edits the same stub test in `agent_actions/tests.rs`. Expect a small merge conflict there.
