# WI-118: Fixes from the live check of the continue after a restart

- Status: done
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

### What I did

1. **Recreate reason.** `RunnerPool` sets a stop cause (`recreate`, `new_image`) on the connection before the host stops the container. A session whose pi exits then gets that reason, and `evict` uses it too. The API shows it as `restart`. The continue prompt names the cause. The state handler does not send the continue at once for these reasons: the `RunnerConnected` event sends it. A failed recreate clears the cause. No migration was needed.
2. **Connect after a recreate.** The recreate hook connects to the new runner when a turn waits for its continue (`has_pending_continue`). Without this, no continue ran until a request came. A recreate of a stopped workspace does not start it.
3. **Dead container.** New `WorkspaceHost::recover` and `WorkspaceRuntime::recover` start a container that is exited or missing when the state is `starting`, `running` or `error` and the workspace is not archived. The pool starts one recovery task for each workspace on `ClientEvent::Disconnected`. The back-off is 2, 5, 15, 60 s and then 300 s (`RECOVER_BACKOFF`; a host can change it for tests). The task ends when the slot is empty (admin stop, archive, recreate and delete evict it). It checks the slot under the lifecycle lock.
4. **Stale live view.** I could not reproduce the exact cause from the code alone. Findings: (a) after `unknown_session` the server sent no `gap`, and (b) a resync that the runner answered with `unknown_session` gave a plain error, which the client ignores, so its resync stayed pending. Fixes: the server writes the interruption and then sends a `gap`; it answers a resync with `unknown_session` by `ResyncResult {gap}` with no epoch, so the client loads the entries again. Client-core already handled a new epoch. I added a client test (`an_open_session_follows_the_new_turn_after_the_runner_lost_it`).
5. Design v8 sections 4 and 9 updated.
6. Review by a codex child: I fixed its four findings (no gap at each runner stop because the reload would start a stopped workspace; no connect after a recreate without a waiting turn; slot check under the lifecycle lock; gap after the database write).

### What I did not do

- I did not run `run_on` for macOS and Windows: this agent has no `run_on` tool. `scripts/check-all.sh` passed on macOS (this host). Linux and Windows are not run.
- The session list: I did not find a separate defect. It uses `session_updated` messages, which the server already sends.
- No change in `ui/perry-ui`.
- I do not know if (a) and (b) above are the real cause of the stale page. The live check must show it.

### What the orchestrator must check (live check)

1. Open a session page (Demo workspace). Prompt: one bash call `sleep 600 && echo SLEPT`, then reply DONE.
2. Settings: recreate the workspace container. Expect one continue prompt with "the workspace container restarted (it was created again)". The open page must show the new tool call and "Working" without a reload. Make sure the server log has no `process_exit`.
3. `docker kill perry-ws-<id>` (not the protected containers). Expect log lines "cannot start..." or "was dead; it is started again" within about 2 s, a new container, one continue prompt, and the live page updates without a reload.
4. Admin stop of the workspace while the page is open: the container must stay stopped (no recovery start, no wake-up from the page).
5. Check an image pull failure case if possible: the log shows retries with the back-off.

### What the user must test

- The same as 2 and 3 on the real stack, with the session page open in a browser and in the desktop app.


### Orchestrator live check (2026-12-01, build 0.0.1+e1205d2)

Session in the Demo workspace with one bash call `sleep 300`, the session page open the whole time (the recreate came from a `fetch` in the page, not from Settings).

1. **Recreate:** one continue prompt with the reason "the workspace container restarted (it was created again)". The server log says "the session stopped with the container" with the cause, and no `process_exit`. The agent ran the `sleep` again. **The open page showed the continue prompt without a reload, but not the new turn** ("Worked for 0s", no running tool call, no "Working"). Still partly stale.
2. **`docker kill`:** the server log says "the workspace container was dead; it is started again", and the container was back after 2 s. One continue prompt ("the runner lost the session"). **The open page showed the new turn without a reload** ("Running sleep 300 ...", "Working for 17 s").
3. **Admin stop:** not checked live. The UI has no admin stop other than Archive, and the server tests cover it.

Result: findings 1 and 2 are fixed. Finding 3 is fixed for a crash, but not for a recreate. Follow-up: WI-119.

## Follow-ups

- The recovery task has no limit on its tries. Show a workspace error in the UI after N failed tries.
- If the stale page still shows after these fixes, add a log of the epoch and `gap` messages in the client and look at the live case.
