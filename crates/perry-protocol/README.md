# perry-protocol

Shared serde types for Perry. The crate has no I/O and no async runtime. It compiles for `wasm32-unknown-unknown`.

Modules:

- `ids`: ID newtypes and `Topic`.
- `model`: enums and entity types (design section 5).
- `rest`: REST request and response bodies (design section 14).
- `client_ws`: `ClientMsg` and `ServerMsg` for `GET /api/v1/ws`.
- `runner`: `ServerToRunner` and `RunnerToServer` for the runner WebSocket.
- `executor`: messages of the executor WebSocket (`GET /executor/connect`), and the types that the REST API and the runner protocol share for executors (design-v6). The module docs describe the full flows.
- `terminal`: limits and base64 helpers for terminal messages.
- `patch`: helper for `PATCH` bodies.

Constants: `PROTOCOL_VERSION` and `RUNNER_PROTOCOL_VERSION` (both `6`).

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

A topic is a string: `workspace:<id>`, `session:<id>` or `terminal:<id>`.

## Client WebSocket

Client to server:

```json
{"type": "subscribe", "topics": ["workspace:018f6b2e-7c3a-7b1e-8a4d-3f2e1d0c9b8a"]}
{"type": "unsubscribe", "topics": ["session:018f6b2e-7c3c-7000-8000-000000000002"]}
{"type": "resync", "session_id": "018f6b2e-7c3c-7000-8000-000000000002", "last_seq": 41, "epoch": "k3j9x"}
{"type": "ping"}
{"type": "terminal_input", "terminal_id": "018f6b2e-7c3c-7000-8000-0000000000a1", "data": "bHMK"}
{"type": "terminal_resize", "terminal_id": "018f6b2e-7c3c-7000-8000-0000000000a1", "cols": 80, "rows": 24}
```

Server to client:

```json
{"type": "session_event", "session_id": "…", "epoch": "k3j9x", "seq": 7, "event": {"type": "message_update"}}
{"type": "session_updated", "session": {"id": "…", "status": "running"}}
{"type": "workspace_updated", "workspace": {"id": "…"}}
{"type": "ui_request", "session_id": "…", "request": {"type": "extension_ui_request", "id": "r1", "method": "confirm"}}
{"type": "ui_resolved", "session_id": "…", "request_id": "r1"}
{"type": "schedule_run", "run": {"id": "…"}}
{"type": "session_marks", "marks": {"session_id": "…", "settled_rev": 3, "seen_rev": 3}}
{"type": "resync_result", "session_id": "…", "status": "replayed", "last_seq": 90, "epoch": "k3j9x"}
{"type": "gap", "session_id": "…"}
{"type": "error", "code": "forbidden", "message": "no access"}
{"type": "pong"}
{"type": "terminal_replay", "terminal_id": "018f6b2e-7c3c-7000-8000-0000000000a1", "seq": 0, "data": "aGkK"}
{"type": "terminal_output", "terminal_id": "018f6b2e-7c3c-7000-8000-0000000000a1", "seq": 3, "data": "aGkK"}
{"type": "terminal_gap", "terminal_id": "018f6b2e-7c3c-7000-8000-0000000000a1"}
{"type": "terminal_exited", "terminal_id": "018f6b2e-7c3c-7000-8000-0000000000a1", "code": null, "reason": "runner_restarted"}
```

(`session`, `workspace` and `run` show only some fields here. See `model.rs`.)

### Session marks

`SessionMarks` is the settle and seen state of one session for one user: `settled_rev`, `settled_at`, `unsettled_at` and `seen_rev` (missing means "no value"). The server sends `session_marks` only to the connections of the user that owns the marks, after `PUT /sessions/{s}/marks` (`PutSessionMarks {settled?, seen?}`). A client loads the marks with `GET /workspaces/{ws}/session-marks`.

`Session` has three fields for the rules of the mailbox: `activity_rev` (a counter, 0 when missing), `last_prompt_at` and `last_run_ended_at`. The server adds 1 to `activity_rev` for a recorded prompt, `agent_end`, the start of a UI request and the change to `error`. Nothing else changes it. See `docs/design-v2.md` section 4.4 for the rules.

