# WI-119: The open session page after a recreate

- Status: done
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

### Cause (found with a test)

The server forwards events the same way in both paths. The difference is in the client reload for a new epoch.

- Crash path: the new runner does not know the session. The server records `unknown_session` and sends a `gap`. The page reloads the entries before the new turn starts.
- Recreate path: the old runner stops pi and the server records the stop with the cause. No `gap` comes. The continue turn starts at once in the new runner. The first event of the new epoch makes the page reload the entries and follow from the `last_seq` of the response. That `last_seq` already includes `agent_start` and the tool call. The pi file does not hold a tool call that still runs. So the page has `running` (from the cached status) but no tool row, and then "Worked for 0s".

New test `an_open_session_shows_the_running_turn_after_a_recreate` (client-core, `tests/store.rs`) failed before the fix: `running: true`, `tools: {}`.

### What I did

- `actor.rs` `load_entries`: after a new epoch the baseline is 0. The resync after the reload replays the new epoch from its first event. Replayed events apply by message identity, so no row is doubled. A `debug` log shows the new epoch.
- Updated two older client tests that expected the resync from the entries watermark (now `last_seq` 0). Updated `docs/design.md` section 9.2.
- Codex review: no duplicate-row or race finding. One limit: a new epoch with more than 10000 events (ring buffer) gives a `gap`, and then the old behavior applies.
- `scripts/check-all.sh` passed on macOS.

### What I did not do

- No `run_on` (no tool). Linux and Windows are not run.
- No server change: I found no server defect. The tool row of the turn that the recreate stopped is not in the pi file, so it cannot show after a reload. I did not change this.
- No live check (shared stack).

### What the orchestrator must check (live check)

1. Open a Demo session page. Prompt: one bash call `sleep 600 && echo SLEPT`, then reply DONE.
2. Recreate the workspace container (`POST /api/v1/workspaces/{ws}/recreate`) with the page open.
3. Expect, without a reload: the continue prompt, the running `sleep` tool row and "Working".
4. Repeat with `docker kill perry-ws-<id>` and check that it still works.
5. Open the browser console log at debug level for "new epoch: replay from the first event".

### What the user must test

The same recreate with the desktop UI and the web UI open.

### Orchestrator live check (2026-12-01, build 0.0.1+2621c80)

A Demo session with one bash call `sleep 300`, the session page open. `POST /api/v1/workspaces/{ws}/recreate` from the page. 35 s later, without a reload, the page showed the continue prompt ("it was created again"), the row "Running sleep 300 && echo SLEPT..." and "Working for 33s". Fixed.

## Follow-ups

- Show a running tool of a turn that more than 10000 events old when the buffer has a gap (ask the runner for a state snapshot).
- The stopped turn loses its tool call row after the recreate (pi file has no entry for it).
