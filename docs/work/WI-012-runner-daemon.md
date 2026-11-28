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

### Scope change

The server-side client lives in `crates/perry-runner`, module `client`, behind the cargo feature `client`. It is not in `crates/perry-server`, because another agent changes that crate. WI-010 and WI-013 use `perry_runner::client::RunnerClient` from the server.

### Plan (codex gpt-6.1-terra plan review, adjusted)

- Daemon: `tokio-tungstenite` WebSocket server on `0.0.0.0:7070`. The first frame must be `hello` within 10 s. The token check is constant time (`subtle`). A new authenticated connection replaces the old one. Pi processes and event buffers stay alive when a connection ends.
- Each connection has one reader, one writer queue, one worker queue per session (requests of one session run in order) and one event forwarder per session. Git and layer requests run in their own tasks. `ping` is answered at once.
- Forwarder: it orders replay, `resync_result` and live events. A resync takes the replay and a new live receiver in one step (`subscribe_since`), so no event is lost or doubled. It also derives `session_state` from events.
- `write_layers`: the message has only changed files and no secrets. The runner reads both layer trees from `/ws/.config`, applies the changes in memory, reads the existing `auth.json` back into `Secrets`, and then builds and applies the plan. No change in `perry-layers` is needed.
- Hard idle limit: a new supervisor setting based on the time of the last event.
- Client: `RunnerClient` with request correlation, an event channel, auto resync after reconnect, dedup by `seq`, capped backoff with jitter, and an "outcome unknown" error for requests that a disconnect interrupts. It never retries a request on its own.
- Probe: `perry-runner hello-probe` (feature `client`) for the smoke test. The image builds with `--features client`.


## Follow-ups