### Session order (`rev`)

`Session.rev` is a counter that the server raises at each change of the session row (migration `0006`). A client keeps the `Session` with the highest `rev`, whether it comes from an HTTP answer, a `session_updated` event, a list or the cache. A lower `rev` is dropped. An equal `rev` is the same state (an older server sends no `rev`, it counts as 0), so the last value wins. `SessionMarks.version` follows the same rule for the marks of one user: the server raises it in the same transaction as the write.

### Pi queue

`EntriesQuery.before` and `EntriesResponse.paged` / `next_before` (WI-136) page the history: with `paged=true` and without `since`, the server returns the newest page of about 4 MiB, and `before` (the `next_before` of the last page) asks for the next older page. `paged` missing means that the answer has all entries (an older server or runner).

`EntriesResponse.queue` is `{steering: [string], follow_up: [string]}`: the complete pi queue at `last_seq`. The runner keeps the last `queue_update` of the session under the lock of its event buffer, and returns it with `get_entries` (`RpcResult.queue`). The event stays in the event stream, so a resync replays it. A missing `queue` means "unknown" (an older server or runner), not "empty". The queue is empty after the pi process stops. The client shows the queue after a reload and later `queue_update` events replace it.

### Restore of an archived worktree session

`PATCH /sessions/{s}` with `{"archived": false}` returns the session and `restored_from` when the call made the worktree again: `branch` (the branch still existed), `base_commit` (the branch was made again at `worktrees.base_commit`), `base_tip` (no usable start commit: the branch was made at the tip of the base branch; the UI shows a note) or `existing` (the worktree was already there). Errors: `409 worktree_path_exists`, `409 base_missing`, and the usual runner codes. The runner git operation is `worktree_restore {repo_path, worktree_path, branch, base_branch, base_commit?}`; its result is `worktree_restore {restored_from}`. `worktree_add` returns `base_commit`.

### Chats

A side chat is a child session of a session (design-v3 section 5). `POST /sessions/{s}/side-chats` takes `CreateSideChatRequest` `{prompt?, client_request_id?}` and answers `CreateSessionResponse` with the rules of the chat create (`UseSessions` right, `201`, or `200` for a repeated `client_request_id` that never sends the prompt again, and `prompt_error`). A `client_request_id` of another session or kind gives `409`. The parent must not be archived and must not be a child (`409`). The new session has `trigger` `side_chat`, `parent_session_id`, and the project, `cwd`, model and workspace of the parent. `GET /sessions/{s}/children?archived=` lists the delegates and side chats of a session, newest first (`View` right). `GET /sessions/{s}/delegates` lists the delegates only. `Session.child_count` is the number of children that are not archived (0 when missing). The server raises `rev` of the parent and sends `session_updated` for it at each change of the count. A child cannot be restored while its parent is archived (`409`). Migration `0008` adds the trigger value and `child_count`.

Thread links (WI-072, design-v5 section 7.1): `PromptRequest.links` and `CreateSessionRequest.links` (also in the chat request) list `SessionId`s of the same workspace. The server checks that each target exists, is in the same workspace and that the user can view it (an archived target is fine): `404` for a thread that the user cannot see, `400` for another workspace, itself, more than 20 links, or a steer or follow-up. `Session.links` is `[SessionLink {id, title?, kind, archived}]` (not sent when empty). Migration `0014` adds `session_links`. The merge back routes and `Session.pending_merge` are gone (WI-072); the table `session_merges` and old `perry-merge-back` messages stay.

