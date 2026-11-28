# WI-012: Runner daemon and runner protocol

- Status: done
- Wave: 2
- Depends on: WI-002, WI-003, WI-004, WI-005
- Path: `crates/perry-runner` (binary, module `daemon`, module `client` behind feature `client`)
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

### Done

- Daemon (`perry_runner::daemon`, `Daemon`, `DaemonConfig`). It listens on `PERRY_RUNNER_LISTEN` (default `0.0.0.0:7070`). `GET /healthz` returns plain HTTP 200 on the same port. The WebSocket handshake needs `hello` with the right token (constant-time compare) in 10 s. A wrong token or protocol closes the connection after an `error` message. A new valid connection replaces the old one. Pi processes and buffers stay alive.
- Handlers for all `ServerToRunner` messages. `start_session` for a session that the runner already knows resumes it (the new config is not used, the `seq` numbers continue). A `stop_session` keeps the session registered. There is no protocol message to remove a session (see follow-ups).
- `session_started` has `pi_session_id` and `pi_session_file` (from `get_state`; the supervisor now stores `sessionId`).
- `session_state`: derived from the event stream, in order (`busy`, `alive`), plus the live dialog list. `perry_session_stopped` with reason `exited` maps to status `error`. Reasons `idle` and `requested` map to `stopped`. A new connection gets the state and the pending dialog requests of each live session.
- Busy sessions: a plain `prompt` gets `streamingBehavior: followUp` when the session is busy. An explicit `steer` or `followUp` stays. If pi rejects a prompt and names `streamingBehavior` (a race), the runner sends it again as `followUp`.
- Git: `clone` (with branch), `init`, `worktree_add` (exact path and branch), `worktree_remove` (no force, so a dirty worktree is an error), `status`. Error text goes through `redact` (user info and query of URLs). The runner logs the kind of error and never the URL. A `remove_worktree` error after the directory is gone is retried once.
- Layers: `write_layers` reads both trees from `/ws/.config`, applies the changes (deletes first), reads `auth.json` back into the secrets and builds and applies the plan. So a layer update keeps the provider keys. No change in `perry-layers`.
- Hard idle limit (`SupervisorConfig::hard_idle_timeout`, default 2 h, `PERRY_HARD_IDLE_TIMEOUT_SECS`): stops a process with no event for that time, also when busy. It does not stop a process that waits for a dialog answer.
- Client (`perry_runner::client`, feature `client`): `RunnerClient::spawn` and `connect`, request methods (`start_session`, `stop_session`, `rpc`, `ui_response`, `resync`, `git`, `write_layers`, `ping`), `track_session`, `watch_state`, `shutdown`, and an event channel (`ClientEvent`). It reconnects with capped backoff and jitter, resyncs tracked sessions on each connect, drops duplicate events, resyncs after a jump in `seq`, and reports `Gap` and `SessionUnknown`. A request that a disconnect or timeout interrupts fails with `Disconnected` or `Timeout` (outcome unknown). The client never repeats a request.
- Binary: `perry-runner` runs the daemon. `perry-runner hello-probe` (needs `--features client`) does a handshake and a ping. Env names match WI-013: `PERRY_RUNNER_TOKEN`, `PERRY_RUNNER_LISTEN`, `PERRY_WORKSPACE_ID` (logs only). More: `PERRY_WS_ROOT`, `PERRY_PI_BIN`, `PERRY_IDLE_TIMEOUT_SECS`, `PERRY_HARD_IDLE_TIMEOUT_SECS`, `PERRY_BUFFER_CAPACITY`, `RUST_LOG`.
- Docker: removed `PERRY_RUNNER_STUB=1` from the image. The build uses `--features client`. The smoke test now starts the container with a token and checks `/healthz`, a WebSocket hello and ping (`hello-probe`), and that a wrong token fails. It checks again after `docker kill` and `docker start`.
- Pi flags: checked with `pi --help` of pi 1.7.0 in the image. `--mode rpc`, `--session-dir`, `--approve`, `--session` and `--model` exist. No change needed.

### Changes outside the daemon

- `perry-git` (additive): `Git::clone_branch`, `Git::current_branch`, `Git::add_worktree`. The runner needs an exact path and branch for a worktree and the default branch after a clone. Three tests added.
- `perry-runner` supervisor: `hard_idle_timeout`, `SessionStatus::pi_session_id`, `SessionStatus::crashed`. The struct `SupervisorConfig` has a new field, so the tests use `..Default::default()`.
- Fake pi: a plain `prompt` during a run now fails with pi's message (it names `streamingBehavior`), like the real pi.
- `Cargo.lock` changed (new dependencies: `tokio-tungstenite` 0.30, `futures-util`, `subtle`, `anyhow`, `tracing-subscriber`).

