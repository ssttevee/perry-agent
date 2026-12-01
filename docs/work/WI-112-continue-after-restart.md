# WI-112: Continue the turns that a restart stopped; keep the queue

- Status: done
- Wave: 33
- Depends on: —
- Path: `crates/perry-server` (pool, db, sessions API), `crates/perry-runner` (supervisor, queue), `crates/perry-protocol` (if a field is needed), `ui/perry-ui` (session status, workspace setting), `docker/runner/entrypoint.sh` (not expected)
- Branch: ssttevee/continue-after-restart

## Goal

See `docs/design-v8.md` section 4. A turn that a restart of the workspace container stops continues automatically, once. The prompt queue stays after the restart.

## Scope

- Find the loss: a new runner epoch, `unknown_session` in `RunnerPool::restore`, and a pi process that exits while it is busy. Write `interrupted_at`, `interrupt_reason` and the turn id to `sessions` in the same transaction that sets `stopped` (migration that only adds columns).
- When the workspace container is ready, start each interrupted session from its pi session file and send the continue prompt of section 4 as the system user. One continue for each turn. No second continue in the first 60 seconds after one. Stop or archive by a user cancels it.
- `waiting_ui`: the prompt says that the question got no answer.
- Workspace setting `auto_continue` (default on): API and Settings > Workspace > General.
- The UI shows "Stopped by a restart" and a "Continue" button for a session that was not continued (setting off, or the 60-second rule).
- pi and a missing tool result: write a live test (behind `PERRY_PI_BIN`, `#[ignore]`) that kills pi in a tool call and resumes the file. If the model API refuses the history, the runner adds a tool result for each open tool call before it starts pi. Record what pi 1.7.0 does in the log.
- Queue: the runner writes the queue of each session to `/ws/sessions/<session file>.queue.json` when it changes, and reads it at start. A queued prompt goes after the continue prompt.
- Restart policy `unless-stopped` for the workspace containers (`HostConfig.RestartPolicy`). Check that the reconcile at server start handles a container that Docker started again.

## Acceptance criteria

- A server test with the fake runner: a running session, a new epoch, then exactly one continue prompt. Also: the 60-second rule, a user stop, the setting off, `waiting_ui`, a server restart between the loss and the ready runner (the record is in the DB).
- A runner test: the queue stays after a restart of the daemon.
- A test with the fake pi for the added tool results, if they are needed.
- A check on the live stack: start a long `sleep` tool call in a session, recreate the workspace container, and see the continue (orchestrator does it with the browser, give the steps in the log).
- `scripts/check-all.sh` passes.

## Log

### What I did

- **Runner queue** (`perry-runner`, `supervisor.rs`). The runner writes `<session file>.queue.json` at each `queue_update`. It writes to a temporary file and renames it, so a crash leaves no partial file. An empty queue removes the file. A new pi process reads the file. A missing, empty or damaged file gives no queue. The first plain prompt that pi accepts after a start (this is the continue prompt) sends the saved prompts to pi as steer and follow-up prompts, so they run after it. A prompt that pi refuses stays for the next prompt. `abort`, `clear_queue` and `remove_session` remove the file. The process exit does not remove it. Tests: `crates/perry-runner/tests/supervisor.rs` (the file, the daemon restart, a damaged file, remove).
- **Record of the loss** (`perry-server`). Migration `0112_continue_after_restart.sql` only adds columns (see `docs/design-v8.md` section 4, "As built"). `Db::record_interruption` sets `stopped` and writes the loss in one transaction. The pool calls it for: `SessionUnknown` (a new runner epoch), `unknown_session` in `restore`, a runner that is down at the server start or goes away, and (in `api/state.rs`) a busy session whose pi process ended (`process_exit`).
- **Continue** (`api/sessions.rs`, `continue_session`). It takes the session lock and claims the continue in the database (atomic). It then sends the prompt of design v8 section 4 as the system user "Perry". The text is different for `waiting_ui` (it says that the question got no answer) and for `process_exit`. Triggers: a `stopped` state event for a `pending` row, `RunnerConnected`, the end of `restore` (also for a loss that an earlier server process recorded), and the button. An archived workspace does not start a runner.
- **Rules.** One continue for each turn (the claim is atomic). No second automatic continue in the first 60 seconds after a continue (`continued_at` is in the database, so it survives a server restart). `POST /sessions/{s}/abort` and an archive cancel a waiting continue. The setting `auto_continue` (default on) is in `PATCH /workspaces/{ws}`, in the `Workspace` view and in Settings > Workspace > General.
- **API and UI.** `POST /sessions/{s}/continue` is the button. The `Session` view has `interruption` while the session is `stopped`. The session pane shows a bar "Stopped by a restart" (or "Stopped: the agent process exited"). The bar has a "Continue" button when the server does not continue by itself. `ui/fixture` got the same endpoints.
- **Docker.** Workspace containers get `RestartPolicy unless-stopped` (`ContainerSpec.restart_unless_stopped`). The reconcile at the server start already keeps a container that Docker started again. Two tests cover it.
- **Tests.** Server, full app with a real runner and the fake pi (`crates/perry-server/tests/app.rs`): a restart in a turn gives exactly one continue prompt; the question text for `waiting_ui`; the setting off and then the button (and a second press gives `409`); a user stop cancels; a second loss in the first 60 seconds is not continued; a server restart between the loss and the ready runner (the record is in the db). Fake runner (`tests/api.rs`): a pi exit while busy. Db tests: record, claim, cancel, setting, migration. UI: bar, button, setting.

