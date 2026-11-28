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

## Acceptance criteria

- An integration test starts the runner in-process with the fake pi, connects the server client, and runs: write layers, clone a local repo, start a worktree session, prompt, stream events, resync, UI request, archive.

## Log

## Follow-ups
