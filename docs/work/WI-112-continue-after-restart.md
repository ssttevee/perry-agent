# WI-112: Continue the turns that a restart stopped; keep the queue

- Status: in-progress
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

## Follow-ups