### pi 1.7.0 and a missing tool result

I read pi 1.7.0 (installed with `npm install --prefix $HOME/.cache/perry-tools/pi`). `@earendil-works/pi-ai` `dist/api/transform-messages.js` runs before each request. It inserts a synthetic tool result with the text "No result provided" for each open tool call (an assistant message with tool calls and no results), and it does the same when a new user message follows. So the model API does not refuse a history that a restart cut in a tool call. **The runner does not add tool results.** I did not write a fake-pi test for the repair, because there is no repair.

I wrote the live test `live_pi_resume_after_a_stop_in_a_tool_call` in `crates/perry-runner/tests/supervisor.rs` (`#[ignore]`, needs `PERRY_PI_BIN` and an LLM key). It starts a `sleep 300` tool call, stops pi, resumes the session file and sends a continue prompt. **I did not run it: there is no LLM key in this environment.** The orchestrator or the user can run:

```
PERRY_PI_BIN=$HOME/.cache/perry-tools/pi/node_modules/.bin/pi \
  cargo test -p perry-runner --test supervisor -- --ignored live_pi_resume
```

(The agent directory of the environment must have a model and a key. `PERRY_PI_MODEL` sets the model.) If the test fails with a model API error, add the repair in the runner: a tool result "The tool call was stopped by a restart of the workspace container." for each open tool call before pi starts.

### What I did not do

- The idempotency key in the runner for the continue prompt (the plan of the review child suggested it). The claim in the database prevents a second prompt. If the server crashes after the claim and before pi gets the prompt, the row stays `stopped` with the state `sent`, and the UI shows the "Continue" button. If the server crashes after pi has the prompt but before the session is `idle`, a restart of the server can show a stopped session. This is rare. It is not a duplicate prompt.
- A per-item id for queued prompts. A crash between pi accepting a restored queued prompt and the next `queue_update` can send it twice after a second restart. This is rare.
- Repair of a tool result in the session file (not needed, see above).
- Durable terminals (out of scope, as in the design).

### Changes in files that other items may own

- `crates/perry-server/src/db/tests.rs`: the two lists of migration numbers now end with `112` (`migrations_0003_and_0004_keep_existing_data`, `migration_0008_applies_after_0009`). Other items that add a migration must add their number there too.
- Migration number `0112` (the item number) and not `0017`, so two branches do not take the same number. sqlx runs migrations in the order of the number, so the next migration must be above 112.
- `docs/design-v8.md` section 4: the "As built" part.
- `ui/fixture`: `POST /sessions/{s}/continue`, `interrupt_session`, `continued`, and `auto_continue` in `PATCH /workspaces`.
- The new system user is in the `users` table. `list_users` and `search_users` skip it (`oidc_issuer = 'perry:system'`).

### What the orchestrator must check (live stack, with the browser)

Do not redeploy the shared stack; use the stack after the item is merged and deployed in the normal way. Steps:

1. Open a session in a workspace. Send the prompt: "Run the bash command `sleep 600` and wait for it." Wait until the tool call runs (status `running`).
2. Send a second prompt in the same turn (it goes into the queue): "After that, say the word queued." Check that the queue shows it.
3. Recreate the workspace container: Settings > Workspace > General > Recreate container (admin), or `docker rm -f perry-ws-<workspace id>` and then use the session. (With `unless-stopped`, `docker restart perry-ws-<workspace id>` also works. It is the same loss.)
4. Expect: the session shows "Stopped by a restart" for a short time, then it runs again. The transcript has one user message from "Perry" that starts with "[Perry] Your last turn stopped because the workspace container restarted". The agent checks its work. After the continue prompt, the queued prompt runs.
5. Expect exactly one "Perry" prompt. Wait 2 minutes and check again.
6. Turn the setting off (Settings > Workspace > General > Continue after a restart: Off). Repeat steps 1 and 3. Expect: the session stays stopped with "Stopped by a restart" and a "Continue" button. Press it: the turn continues once.
7. Server restart: do step 1, then restart the `perry-server` container while the workspace container is down (`docker stop` the workspace container first, but note that an explicit `docker stop` is a stop that `unless-stopped` respects; use `docker kill` instead so that Docker starts it again). Expect a continue after the server is up.

