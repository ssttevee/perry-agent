# WI-012: Runner daemon and runner protocol

- Status: in-progress
- Wave: 2
- Depends on: WI-002, WI-003, WI-004, WI-005
- Path: `crates/perry-runner` (binary), `crates/perry-server` (module `runner_client`)
- Branch: ssttevee/runner-daemon-protocol

## Goal

Make `perry-runner` a daemon that the server controls over WebSocket (design sections 8, 9, 14).

## Scope

- Runner: WebSocket server on port 7070, token check, handlers for each `ServerToRunner` message with `perry-runner` backend, `perry-git` and `perry-layers`.
- Server: a `RunnerClient` implementation that connects to a runner URL, reconnects, and correlates request IDs.
- Session file paths and pi session IDs are reported back to the server for the `sessions` index.

## Notes from earlier items

- WI-004: do not log a clone URL that contains a token. Git error text can contain the URL.
- WI-004: `remove_worktree` can fail after the worktree is already removed. A second call is safe. Handle this case.
- WI-007: remove `PERRY_RUNNER_STUB=1` from `docker/runner/Dockerfile` when the daemon works, and check that the smoke test still passes.
- WI-002: use the runner messages in `perry-protocol` (`ack`, `session_started`, `rpc_result`, `resync_result`, `replay_of`, git op shapes).
- WI-003: when a session is busy, send prompts with `streamingBehavior` (`followUp` or `steer`). Pi rejects a plain prompt during a stream.
- WI-003: map the synthetic `perry_session_stopped` event to a `session_state` message.
- WI-003: check the pi command line flags in `PiBackend` against `pi --help` of pi 1.7.0 (the pinned version).
- WI-003: a session that never sends `agent_settled` never stops for idle. Add a hard idle limit based on the last event time.

## Acceptance criteria

- An integration test starts the runner in-process with the fake pi, connects the server client, and runs: write layers, clone a local repo, start a worktree session, prompt, stream events, resync, UI request, archive.

## Log

## Follow-ups
