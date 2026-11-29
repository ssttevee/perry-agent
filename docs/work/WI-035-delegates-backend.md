# WI-035: Delegates (extension, runner, server)

- Status: done
- Wave: 8
- Depends on: —
- Path: `docker/runner`, `crates/perry-runner`, `crates/perry-protocol`, `crates/perry-server`, `crates/perry-client-core`, `ui/fixture`
- Branch: ssttevee/implement-delegate-backend

## Goal

Let a pi session start delegate sessions through a `delegate` tool. Each delegate is a normal Perry session with a parent. See `docs/design-v2.md` section 7, with the contracts of 7.2.1 (runner requests), 7.2.2 (first-run state machine) and 7.2.3 (archive).

## Scope

- Pi extension `delegate` (TypeScript, loaded by jiti) in `docker/runner/pi/delegate/index.ts`, installed at `/opt/perry/pi/delegate/` in the runner image. It follows section 7.2. Check the pi 1.7.0 extension API (`docs/extensions.md` of the npm package) for `registerTool`, `onUpdate` and the abort signal.
- Runner:
  - start each pi process with `--extension` and the `PERRY_*` env values;
  - a loopback HTTP API (`POST /delegates`, `GET /delegates/{id}/result` long poll, `POST /delegates/{id}/abort`) with a token for each pi process;
  - runner-initiated requests (`Request {rid, body}` / `Response {rid, result}`), handled in a separate server task, with the 30 s timeout and the `disconnected` failure; the request `create_delegate` with `delegate_key`;
  - the first-run state machine of section 7.2.2 and the last assistant text;
  - 4 open delegates for each parent.
- Protocol: `Session.parent_session_id`, trigger `delegate`, the runner messages.
- Server: migration `0004` (`parent_session_id`, `delegate_key` unique, trigger value), `create_delegate` handling (idempotent by `delegate_key`), the list filter and `GET /sessions/{s}/delegates`, the archive order and lock of section 7.2.3.
- Client core: keep delegates out of the top-level session lists, and a call for the delegates of a session.
- UI fixture: delegates for one fake session (a prompt with the word `delegate` makes a fake delegate tool call and a child session).
- Docs: `docs/design.md` sections 5, 9 and 14, and the protocol README.

## Acceptance criteria

- Runner tests with a fake pi: the HTTP API, the token check (a parent cannot read or abort the delegate of another parent), the states `done`, `failed` (error stop reason and process exit), `aborted`, the long poll timeout answer, the limit of 4, `runner restarted`.
- Protocol and server tests: a runner request while the same connection handles other messages (no deadlock with `start_session`), timeout, disconnect, the same `delegate_key` twice gives one session.
- Server tests: `create_delegate` creates a row with the right fields, rejects a delegate parent and an archived parent, the list filter, the archive order (create after archive start fails; delegates stop before the worktree goes), a scheduled parent.
- A test of the extension logic if it is practical without a real pi (for example a small Node script test), else a manual check in the runner image with a real model (the local stack has the `strata` provider). Record the result in the log.
- Root and `ui/` pass fmt, clippy and tests. The runner image builds.

## Log
- Plan (codex gpt-6.1-terra, effort high, role design). The main points:
  - Protocol: `RunnerToServer::Request {rid, body: RunnerRequest}` and `ServerToRunner::Response {rid, result: RunnerResponse}`. `rid` has the `r-` prefix. `RunnerRequest::CreateDelegate` has `delegate_key`, `parent_session_id`, `task`, `title`, `model`. `Session.parent_session_id`, trigger `delegate`, list query `parent` and `include_delegates`. Do not change the version constants.
  - Runner: new `delegates.rs` with a loopback HTTP API (hyper, no hand parsing), one random token for each pi process (constant time compare), and an environment that the server cannot override. A lifecycle observer in the supervisor sees the raw events and the process exit. It must be set up before the first prompt runs, because `delegate_created` can arrive after `agent_end`. States: `starting → running → done|failed|aborted`, frozen at the first `agent_end`. Four permits for each parent. Long poll 25 s. Pending `rid` requests live on the connection generation, time out after 30 s and fail with `disconnected`.
  - Server: migration `0004` rebuilds `sessions` (the trigger check changes). A dedicated request handler path in the client and the pool (not a broadcast), run in its own task. Per-parent lock in the API state. The archive marks the parent first, then the delegates, then the worktree. `delegate_key` is unique, and a duplicate returns the same session.
  - Client core and fixture: keep delegates out of the top-level lists, add a delegates call, and a fake delegate in the fixture.
  - Extension: plain JSON Schema and no import, so Node can test it without pi.

- Done:
  - Extension `docker/runner/pi/delegate/index.ts` (plain JSON Schema, no import). It is in the image at `/opt/perry/pi/delegate/`. The tool is not registered when `PERRY_DELEGATE_DEPTH` is not `0`. The call uses `<parent>/<toolCallId>` as the key, retries a 5xx or network error with the same key, handles the answer `queued` (the parent has too many open delegates), repeats the long poll, and sends `abort` when the signal fires. An abort while the create call is open ends the call at once and aborts the delegate when it appears.
  - Runner `delegates.rs`: loopback hyper API (`POST /delegates`, `GET /delegates/{id}/result`, `POST /delegates/{id}/abort`), one random token for each pi process (new at each start, dropped at the stop), constant time token check, ownership check (a parent cannot read or abort the delegate of another parent), depth check, 25 s long poll, 4 slots for each parent, `RunnerRequests` (`rid` with `r-`, 30 s timeout, `disconnected` on a lost connection or a replaced connection), and the first-run state machine in a supervisor `Observer` (`agent_start`, first `agent_end`, process exit). `PiBackend` gets `--extension` and the `PERRY_*` values through an `EnvHook` (the server cannot override them).
  - Protocol: `Request`/`Response`, `RunnerRequest::CreateDelegate`, `RunnerResponse`, `StartSession.delegate`, `Session.parent_session_id`, trigger `delegate`, list query `parent` and `include_delegates`. The version constants are unchanged.
  - Server: migration `0004`, `Db::create_delegate_session` (idempotent by `delegate_key`), `api/delegates.rs` (`create_delegate`, `GET /sessions/{s}/delegates`), the list filter, the per-parent lock, the archive order of section 7.2.3, and a request handler that the pool runs in its own task.
  - Client core: `Api::delegates`, `Store::load_delegates`, `Store::delegates`; delegates are not in `sessions()` and `server_sessions()`. Fixture: a prompt with `delegate` makes a fake `delegate` tool call and a child session; the fixture list follows the filter rules.
  - Docs: `docs/design.md` (sections 5, 9.2.1 and 14), the protocol README, the runner image README.
