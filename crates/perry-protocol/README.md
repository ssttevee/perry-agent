# perry-protocol

Shared serde types for Perry. The crate has no I/O and no async runtime. It compiles for `wasm32-unknown-unknown`.

Modules:

- `ids`: ID newtypes and `Topic`.
- `model`: enums and entity types (design section 5).
- `rest`: REST request and response bodies (design section 14).
- `client_ws`: `ClientMsg` and `ServerMsg` for `GET /api/v1/ws`.
- `runner`: `ServerToRunner` and `RunnerToServer` for the runner WebSocket.
- `patch`: helper for `PATCH` bodies.

Constants: `PROTOCOL_VERSION` and `RUNNER_PROTOCOL_VERSION` (both `1`).

Feature `generate`: adds `new()` to the ID types (UUID v7 from the system clock and a random source). Do not use it in wasm builds.

## Wire format rules

- All JSON field names use `snake_case`. Enum values use `snake_case` strings.
- IDs are UUID v7 strings, for example `"018f6b2e-7c3a-7b1e-8a4d-3f2e1d0c9b8a"`. A UUID of another version is an error.
- Times are UTC RFC 3339 strings.
- Optional fields in requests can be missing. `null` also means "no value".
- In `PATCH` bodies, a missing field means "no change". For the fields that support it (see `UpdateScheduleRequest`), `null` clears the value.
- Pi events, pi commands and extension UI requests are raw JSON. The server does not parse them.
- Every WebSocket message is one JSON text frame with a `type` field.
- Error responses of the REST API have the body `{"code": "...", "message": "..."}`.
- A response never has secret fields. Secret values and token hashes never leave the server.

## Topics

A topic is a string: `workspace:<id>` or `session:<id>`.

## Client WebSocket

Client to server:

```json
{"type": "subscribe", "topics": ["workspace:018f6b2e-7c3a-7b1e-8a4d-3f2e1d0c9b8a"]}
{"type": "unsubscribe", "topics": ["session:018f6b2e-7c3c-7000-8000-000000000002"]}
{"type": "resync", "session_id": "018f6b2e-7c3c-7000-8000-000000000002", "last_seq": 41, "epoch": "k3j9x"}
{"type": "ping"}
```

Server to client:

```json
{"type": "session_event", "session_id": "…", "epoch": "k3j9x", "seq": 7, "event": {"type": "message_update"}}
{"type": "session_updated", "session": {"id": "…", "status": "running"}}
{"type": "workspace_updated", "workspace": {"id": "…"}}
{"type": "ui_request", "session_id": "…", "request": {"type": "extension_ui_request", "id": "r1", "method": "confirm"}}
{"type": "ui_resolved", "session_id": "…", "request_id": "r1"}
{"type": "schedule_run", "run": {"id": "…"}}
{"type": "resync_result", "session_id": "…", "status": "replayed", "last_seq": 90, "epoch": "k3j9x"}
{"type": "gap", "session_id": "…"}
{"type": "error", "code": "forbidden", "message": "no access"}
{"type": "pong"}
```

(`session`, `workspace` and `run` show only some fields here. See `model.rs`.)

### Epoch

The event stream of a session has an `epoch`: an opaque string that the runner makes when it creates the session entry. A `seq` is only valid inside one epoch. After a runner restart, or after `remove_session` and a new `start_session`, the session has a new epoch and its `seq` starts at 1 again.

- `session_event`, `resync_result` and `EntriesResponse` carry the epoch. `resync` carries the epoch of the last event that the client applied.
- A client that sees a different epoch must reload the entries (`GET /sessions/{s}/entries`), take `epoch` and `last_seq` from the response, and then send `resync` with them.
- A `resync` without an epoch, or with an epoch that is not the current one, gets `"status": "gap"`. The server does not replay events with foreign numbers.
- The epoch is optional on the wire (`epoch` is missing from messages of an older peer). A missing epoch means "unknown". A client does not treat it as a change of epoch.
- The epoch is not the same as the runner connection generation. A new connection to a runner that keeps running keeps the epoch.

### Entries watermark

`GET /sessions/{s}/entries` returns `epoch` and `last_seq`. The server (through the runner) reads them just before it asks pi for the entries. So live events continue after `last_seq`. The entries can already contain some events after `last_seq`. A client must apply replayed events by message identity, so that it does not show a message twice.

### Gap message

The server sends `gap` when it dropped `session_event` messages for one connection: the connection queue was full, the runner lost events, or the server event pump lagged. The server sends no more `session_event` messages of that session to the connection until the client sends `resync`. The client then sends `resync` with its last `epoch` and `seq`.

### Pending UI requests

When a client subscribes to a session (`session:<id>`), the server sends `ui_request` for each request that still waits for an answer. A client keeps one request for each request `id`.

A `resync` has two outcomes. With `"status": "replayed"` the server sent all missed `session_event` messages before `resync_result`. With `"status": "gap"` the buffer is too old. The client reloads with `GET /sessions/{s}/entries` and then follows live events.

## Runner protocol

The server opens the WebSocket. The first message is `hello`. Each request has a numeric `id`. The response echoes it. `hello` and `hello_ack` are the handshake and have no `id`. The runner sends `session_event`, `session_state` and `ui_request` without an `id`. A replayed `session_event` has `replay_of`, the `id` of the `resync` request. A live event does not have it.

Server to runner:

