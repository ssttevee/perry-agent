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
{"type": "resync", "session_id": "018f6b2e-7c3c-7000-8000-000000000002", "last_seq": 41}
{"type": "ping"}
```

Server to client:

```json
{"type": "session_event", "session_id": "…", "seq": 7, "event": {"type": "message_update"}}
{"type": "session_updated", "session": {"id": "…", "status": "running"}}
{"type": "workspace_updated", "workspace": {"id": "…"}}
{"type": "ui_request", "session_id": "…", "request": {"type": "extension_ui_request", "id": "r1", "method": "confirm"}}
{"type": "ui_resolved", "session_id": "…", "request_id": "r1"}
{"type": "schedule_run", "run": {"id": "…"}}
{"type": "resync_result", "session_id": "…", "status": "replayed", "last_seq": 90}
{"type": "error", "code": "forbidden", "message": "no access"}
{"type": "pong"}
```

(`session`, `workspace` and `run` show only some fields here. See `model.rs`.)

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
{"type": "resync", "id": 6, "session_id": "…", "since_seq": 12}
{"type": "git", "id": 7, "op": {"op": "worktree_add", "repo_path": "/ws/projects/app", "worktree_path": "/ws/worktrees/app/fix", "branch": "perry/fix", "base_branch": "main"}}
{"type": "write_layers", "id": 8, "files": [{"scope": "global", "path": "AGENTS.md", "content": "# hi"}, {"scope": "workspace", "path": "old.md", "content": null}]}
{"type": "sync_config", "id": 10, "layers": [{"scope": "global", "path": "AGENTS.md", "content": "# hi"}], "secrets": {"provider_keys": {"anthropic": "k"}, "git_credentials": [{"host": "github.com", "username": "x-access-token", "password": "t"}]}}
{"type": "ping", "id": 9}
```

`sync_config` replaces both layers and the secrets. `layers` is the full state (the runner removes the files that it does not list). The runner owns `auth.json` entries only for the providers in `provider_keys`. It keeps other entries, for example OAuth logins. It writes `git_credentials` to a private file for the git credential store. A `write_layers` message changes only the listed files and keeps the secrets as they are.

Runner to server:

```json
{"type": "hello_ack", "runner_version": "0.1.0", "protocol": 1}
{"type": "session_started", "id": 1, "session_id": "…", "pi_session_id": "pi-1", "pi_session_file": "/ws/sessions/a.jsonl"}
{"type": "ack", "id": 3}
{"type": "rpc_result", "id": 4, "session_id": "…", "response": {"type": "response", "success": true}}
{"type": "session_event", "session_id": "…", "seq": 3, "event": {"type": "agent_end"}}
{"type": "session_event", "session_id": "…", "seq": 4, "event": {"type": "agent_start"}, "replay_of": 6}
{"type": "session_state", "session_id": "…", "status": "running", "process_alive": true, "last_seq": 3}
{"type": "ui_request", "session_id": "…", "request": {"id": "r1"}}
{"type": "resync_result", "id": 6, "session_id": "…", "status": "replayed", "last_seq": 20}
{"type": "git_result", "id": 7, "result": {"op": "status", "status": {"branch": "perry/fix", "ahead": 2, "behind": 0, "changed_files": 1}}}
{"type": "error", "id": 2, "code": "spawn_failed", "message": "no pi"}
{"type": "pong", "id": 9}
```

Response map:

| Request | Response |
|---|---|
| `start_session` | `session_started` |
| `stop_session`, `ui_response`, `write_layers`, `sync_config` | `ack` |
| `rpc` | `rpc_result` |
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

List endpoints return `{"items": [...]}`.