A chat is a session without a project: `Session.project_id` is `null` (it is `Option<ProjectId>`; a value without the field is a chat too), `worktree` is `null`, and `cwd` is `/ws/chats/<slug>`. `POST /workspaces/{ws}/sessions` makes one. The body is `CreateChatRequest` `{title?, model?, prompt?, thinking?, client_request_id?}` and the answer is `CreateSessionResponse`, with the rules of the project create: `UseSessions` right, `201` (or `200` for a repeated `client_request_id`, which never sends the prompt again), and `prompt_error` when a step after the start failed. A `client_request_id` of a project session gives `409` on this endpoint, and the other way round. The runner request is `chat_dir {id, op}` with `op` `{"op": "create", "slug"}` or `{"op": "remove", "slug"}`. The answer is `ack`. Both operations are idempotent. A slug has 1 to 64 characters of `a-z`, `0-9` and `-` and does not start with `-`; the runner answers `invalid_slug` for any other value, so a path never comes from the server. The runner makes `/ws/chats/` when it is missing. Migration `0007` makes `sessions.project_id` nullable.

### Worktree status

`GET /sessions/{s}/worktree-status` (View right) returns `{"status": {"branch", "ahead", "behind", "changed_files"}}`, or `{"status": null}` when the session has no worktree or its worktree was removed. `409 status_unavailable` means that git failed (for example the base branch is gone).

### Terminals

A terminal is a shell on a PTY in the runner (`docs/design-v2.md` section 8.3). The `Edit` right makes, closes, types in and resizes a terminal. The `View` right lists and watches it.