```json
{"type": "hello", "token": "secret", "protocol": 1}
{"type": "start_session", "id": 1, "session_id": "…", "cwd": "/ws/projects/app", "pi_session_file": "/ws/sessions/a.jsonl", "model": "m", "env": {"KEY": "v"}}
{"type": "stop_session", "id": 3, "session_id": "…"}
{"type": "rpc", "id": 4, "session_id": "…", "command": {"type": "prompt", "message": "hi"}}
{"type": "ui_response", "id": 5, "session_id": "…", "request_id": "r1", "response": {"confirmed": true}}
{"type": "resync", "id": 6, "session_id": "…", "since_seq": 12, "epoch": "k3j9x"}
{"type": "remove_session", "id": 11, "session_id": "…"}
{"type": "git", "id": 7, "op": {"op": "worktree_add", "repo_path": "/ws/projects/app", "worktree_path": "/ws/worktrees/app/fix", "branch": "perry/fix", "base_branch": "main"}}
{"type": "write_layers", "id": 8, "files": [{"scope": "global", "path": "AGENTS.md", "content": "# hi"}, {"scope": "workspace", "path": "old.md", "content": null}]}
{"type": "sync_config", "id": 10, "layers": [{"scope": "global", "path": "AGENTS.md", "content": "# hi"}], "secrets": {"provider_keys": {"anthropic": "k"}, "git_credentials": [{"host": "github.com", "username": "x-access-token", "password": "t"}]}}
{"type": "ping", "id": 9}
{"type": "response", "rid": "r-1", "result": {"type": "delegate_created", "session_id": "…"}}
```

`start_session` has an optional `delegate` flag (default `false`). The runner sets `PERRY_DELEGATE_DEPTH=1` for a delegate session, so the delegate has no `delegate` tool.

`remove_session` stops the pi process of a session and drops its buffer. A session that the runner does not know is not an error: the runner answers `ack`. A later `start_session` for the same ID makes a new epoch.

`sync_config` replaces both layers and the secrets. `layers` is the full state (the runner removes the files that it does not list). The runner owns `auth.json` entries only for the providers in `provider_keys`. It keeps other entries, for example OAuth logins. It writes `git_credentials` to a private file for the git credential store. A `write_layers` message changes only the listed files and keeps the secrets as they are.

Runner to server:

```json
{"type": "hello_ack", "runner_version": "0.1.0", "protocol": 1}
{"type": "session_started", "id": 1, "session_id": "…", "pi_session_id": "pi-1", "pi_session_file": "/ws/sessions/a.jsonl", "epoch": "k3j9x", "last_seq": 0}
{"type": "ack", "id": 3}
{"type": "rpc_result", "id": 4, "session_id": "…", "response": {"type": "response", "success": true}, "epoch": "k3j9x", "last_seq": 9}
{"type": "session_event", "session_id": "…", "epoch": "k3j9x", "seq": 3, "event": {"type": "agent_end"}}
{"type": "session_event", "session_id": "…", "epoch": "k3j9x", "seq": 4, "event": {"type": "agent_start"}, "replay_of": 6}
{"type": "session_state", "session_id": "…", "status": "running", "process_alive": true, "last_seq": 3, "epoch": "k3j9x"}
{"type": "ui_request", "session_id": "…", "request": {"id": "r1"}}
{"type": "resync_result", "id": 6, "session_id": "…", "status": "replayed", "last_seq": 20, "epoch": "k3j9x"}
{"type": "git_result", "id": 7, "result": {"op": "status", "status": {"branch": "perry/fix", "ahead": 2, "behind": 0, "changed_files": 1}}}
{"type": "error", "id": 2, "code": "spawn_failed", "message": "no pi"}
{"type": "pong", "id": 9}
{"type": "request", "rid": "r-1", "body": {"type": "create_delegate", "delegate_key": "<parent>/<toolCallId>", "parent_session_id": "…", "task": "do it", "title": "T", "model": "m"}}
```

### Runner requests

The runner can ask the server for work. A runner request is `request` with a `rid` and a `body`. The server answers with `response` and the same `rid`. `rid` has the prefix `r-`, so it never clashes with the numeric `id` of a server request. The only body today is `create_delegate`. The result is `delegate_created {session_id}` or `error {code, message}`.

- The server handles each request in its own task. It never blocks the reader of the connection.
- The runner waits 30 s for the response. When the connection drops, all open runner requests fail with `disconnected`.
- `delegate_key` is unique. A second request with the same key returns the same session and does not start it again.

Response map:

| Request | Response |
|---|---|
| `start_session` | `session_started` |
| `stop_session`, `remove_session`, `ui_response`, `write_layers`, `sync_config` | `ack` |
| `rpc` | `rpc_result` (with the `epoch` and `last_seq` from before the command) |
| `resync` | replayed `session_event` messages, then `resync_result` |
| `git` | `git_result` |
| `ping` | `pong` |
| any | `error` with the same `id` |

## REST examples

`POST /api/v1/projects/{p}/sessions`:

```json
{"mode": "worktree", "base_branch": "main", "title": "Fix bug", "prompt": "Fix the failing test"}
```

`POST /api/v1/sessions/{s}/prompt`:

```json
{"text": "Continue", "behavior": "follow_up"}
```

`POST /api/v1/sessions/{s}/ui-response` (send one of `value`, `confirmed`, `cancelled`):

```json
{"request_id": "r1", "confirmed": true}
```

`POST /api/v1/workspaces/{ws}/schedules`:

```json
{"name": "Nightly tests", "cron": "0 3 * * *", "timezone": "Europe/Berlin", "prompt": "Run the tests",
 "worktree_mode": "fresh_worktree", "overlap": "skip", "catch_up": "run_once", "enabled": true}
```

`GET /api/v1/version`:

```json
{"service": "perry", "version": "0.1.0", "protocol": 1}
```

`GET /api/v1/sessions/{s}/entries`:

```json
{"entries": [{"id": "e1"}], "cursor": "e1", "epoch": "k3j9x", "last_seq": 12}
```

`POST /api/v1/projects/{p}/sessions` returns the new `Session` object (status 201).

List endpoints return `{"items": [...]}`.