- Checks and live check:
  - `scripts/check-all.sh` passes (root and `ui/`: fmt, clippy, tests, wasm check). Both images build (`docker/server`, `docker/runner`). Note: `scripts/check-all.sh --docker` failed once in the server image, because the BuildKit cache mounts (`/src/target`, `/src/ui/target`) are shared by all worktrees and held an old `perry-protocol` (cargo compares file times). I built both images again with a copy of the Dockerfiles that has its own cache ids, and both worked. The orchestrator should expect this when it builds images of several branches on one Docker host (a `docker builder prune --filter type=exec.cachemount` fixes it).
  - Extension test without pi: `node --test docker/runner/pi/delegate/index.test.mjs` (8 tests; Node 22.18 or newer runs the TypeScript file without a flag).
  - Live check of the image with a real pi 1.7.0 and a mock OpenAI-compatible model and a mock runner API (script in the session scratchpad, not in the repository). Pi loaded `/opt/perry/pi/delegate/index.ts` through jiti, offered the tool `delegate` to the model, ran it, sent the update with `details.session_id`, got the result, and answered with it. With `PERRY_DELEGATE_DEPTH=1` the model did not get the tool. I did not run a full live check with the `strata` model and the full stack.
  - Server test with a real pool and a real runner daemon (`tests/app.rs`, `a_delegate_runs_through_the_runner_request_path`): the request goes through the server connection, the handler calls `start_session` and `prompt` on the same connection, and the long poll returns the result. This is the no-deadlock check.
- Not done or different from the design:
  - The first run ends at the first `agent_end` unless `willRetry` is `true` (pi retries after such an `agent_end`). Design 7.2.2 does not name `willRetry`. Pi sends `agent_settled` later; the runner does not wait for it.
  - `POST /delegates` answers `202 {status: "queued"}` after 25 s when no slot is free, and the extension asks again with the same key. Reason: Node `fetch` has a header timeout of 300 s, so one HTTP request must not wait longer than a long poll.
  - A delegate prompt is recorded in `session_prompts` with the creator of the parent as the user.
  - Migration `0004` does not rebuild `sessions`. sqlx runs each SQLite migration in a transaction (it ignores `-- no-transaction`), so `PRAGMA foreign_keys = OFF` has no effect and the DROP of `sessions` would delete `session_prompts` and clear `schedule_runs.session_id`. The migration uses `ALTER TABLE ADD COLUMN`, the `writable_schema` change of the CHECK, and `writable_schema = RESET`. It does not name the other columns, so it merges with migration `0003` (WI-030) without a change. A test checks the data, all pooled connections and the unique key.
  - A failed archive of a parent opens the parent again (the archive mark is undone). The delegates that the archive stopped before the failure stay archived. The repeat finds archived sessions that are not `stopped` (the state `stopped` is the last step) and cleans them up.
  - An unknown delegate (runner restart) gets `failed` / `runner restarted` for any token. It shows nothing about other parents.
- Review (codex gpt-6.1-terra, effort high, role review). Findings and actions:
  - High, archive retry could skip cleanup of an archived but not stopped session: fixed. The repeat now cleans up archived sessions that are not `stopped`, or have an open worktree, or have such delegates. Tests added.
  - High, a lost `create_delegate` answer could free the slot of a delegate that the server still makes: fixed. The creation runs in its own task (it ends and binds the delegate even when the HTTP client leaves), and a call without an answer keeps its slot for the next try of the same key (it expires after twice the request timeout). Tests added.
  - Medium, an abort during the create call could leave a delegate: fixed in the extension (see Done). Test added.
  - Medium, a delegate without a model did not use the parent model: fixed in `create_delegate_session`. Test added.
  - The review found no important issue in the token and ownership checks or in the separate server request task.

## Follow-ups

- WI-030 (migration 0003) and WI-035 (0004) touch `sessions`. After both merge, run the migration test of this item (`migration_0004_keeps_the_data_and_every_connection_takes_the_new_trigger` in `crates/perry-server/tests/delegates.rs`). It runs the old migrations up to 0002 only.
- The orchestrator must change the protocol version constants after wave 8 (`StartSession.delegate`, `Request`/`Response` are new runner messages; `parent_session_id` is a new field).
- A user message to a delegate before its first run ends is a follow-up of the same run (as designed). Check this with a real pi when WI-036 shows delegates in the UI.
- The unit `Delegates` keeps the result of a finished delegate for one hour, then drops it. A parent that polls later gets `failed` / `runner restarted`. Make this longer or persistent if long parent runs need it.
- The delegate prompt of the task is recorded with the user of the parent session. WI-036 can show a note that the prompt came from the parent.
- A full live run with the `strata` model on the local stack (parent session with a real `delegate` call) is still open. WI-036 can do it with the UI.
