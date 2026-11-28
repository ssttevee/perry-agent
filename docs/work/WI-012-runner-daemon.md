# WI-012: Runner daemon and runner protocol

- Status: todo
- Wave: 2
- Depends on: WI-002, WI-003, WI-004, WI-005
- Path: `crates/perry-runner` (binary), `crates/perry-server` (module `runner_client`)
- Branch: –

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

## Acceptance criteria

- An integration test starts the runner in-process with the fake pi, connects the server client, and runs: write layers, clone a local repo, start a worktree session, prompt, stream events, resync, UI request, archive.

## Log

## Follow-ups
