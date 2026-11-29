# WI-035: Delegates (extension, runner, server)

- Status: todo
- Wave: 8
- Depends on: —
- Path: `docker/runner`, `crates/perry-runner`, `crates/perry-protocol`, `crates/perry-server`, `crates/perry-client-core`, `ui/fixture`
- Branch:

## Goal

Let a pi session start delegate sessions through a `delegate` tool. Each delegate is a normal Perry session with a parent. See `docs/design-v2.md` section 7.

## Scope

- Pi extension `delegate` (TypeScript, loaded by jiti) in `docker/runner/pi/delegate/index.ts`, installed at `/opt/perry/pi/delegate/` in the runner image. It follows section 7.2. Check the pi 1.7.0 extension API (`docs/extensions.md` of the npm package) for `registerTool`, `onUpdate` and the abort signal.
- Runner:
  - start each pi process with `--extension` and the `PERRY_*` env values;
  - a loopback HTTP API (`POST /delegates`, `GET /delegates/{id}/result` long poll, `POST /delegates/{id}/abort`) with a token for each pi process;
  - the runner protocol request `create_delegate` to the server and its answer;
  - the end-of-run detection (`agent_end`, then idle) and the last assistant text;
  - 4 open delegates for each parent.
- Protocol: `Session.parent_session_id`, trigger `delegate`, the runner messages.
- Server: migration (`parent_session_id`, trigger value), `create_delegate` handling, the list filter and `GET /sessions/{s}/delegates`, archive of a parent archives its delegates.
- Client core: keep delegates out of the top-level session lists, and a call for the delegates of a session.
- UI fixture: delegates for one fake session (a prompt with the word `delegate` makes a fake delegate tool call and a child session).
- Docs: `docs/design.md` sections 5, 9 and 14, and the protocol README.

## Acceptance criteria

- Runner tests with a fake pi: the HTTP API, the token check, the result after the run ends, abort, the limit of 4.
- Server tests: `create_delegate` creates a row with the right fields, rejects a delegate parent and an archived parent, the list filter, cascade archive.
- A test of the extension logic if it is practical without a real pi (for example a small Node script test), else a manual check in the runner image with a real model (the local stack has the `strata` provider). Record the result in the log.
- Root and `ui/` pass fmt, clippy and tests. The runner image builds.

## Log