- `POST /sessions/{s}/terminals` takes `{cols, rows}` (2 to 500 columns, 1 to 200 rows) and returns a `Terminal {id, session_id, title, created_by, created_at, exited}`. `GET /sessions/{s}/terminals` returns the open terminals. `DELETE /terminals/{t}` closes one and returns it with `exited: true`.
- `POST /projects/{p}/sessions` takes `CreateSessionRequest {mode, base_branch?, title?, model?, prompt?, thinking?, client_request_id?}` and returns `CreateSessionResponse`: the session fields and `prompt_error?`. With a `client_request_id` (unique for each user) the call is idempotent. A repeat returns the same session with status 200 and does not send the prompt again. `prompt_error` means the session exists but the start, the thinking level or the first prompt failed.
- `data` is base64 text (standard alphabet, with padding). `seq` is the byte offset of the first byte of `data`. The first byte of a terminal has offset 0.
- A `subscribe` to `terminal:<id>` gives one `terminal_replay` (the kept output, at most 512 KiB, from `seq`) and then live `terminal_output` messages. The `seq` of the first output is the end of the replay. When the runner dropped old output, the replay starts after the next `\n`.
- The client resets its terminal when it gets a replay. A `terminal_output` with a `seq` that is not the next expected offset means lost output: the client sends `unsubscribe` and `subscribe`.
- The server sends `terminal_gap` when it dropped output for the connection (the queue was full, or the runner link lost output). It sends no more output of the terminal to that connection until the client subscribes again.
- `terminal_exited` is the last message. `reason` is `exited` (`code` has the exit status), `closed`, `session_archived`, `timeout` (24 hours without a watcher) or `runner_restarted`.
- Errors: `forbidden` (no `Edit` right), `not_found` (unknown terminal, or no `View` right), `invalid_request` (bad size or data).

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
{"type": "hello", "token": "secret", "protocol": 6}
{"type": "start_session", "id": 1, "session_id": "…", "cwd": "/ws/projects/app", "pi_session_file": "/ws/sessions/a.jsonl", "model": "m", "env": {"KEY": "v"}}
{"type": "stop_session", "id": 3, "session_id": "…"}
{"type": "rpc", "id": 4, "session_id": "…", "command": {"type": "prompt", "message": "hi"}}
{"type": "ui_response", "id": 5, "session_id": "…", "request_id": "r1", "response": {"confirmed": true}}
{"type": "resync", "id": 6, "session_id": "…", "since_seq": 12, "epoch": "k3j9x"}
{"type": "remove_session", "id": 11, "session_id": "…"}
{"type": "git", "id": 7, "op": {"op": "worktree_add", "repo_path": "/ws/projects/app", "worktree_path": "/ws/worktrees/app/fix", "branch": "perry/fix", "base_branch": "main"}}
{"type": "git", "id": 13, "op": {"op": "worktree_restore", "repo_path": "/ws/projects/app", "worktree_path": "/ws/worktrees/app/fix", "branch": "perry/fix", "base_branch": "main", "base_commit": "0123abc"}}
{"type": "git", "id": 14, "op": {"op": "checkout", "repo_path": "/ws/projects/app", "branch": "release"}}
{"type": "fs", "id": 12, "cwd": "/ws/projects/app", "op": {"op": "list", "path": "src"}}
{"type": "write_layers", "id": 8, "files": [{"scope": "global", "path": "AGENTS.md", "content": "# hi"}, {"scope": "workspace", "path": "old.md", "content": null}]}
{"type": "models", "id": 13, "cwd": "/ws/projects/app"}
{"type": "sync_config", "id": 10, "layers": [{"scope": "global", "path": "AGENTS.md", "content": "# hi"}], "secrets": {"provider_keys": {"anthropic": "k"}, "git_credentials": [{"host": "github.com", "username": "x-access-token", "password": "t"}]}}
{"type": "ping", "id": 9}
{"type": "terminal_open", "id": 12, "terminal_id": "018f6b2e-7c3c-7000-8000-0000000000a1", "session_id": "…", "cwd": "/ws/projects/app", "cols": 80, "rows": 24, "title": "Terminal 1", "created_by": "…", "created_at": "2026-11-29T10:00:00.000Z"}
{"type": "terminal_list", "id": 15}
{"type": "terminal_input", "terminal_id": "018f6b2e-7c3c-7000-8000-0000000000a1", "data": "bHMK"}
{"type": "terminal_resize", "terminal_id": "018f6b2e-7c3c-7000-8000-0000000000a1", "cols": 100, "rows": 30}
{"type": "terminal_close", "id": 13, "terminal_id": "018f6b2e-7c3c-7000-8000-0000000000a1"}
{"type": "terminal_subscribe", "id": 14, "terminal_id": "018f6b2e-7c3c-7000-8000-0000000000a1"}
{"type": "terminal_unsubscribe", "id": 15, "terminal_id": "018f6b2e-7c3c-7000-8000-0000000000a1"}
{"type": "response", "rid": "r-1", "result": {"type": "delegate_created", "session_id": "…"}}
```

`terminal_input` and `terminal_resize` have no response. The runner ignores a size outside the limits and input for an unknown terminal.

`terminal_subscribe` returns `terminal_replay`. The first one of a connection also starts the live `terminal_output` messages. A later one gives a new replay, and the live messages go on without a break. The receiver skips the live bytes that are before the end of the replay, by their offsets. After each replay the runner sends `SIGWINCH` to the foreground process group of the shell. When the connection ends, the runner removes its watches. A terminal ends on `terminal_close`, when the shell exits, on `remove_session` of its session, and after 24 hours without a watcher. The runner then sends `terminal_exited` to the connections that watch it.

`start_session` has an optional `delegate` flag (default `false`). The runner sets `PERRY_DELEGATE_DEPTH=1` for a delegate session, so the delegate has no `delegate` tool. The server sets the flag for a side chat too.

`start_session` has an optional `fork_from` (default none): the pi session file of the parent of a side chat. The runner uses the Perry `session_id` as the pi session id and starts `pi --fork <fork_from> --session-id <session_id>`, never with `--session`. It looks first for one file `<timestamp>_<session_id>.jsonl` in the session directory. If it finds one, it resumes it with `--session` (a retry after a partial failure never forks twice). If `fork_from` does not exist, it starts a new session with `--session-id` only. `fork_from` is ignored when `pi_session_file` is set, and it must be in the session directory (else `invalid_input`). `session_started` reports the new `pi_session_file`.

`start_session` has an optional `side_chat_of {parent_session_id, parent_pi_session_file?, fork_entry_id?}` (WI-063): it is set for each start of a side chat. The runner binds the pi process to that parent (`PERRY_SESSION_KIND`, `PERRY_PARENT_SESSION_ID`). `session_started` has an optional `fork_entry_id`: the last entry of the forked file that came from the parent. The runner reports it when the start had no stored value. `Session.fork_entry_id` (not sent when missing) holds it for a side chat. Migration `0010` adds the column.

The runner request `fork_session {session_id, cwd, parent_pi_session_file, entry_id, model?, env?}` (WI-064) makes a new pi session from a user message. The answer is `session_forked {session_id, pi_session_id, pi_session_file, epoch?, last_seq?, text}`. The error codes are `fork_cancelled`, `invalid_input`, `not_found` and `unsupported` (an old runner). The git op `worktree_fork {repo_path, worktree_path, branch, from_worktree_path}` makes a worktree at the commit of HEAD in another worktree; its result is `worktree_add`. `Session.forked_from` (not sent when missing) is the session that a session was forked from (migration `0012`). REST: `POST /sessions/{s}/fork {entry_id}` → `ForkSessionResponse` (`Session` fields plus `text`).

A `prompt` command in `rpc` can have the key `perry_thread_links` (`THREAD_LINKS_COMMAND_KEY`, value `ThreadLinksContext {delivery_id, links: [ThreadInfo]}`, WI-072). The runner removes the key before it sends the command to pi and keeps the context until the prompt ends. The extension makes the custom message `perry-thread-links` (`THREAD_LINKS_CUSTOM_TYPE`) with `details.delivery_id` and `details.links` from it. The `message_end` event of that message is the delivered mark. The runner asks `RunnerRequest::ReadableThreads {session_id}` at each call of `read_thread`; the answer `RunnerResponse::ReadableThreads {threads}` lists `ThreadInfo` with `relation` (`parent`, `ancestor`, `child`, `linked`, `linked_parent`) and `session_file`.

`remove_session` stops the pi process of a session and drops its buffer. A session that the runner does not know is not an error: the runner answers `ack`. A later `start_session` for the same ID makes a new epoch.

`models` starts a short, separate `pi --mode rpc --no-session` in `cwd`. It reads the models, and the thinking levels of each reasoning model. A model without reasoning has `["off"]`. The runner keeps the answer for 60 s for each `cwd`, and a `sync_config` drops it. A failure gives an `error` message. The server answers `GET /workspaces/{ws}/models` with `{items: [ModelInfo], default?: {provider, id, thinking?}}` (`View` right, 502 for a pi failure).

`sync_config` replaces both layers and the secrets. `layers` is the full state (the runner removes the files that it does not list). The runner owns `auth.json` entries only for the providers in `provider_keys`. It keeps other entries, for example OAuth logins. It writes `git_credentials` to a private file for the git credential store. A `write_layers` message changes only the listed files and keeps the secrets as they are.

Runner to server:

```json
{"type": "hello_ack", "runner_version": "0.1.0", "protocol": 6, "boot_id": "18c3f-1a2b"}
{"type": "session_started", "id": 1, "session_id": "…", "pi_session_id": "pi-1", "pi_session_file": "/ws/sessions/a.jsonl", "epoch": "k3j9x", "last_seq": 0}
{"type": "ack", "id": 3}
{"type": "rpc_result", "id": 4, "session_id": "…", "response": {"type": "response", "success": true}, "epoch": "k3j9x", "last_seq": 9}
{"type": "session_event", "session_id": "…", "epoch": "k3j9x", "seq": 3, "event": {"type": "agent_end"}}
{"type": "session_event", "session_id": "…", "epoch": "k3j9x", "seq": 4, "event": {"type": "agent_start"}, "replay_of": 6}
{"type": "session_state", "session_id": "…", "status": "running", "process_alive": true, "last_seq": 3, "epoch": "k3j9x"}
{"type": "ui_request", "session_id": "…", "request": {"id": "r1"}}
{"type": "resync_result", "id": 6, "session_id": "…", "status": "replayed", "last_seq": 20, "epoch": "k3j9x"}
{"type": "git_result", "id": 7, "result": {"op": "status", "status": {"branch": "perry/fix", "ahead": 2, "behind": 0, "changed_files": 1}}}
{"type": "models_result", "id": 13, "models": [{"provider": "strata", "id": "iq3_s", "name": "IQ3 S", "reasoning": true, "thinking_levels": ["off", "high"]}]}
{"type": "git_result", "id": 14, "result": {"op": "checkout", "commit": "0123abc"}}
{"type": "git_result", "id": 13, "result": {"op": "worktree_restore", "restored_from": "base_tip"}}
{"type": "rpc_result", "id": 14, "session_id": "…", "response": {"type": "response", "success": true}, "epoch": "k3j9x", "last_seq": 9, "queue": {"steering": [], "follow_up": ["next"]}}
{"type": "fs_result", "id": 12, "result": {"op": "list", "truncated": false, "items": [{"name": "main.rs", "kind": "file", "size": 10}]}}
{"type": "error", "id": 2, "code": "spawn_failed", "message": "no pi"}
{"type": "pong", "id": 9}
{"type": "terminal_replay", "id": 14, "terminal_id": "018f6b2e-7c3c-7000-8000-0000000000a1", "offset": 0, "data": "aGkK"}
{"type": "terminal_output", "terminal_id": "018f6b2e-7c3c-7000-8000-0000000000a1", "offset": 3, "data": "aGkK"}
{"type": "terminal_exited", "terminal_id": "018f6b2e-7c3c-7000-8000-0000000000a1", "code": 0, "reason": "exited"}
{"type": "request", "rid": "r-1", "body": {"type": "create_delegate", "delegate_key": "<parent>/<toolCallId>", "parent_session_id": "…", "task": "do it", "title": "T", "model": "m"}}
```

`boot_id` names the runner process. It stays the same while the process runs. A new value after a reconnect means a restart: the terminals are gone.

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
| `chat_dir` | `ack` |
| `fs` | `fs_result` |
| `models` | `models_result` |
| `list_provider_models` | `list_provider_models_result` (`model_ids`; error code `provider_models_failed`; an old runner answers `unsupported`) |
| `set_ssh_keys`, `set_session_ssh_keys` | `ack` (WI-164: the keys of the workspace agent, and the user keys of a private session; an old runner answers `unsupported`) |
| `ping` | `pong` |
| `terminal_open`, `terminal_close`, `terminal_unsubscribe` | `ack` |
| `terminal_subscribe` | `terminal_replay` (error code `unknown_terminal`) |
| `terminal_list` | `terminal_list_result` (the open terminals with title, creator and time; the runner forgets an ended terminal) |
| `terminal_input`, `terminal_resize` | none |
| any | `error` with the same `id` |

## Executors (protocol 6)

An executor (`perry-executor`) is a machine that runs commands for sessions. Read the module docs of `perry_protocol::executor` (handshake, execs, terminals, lost connections) and of `perry_protocol::runner` (targets, `run_on` and the sync for terminals).

- Executor messages: `ServerToExecutor` and `ExecutorToServer`, one JSON text frame with a `type` field. Binary data is base64.
- Runner additions: `RunnerRequest::{ListExecutors, ExecStart}`, `RunnerResponse::{Executors, ExecAccepted}`, `RunnerToServer::{ExecBundleChunk, ExecCancel}`, `ServerToRunner::{ExecutorSync, ExecFailed, ExecOutput, ExecExit, ExecResultChunk}`.
- REST: `ExecutorInfo`, `CreateEnrollmentRequest`, `Enrollment`, `EnrollExecutorRequest`, `EnrollExecutorResponse`, `UpdateExecutorRequest`, and `executor` in `CreateTerminalRequest`.
- Client event: `executor_status`.
- Signing: `executor::signing_payload(nonce, executor_id)` gives the bytes that the executor signs with ed25519.

```json
{"type": "exec_start", "id": 7, "workspace_id": "...", "session_id": "...", "bundle_chunks": 1,
 "snapshot": "abc123", "command": "cargo test", "timeout_s": 600, "sync_back": true}
{"type": "exec_exit", "id": 7, "code": 0, "duration_ms": 1500, "snapshot_applied": true}
```

## Files

The Files API shows the files of the `cwd` of a session (design-v2 section 8.2). All four endpoints need the `View` right. The session does not need to run: the server sends the stored `cwd` to the runner in an `fs` message.

| Endpoint | `fs` op | Answer |
|---|---|---|
| `GET /sessions/{s}/files?path=<dir>` | `list` | `{items: [{name, kind: file\|dir\|symlink, size}], truncated}` |
| `GET /sessions/{s}/files/content?path=<file>` | `read` | `{path, size, binary, too_large, text?}` |
| `GET /sessions/{s}/changes` | `changes` | `{items: [{path, status, old_path?, additions?, deletions?, binary}]}` |
| `GET /sessions/{s}/changes/diff?path=<file>` | `diff` | `{path, diff, truncated}` |

Rules:

- A path is relative to the `cwd`. A missing `path` for `list` means the `cwd`.
- The runner rejects an absolute path, a `..` component and a `.git` component. It resolves the path with all symlinks and rejects it when the result is not under the canonical `cwd`. A `diff` does not resolve the last component, so it works for a deleted file. A list hides `.git`.
- Limits: a list has at most 5000 entries (`truncated: true` above that). A file has at most 1 MiB (`too_large: true`, no `text`). A diff has at most 1 MiB (`truncated: true`). A file that is not valid UTF-8, or has a NUL byte in its first 8000 bytes, is `binary: true` and has no `text`.
- `status` is `added`, `modified`, `deleted`, `renamed` or `untracked`. Staged and unstaged changes are combined. A renamed file has `old_path`. A binary file has `binary: true` and no counts. With an unborn `HEAD` the runner compares with the empty tree.
- Errors: `400 invalid_path` (a bad path, not a directory, not a file), `404 not_found`, `409 not_a_repository`, `502 runner_error`, `503 runner_unavailable`, `504 runner_timeout`. A user without access to the workspace gets `404 not_found`.

## REST examples

`POST /api/v1/projects/{p}/sessions`:

```json
{"mode": "worktree", "base_branch": "main", "title": "Fix bug", "prompt": "Fix the failing test"}
```

`POST /api/v1/workspaces/{ws}/sessions` (a chat):

```json
{"title": "Notes", "prompt": "Help me with a plan", "client_request_id": "0190a2f4-7d1e-7c3b-9a52-1e2f3a4b5c6d"}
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
{"service": "perry", "version": "0.1.0", "protocol": 6}
```

`GET /api/v1/sessions/{s}/entries`:

```json
{"entries": [{"id": "e1"}], "cursor": "e1", "epoch": "k3j9x", "last_seq": 12}
```

`POST /api/v1/projects/{p}/sessions` and `POST /api/v1/workspaces/{ws}/sessions` return the new `Session` object (status 201).

List endpoints return `{"items": [...]}`.

### Conditional writes (`revision`)

`ConfigFile.revision` and `Schedule.revision` count the writes of one config file and the edits of one schedule. A missing value (an older server) is 0. A new object starts at 1.

- `PUT .../config/files/{path}` and `PATCH /schedules/{id}` accept `If-Match: <revision>`. The value is a decimal integer (quotes are allowed). A value that is not a number gives 400. A revision that is not the current one gives `412` with the error code `precondition_failed`, and the server changes nothing.
- `PUT .../config/files/{path}` also accepts `If-None-Match: *`: create the file only if it does not exist. A client must not send both headers.
- A request with no header is unconditional (older clients keep working).
- `Schedule.revision` counts edits through the API only. Commits of the scheduler do not change it.

### User lookup

`GET /users?query=<text>` returns `{"items": [User]}`: the users whose display name or email contains the text (no case). It gives at most 20 users. An empty query gives an empty list. Instance admins and owners of a workspace can use it. Other users get 403.
