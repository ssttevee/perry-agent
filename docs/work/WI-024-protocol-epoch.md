# WI-024: Session epoch and protocol gaps

- Status: in-progress
- Wave: 4
- Depends on: WI-023
- Path: `crates/perry-protocol`, `crates/perry-runner`, `crates/perry-server`, `crates/perry-client-core`
- Branch: ssttevee/session-epoch-protocol-gaps

## Goal

Make the event stream correct across runner restarts and fill the small protocol gaps from wave 2 and wave 3.

## Scope

- Runner epoch: the runner gives each session event stream an `epoch` (for example a random ID or a start counter for each runner process and session). `session_event`, `resync` and `resync_result` carry it on the runner protocol and the client WebSocket. A client that sees a new epoch reloads the entries and restarts its `seq` tracking. Remove the client-side "runner restart" guess from WI-014.
- `last_seq` on `session_started` and on `EntriesResponse`, so that a client knows where live events continue after a reload (WI-014 follow-up).
- `remove_session` runner message. The server sends it when a session is archived or deleted.
- A `gap` message to WebSocket subscribers when the server drops events for a slow or lagged subscriber.
- Resend pending UI requests to a client after it reconnects or subscribes.

## Notes from earlier items

- WI-022 changes `crates/perry-client-core` in parallel (settings REST calls). Keep client core changes in the connection actor, the session view model and resync code, and keep them small, so the merge stays easy.
- WI-023: `perry_runner::client::RunnerClient::generation()` counts connections. The pool gates work on the push of the current connection. A runner epoch is a different thing: it changes when the runner process (and so the event `seq`) starts again.

## Acceptance criteria

- Tests: a runner restart during a live session gives a new epoch, and the client reloads and shows the new events; an archived session is removed from the runner; a lagged subscriber gets a `gap` and resyncs; a reconnecting client gets the open UI request.
- The protocol README documents each change.

## Log

Plan review (codex gpt-6.1-terra). Main decisions:

- Epoch: one random string for each runner session entry. The supervisor makes it in `create_session`. It stays the same for idle stops and pi restarts. A new entry (after `remove_session`, or a new runner process) gets a new epoch. Compare `seq` only inside one epoch.
- Wire: new fields are `epoch` (`Option<String>`) and `last_seq`, with `#[serde(default)]` and `skip_serializing_if`. A missing epoch means "unknown". It never equals a known epoch. Fields: runner `session_started` (`epoch`, `last_seq`), `session_event`, `session_state`, `resync` (`epoch`), `resync_result`, `rpc_result` (`epoch`, `last_seq` watermark). Client WebSocket: `session_event`, `resync` (`epoch`), `resync_result`. REST `EntriesResponse` (`epoch`, `last_seq`).
- Runner `resync` with a different known epoch answers `gap` with the current epoch. The runner does not replay events with foreign numbers.
- Entries watermark: the runner reads `(epoch, last_seq)` before it sends the pi command and puts it in `rpc_result`. It is a lower bound. Events after it can already be in the entries, so the client view must apply replayed events idempotently (it dedups by message identity, WI-014).
- Server runner client: the tracked state is `(epoch, last_seq)`. A new epoch resets the tracked `seq`. This fixes the lost events after `start_session` for a new entry.
- `remove_session`: new runner message with `ack`. An unknown session is a success. The daemon removes the forwarder. The server sends it on archive and delete (best effort, existing connection only).
- `gap` message: `ServerMsg::Gap {session_id}`. The hub does not close a connection when its queue is full for session events. It drops them, sends one `gap` through a reserved path, and suppresses events of that session until the client sends `resync`. The pool sends `gap` for a runner buffer gap and for a lagged event pump.
- Pending UI requests: the hub stores the full request. On a session subscription, the hub adds the subscription and queues the open requests in one lock. The client keeps one request for each ID.
- Client: it learns the epoch from the entries response. A different epoch in an event or a resync result starts a reload. The `resync_from` guess and the `hold_old` stash in `seq.rs` go away.

## Follow-ups