### What the user must test

- The text of the continue prompt (design v8 section 4) in real use: the agent should check its work and not repeat a command that already ran.
- A restart of the host (reboot or restart of Docker): the workspace containers should come back (`unless-stopped`) and the turns should continue.
- The live pi test with a key (see above).

### Checks

- `GIT_CONFIG_GLOBAL=/dev/null CARGO_NET_GIT_FETCH_WITH_CLI=true scripts/check-all.sh`: "All checks passed." (root fmt, clippy, tests; ui fmt, clippy, tests; wasm check). No flaky test failed in the last run.
- One test needed a change: `activity_rev_changes_only_for_meaningful_activity` (`tests/marks.rs`). A busy session whose process ends is now stopped and continued, not `error`. The test makes the session idle before the `error` event.
- The live pi test and the live stack check did not run (no LLM key, and the stack is for the orchestrator).

### Review (codex child, gpt-6.1-terra, high)

Five findings. Fixed:

- A failed continue erased the record (the start or a state event cleared it first). Now the record stays (`keep_interruption`, `clear_interruption`, `release_continue`) until pi accepts the prompt. A failed send leaves the state `manual`, and the UI shows the button also for an `idle` session. Test: `a_continue_that_pi_refuses_keeps_the_record_for_the_button`.
- The queue file lost the saved prompts that pi did not have yet when the runner exited during the replay. The file now has the queue of pi plus the saved prompts that were not sent. The replay sends one prompt at a time. Test: `the_file_keeps_the_prompts_that_pi_does_not_have_yet`.
- A continue of a side chat did not take the lock of the parent. It now uses `lock_side_chat`, as a user prompt does.
- A manual claim of `sent` could send twice: the session lock and the cleared record after a successful send stop that. I kept `sent` as claimable for the case of a server crash.

Not fixed:

- A stop (abort) and a loss that overlap: the abort cancels the record, the lock is free, and a restart before the abort takes effect records a new loss and continues the turn. The window is very small, and the turn was stopped by a restart too. Add to follow-ups if it shows in use.


### Orchestrator live check (2026-12-01)

Live stack redeployed from `main` (WI-111, WI-112, WI-115, WI-116). Session in the Demo workspace (local mode, model Qwen3.8-Flash-Next), prompt: one bash call `sleep 600 && echo SLEPT`, then reply DONE.

1. **Recreate from Settings** (the container still had the old runner image, so no queue file): the continue prompt came at once, and the agent started the `sleep` again. The reason text said "the agent process exited (the process stopped while it worked)", because the recreate stopped pi before the runner. Expected: "the workspace container restarted".
2. **Queue file** (new runner image): a queued follow-up gave `<session>.jsonl.queue.json` with the prompt.
3. **`docker kill` of the workspace container**: Docker did not start it again. Docker treats `kill` as a manual stop, and `unless-stopped` does not restart it. The server only tried to connect again every few seconds. It did not start the container.
4. **`docker start`** (as a Docker restart): one continue prompt with the reason "the workspace container restarted (the runner lost the session)", the queued follow-up was back in the queue, and the agent ran the `sleep` again.
5. **Queue after the restart**: the `sleep` ended (the result `SLEPT`), the agent replied DONE, then the restored queued follow-up ran and the agent replied QUEUED-OK. The queue file was removed after that.
6. **UI**: after the restart the open session page did not show the new turn (the tool call and "Working") until a reload of the page.

Findings (follow-ups below): the reason text for a recreate, no restart of a dead workspace container while the server runs, and the stale live view after a new runner epoch.

## Follow-ups

- A user stop that overlaps a runner loss can still start a continue (see the review notes). Record the stop intent under the session lock if this shows in use.

- Add an idempotency key for the continue prompt (session id and turn id) with a durable list in the runner, if a lost continue after a server crash shows up in real use.
- Give each queued prompt an id, so that a second restart cannot send a restored prompt twice.
- Run the live pi test with a key and record the result here. If the model API refuses the history, add the tool-result repair of design v8 section 4.
- The `Session` view could show the reason `process_exit` with the last exit code. The runner does not report the code now.
- A durable terminal (design v8 section 4, "What else must stay").
- Recreate reason: when the server stops or recreates the workspace container itself, record the reason "the workspace container restarted (recreate)", not `process_exit`. (Live check, 2026-12-01.)
- Dead workspace container while the server runs: when the runner connection fails and Docker reports the container as exited, and the database says `running`, start the container (the same rule as the reconcile at server start), with a back-off. This matters for an out-of-memory kill under the new memory limit when Docker does not restart it, and for a manual `docker kill`. (Live check, 2026-12-01.)
- Stale live view: after a new runner epoch, an open session page does not show the new turn until a reload. The client must handle the new epoch (gap and reload of the entries). (Live check, 2026-12-01.)
