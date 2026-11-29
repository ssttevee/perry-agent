# WI-035: Delegates (extension, runner, server)

- Status: in-progress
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