### Tests and checks

- `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings` and `cargo test -p perry-runner --all-features` pass (also `cargo test -p perry-runner` without the feature). The suite ran 8 times in a row without a failure.
- `tests/daemon.rs` (14 tests, in-process daemon with the fake pi and the real client): the acceptance flow (layers with deltas and key preservation, local clone, worktree add and status, session start, prompt, ordered events, resync, UI request, stop, worktree remove twice), auth failures, protocol mismatch, connection replacement, concurrent request correlation, errors, git error redaction, busy prompt, gap, reconnect without loss or duplicates, pending UI request after reconnect, resume after stop, `/healthz`, crashed state.
- `tests/client.rs` (7 tests, scripted server): in-flight failure and reconnect, dedup and jump recovery, gap result, resync of tracked sessions on connect, slow reader, control events on a full channel, state with a newer `seq`.
- Smoke test of the image (`docker/runner/smoke-test.sh`, stub flag removed) passes on Docker Desktop (macOS arm64). It includes the daemon checks before and after `docker kill` and `docker start`. Clean stop: exit code 0 in 3 s. Image size 1,614,216,320 bytes.

### Plan review (codex gpt-6.1-terra)

Taken: connection replacement, one writer queue, per-session worker queues, resync through `subscribe_since`, `auth.json` read-back, hard idle limit, client with outcome-unknown errors, `hello-probe`. Declined: a change in `perry-layers` for `auth.json` (the runner reads it back instead); an extra "archive" message (archive is a server workflow: stop, then `worktree_remove`).

### Code review (codex gpt-6.1-terra)

Six findings. All fixed in one commit. No second review (the fixes were moderate and have tests):

1. A full event channel could hide a `Gap`, a `UiRequest` or a state change. Fixed: control events go to a backlog (limit 4096) and the client sends them in order when there is room. Session events that do not fit are marked dirty and fetched again with a resync (retry every 100 ms).
2. A `gap` resync could lose an event between the gap result and the new subscription. Fixed: subscribe first, then read the newest `seq`.
3. Queued requests of a replaced connection could run after it. Fixed: a worker drops a queued request when its connection is stale, and a per-session lock orders the requests across connections.
4. Two handshakes at the same time could both keep the same generation number. Fixed: increment and read in one step.
5. A new connection reported a crashed session as `stopped`. Fixed: `SessionStatus::crashed`. Test added.
6. A lagged forwarder could lose the last events with no signal. Fixed: the forwarder sends a `session_state` with the newest `last_seq`, and the client resyncs when a state shows a newer `seq` than it has. Test added.

### Not done

- No live test with a real pi and an LLM key. The pi flags were only checked with `--help`.
- No test for the exact races in findings 2 to 4 (timing). The fixes are small and follow the review.
- amd64 image and a native Linux host are still untested (as in WI-007).
- No credentials for git. The runner passes its own process environment to `git` (for example `GIT_SSH_COMMAND`). The `start_session` env goes to pi only.

## Follow-ups

- Protocol: add a `remove_session` message (or a `forget` flag on `stop_session`). Now an archived session stays in the runner memory with its buffer until the runner restarts.
- Protocol: add `force` to the `worktree_remove` git op. Without it, archive of a dirty worktree fails with `git_failed`.
- Protocol: `session_started` should carry `last_seq`, so the client can set its tracked `seq` right when a session resumes. Now the client keeps the old value, and resets it only after `unknown_session`.
- Protocol: secrets for pi (`auth.json`) and for git have no runner message. The runner keeps the existing `auth.json`. WI-018 needs a message (or fields in `write_layers`) to send provider keys and git credentials.
- `perry-layers` rewrites `auth.json` from API-key entries only. A pi OAuth entry in `auth.json` would be lost at the next `write_layers`. Make the generator keep entries that it does not own.
- Server (WI-010, WI-013, WI-016): use `RunnerClient`. Call `track_session` for each live session at start (the server does not store `seq`, so use 0 and expect a `Gap`). Handle `ClientEvent::Gap` (reload entries), `SessionUnknown` (start the session again) and `Disconnected` (requests with unknown outcome). Use a stop timeout of 45 s or more for the container.
- Design section 14: add the runner env names, `GET /healthz` on the runner port, the `session_state` mapping (`exited` is `error`) and the connection replacement rule. Section 9.1: the hard idle limit.
- A token-aware `healthz` or a WebSocket check in the server health probe can replace the TCP check (optional).
- Add a live test (`PERRY_PI_BIN`, `#[ignore]`) that runs the daemon with a real pi and a generated agent dir (also the WI-005 follow-up).
