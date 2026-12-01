# WI-118: Fixes from the live check of the continue after a restart

- Status: in-progress
- Wave: 34
- Depends on: 112
- Path: `crates/perry-server` (pool, sessions, docker runtime), `ui/client-core` and `ui/perry-ui` (session view after a new runner epoch), `docs/design-v8.md` section 4 and 9
- Branch: ssttevee/continue-fixes

## Goal

Fix the three findings of the orchestrator live check in `docs/work/WI-112-continue-after-restart.md` ("Orchestrator live check"). WI-114 (self-update) depends on a recreate followed by a continue, so these must work first.

## Scope

1. **Reason of a recreate.** When the server itself stops or recreates a workspace container (admin recreate, image check, archive, the later self-update), record the reason "the workspace container restarted" with a short cause ("recreate", "new image"), and not `process_exit`. Today the recreate stops pi first, and the session records a process exit.
2. **A dead workspace container while the server runs.** When the runner connection fails and Docker reports the container as exited (or missing) while the database says `running` (and the workspace is not archived or stopped by an admin), start the container again with the same rules as the reconcile at server start, with a back-off (for example 2, 5, 15, 60 seconds, then each 5 minutes) and a log line. Then the continue of WI-112 follows as usual. Check that this does not fight an admin stop, an archive, a recreate in progress, or an image pull error.
3. **Stale live view after a new runner epoch.** An open session page does not show the new turn (the tool call and "Working") after a restart of the workspace container until a reload of the page. Find why (for example the client stays on the old epoch, or the server does not send a `gap`), and fix it so that the open page shows the new turn without a reload. Also check the session list.
4. Update `docs/design-v8.md` sections 4 and 9 when the behavior changes.

## Acceptance criteria

- Server tests: the recreate reason; the start of a dead container with the back-off and the cases where it must not start one.
- A client-core or UI test for the new epoch: the open session gets the events of the new runner process.
- `scripts/check-all.sh` passes.
- The orchestrator repeats the live check (recreate, `docker kill`, open session page).

## Log

## Follow-ups
