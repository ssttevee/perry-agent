# WI-024: Session epoch and protocol gaps

- Status: done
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

What I did:

- Protocol: `epoch` (optional string) on runner `session_started`, `session_event`, `session_state`, `resync`, `resync_result`, `rpc_result`, and on client `session_event`, `resync`, `resync_result`. `last_seq` on `session_started`, `rpc_result` and `EntriesResponse`. New runner message `remove_session` (answer `ack`). New client message `gap`. All new fields have `#[serde(default)]`. The README documents each change and the response of `POST /projects/{p}/sessions`.
- Runner: the supervisor makes the epoch in `create_session`. The forwarder sends it with every message. A resync with a different known epoch answers `gap`. `rpc` answers carry the position of the stream from before the command. `remove_session` removes the forwarder and the session. An unknown session answers `ack`.
- Runner client (server side): the tracked state is `(epoch, last_seq)`. A new epoch resets the tracked `seq` and the running resync. This fixes the events that the old code dropped after `start_session` of a new entry. New calls: `rpc_marked`, `remove_session`, `tracked_epoch`, `track_session_in`. `replay` takes the epoch.
- Server: `RunnerClient` trait has `resync(.., epoch)`, `rpc_marked` and `remove_session` (default bodies where possible). `GET /sessions/{s}/entries` returns `epoch` and `last_seq`. Archive and delete call `remove_session`. A resync without an epoch and with `last_seq > 0` becomes a gap (the pool asks the runner for a `seq` in the future). The hub drops session events for a full queue, sends one `gap` (it bypasses the limit) and holds events until the client sends `resync`. The pool sends `gap` for a runner buffer gap, and for a lagged event pump (to all session subscribers). The hub stores the full pending UI request, and sends the open requests with a session subscription in one lock step. A restored request (failed forward) goes to the subscribers again.
- Client core: the actor keeps the epoch of each open session. It learns it from the entries response, and takes the baseline from the `last_seq` of the response. A new epoch in an event or a resync result starts a reload and a resync from the new baseline. The actor ignores late messages of the last four old epochs. `gap` starts a resync (or one more after the running resync). The actor clears the UI request list at each subscription. The `resync_from` guess and the `hold_old` stash of WI-014 are gone.

What I did not do:

- `ui/fixture` does not compile (see Follow-ups). I did not edit `ui/`, as the task said. The UI crates (`perry-ui`, `perry-desktop`) build: `cargo check --workspace --exclude perry-fixture` in `ui/` passes.
- No live test with a real pi. No change to the idle stop of runners.
- An archive while the runner connection is down leaves the pi process in the runner. Delete tries `remove_session` again. A pending removal is not stored.

Decisions that differ from the plan review:

- The epoch is per session entry (as planned), but not a random ID: it is `<nanos>-<pid>-<counter>` in hex.
- A foreign epoch in the runner `resync` is a gap. A missing epoch in the runner `resync` is trusted, so old peers work. The server pool is stricter: a client `resync` without an epoch and with `last_seq > 0` is a gap.
- Resync buffer overflow in the hub still closes the connection (reconnect resyncs). Only a full queue for session events uses `gap`.

Code review (codex gpt-6.1-terra), 3 important findings, all fixed in one small commit:

1. Buffered events of the old epoch could apply in the new epoch (the buffer kept them above the new baseline). Fixed: a new epoch in `load_entries` starts a fresh `SeqBuffer`. Test: `buffered_events_of_an_old_epoch_do_not_leak_into_the_new_one` (it fails without the fix).
2. A late replay of an old epoch reset the tracking of the new epoch in the runner client. Fixed: a replay event counts only for the running resync, and the epoch is observed after that check. Test: `a_late_replay_of_an_old_epoch_does_not_reset_the_new_epoch`.
3. A client that subscribed while a UI response was in flight did not see the request, and the restore after a failed forward did not tell it. Fixed: `restore_pending_ui` sends the request to the subscribers again. Test: `a_restored_request_reaches_a_client_that_subscribed_during_the_claim`.

The fixes were small, so I did not start a second review.

Checks: `cargo fmt --check`, `cargo clippy --workspace --all-targets --all-features -- -D warnings`, `cargo test --workspace --all-features` (438 tests pass) and `cargo build -p perry-client-core --target wasm32-unknown-unknown --no-default-features` pass.

## Follow-ups

- `ui/fixture/src/lib.rs` (WI-022 or the orchestrator): add `epoch: None` to the five `ServerMsg` values at lines 288, 680, 682 and 684, and `..` to the `ClientMsg::Resync { session_id, last_seq }` pattern at line 673. Then `cargo check` in `ui/` passes again. Better: let the fixture keep an epoch and answer a foreign epoch with `gap`, like `crates/perry-client-core/tests/common/mod.rs`.
- Design section 9.2: add these two bullets after the bullet about `perry_session_stopped`, and replace the bullet "A client that reconnects sends its last `seq`..." with the second text below.
  - "Each session event stream has an `epoch`, an opaque string. The runner makes it when it creates the session entry. It stays the same for idle stops and process restarts. A new runner process, or a session that was removed and created again, has a new epoch and `seq` starts at 1. A `seq` is only valid inside one epoch."
  - "`GET /sessions/{s}/entries` returns the `epoch` and a `last_seq` that the runner reads just before it asks pi for the entries. Live events continue after `last_seq`. The entries can already contain some later events, so a client applies replayed events by message identity."
  - Replacement: "A client that reconnects sends its last `epoch` and `seq`. If the epoch is the current one and the ring buffer still has that `seq`, the runner replays the gap. Otherwise the answer is `gap`: the client reloads the entries, takes the `epoch` and `last_seq` from the response, and then follows live events. A client that sees a new epoch in a live event reloads in the same way. The server sends `gap {session_id}` when it dropped events for a connection, and the client then sends `resync`."
  - Also in section 9.4: "When a client subscribes to a session, the server sends the UI requests that still wait for an answer."
  - Section 14, client messages: add `gap {session_id}` to the server-to-client list, `epoch` to `resync`, `session_event` and `resync_result`. Runner messages: add `remove_session {session_id}` (server to runner, answer `ack`) and `epoch` to `session_started`, `session_event`, `session_state`, `resync`, `resync_result`, `rpc_result`.
- Archive while the runner connection is down: the pi process stays until the next `remove_session` (delete) or a restart. Store a pending removal, or let the pool call `remove_session` for archived sessions when a connection comes back.
- The session epoch is not saved in the client cache. A cached view that opens while the server is away has no epoch. This is fine now, because the first entries load sets it.
- The server forwards the lagged-pump `gap` to all subscribed sessions. A per-session lag report would be exact, but the broadcast channel does not tell which sessions lost events.
- An old client (before this item) does not know `gap`. It logs a warning and keeps no events for a gapped session until it resyncs. The client core and the server ship together, so this is accepted.
- The runner `pending_ui` after a server restart: the runner forwarder sends the open requests when the pool resyncs the session at start (existing behaviour). There is no test for the full path with a restarted server.
