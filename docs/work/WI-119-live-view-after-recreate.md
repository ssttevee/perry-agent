# WI-119: The open session page after a recreate

- Status: in-progress
- Wave: 35
- Depends on: 118
- Path: `ui/client-core` (actor, epoch and gap handling), `crates/perry-server` (what a subscribed client gets when the runner of a workspace changes), tests
- Branch: ssttevee/fix-live-view-after-recreate

## Goal

After a recreate of the workspace container, an open session page must show the new turn (the tool calls, "Working") without a reload. See the live check in `docs/work/WI-118-continue-fixes.md`: after a `docker kill` the open page follows the new turn, but after a recreate (admin recreate, and later the self-update of WI-114) it shows only the continue prompt and then "Worked for 0s".

## Scope

- Find the cause with facts. Add debug logs (`tracing` in the server, the existing log in client-core) for the epoch, `gap`, replay and resync messages of a subscribed session, and compare the crash path and the recreate path. A test with the fake runner that runs both paths is the best tool.
- Fix the cause. The open page must get the events of the new runner process in both paths. Also check the turn that the recreate stopped: today it shows "Worked for 0s" and loses its tool call row.
- Keep the debug logs at `debug` level.

## Acceptance criteria

- A test (server or client-core) that fails before the fix and passes after it, for the recreate path.
- `scripts/check-all.sh` passes.
- The orchestrator repeats the live check: recreate with the page open.

## Log

## Follow-ups
