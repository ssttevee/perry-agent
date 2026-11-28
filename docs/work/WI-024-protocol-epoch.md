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

## Follow-ups
