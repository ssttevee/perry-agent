# WI-014: Client core (many servers, cache)

- Status: done
- Wave: 2
- Depends on: WI-002
- Path: `crates/perry-client-core`
- Branch: ssttevee/client-core-cache

## Goal

Give the UI one model of many Perry servers (design section 13.1).

## Scope

- Server registry in a local SQLite file.
- One connection actor per server: REST client (`reqwest`), WebSocket, reconnect with backoff, resync with `last_seq`.
- Desktop sign-in helper: loopback listener, open browser, code exchange, keychain storage (`keyring`). Put this behind a `native` feature.
- Cache of workspaces, projects, sessions and recent entries.
- A state store with change notifications that does not depend on GPUI. Commands: add or remove server, list sessions (merged), open session, send prompt, answer a UI request, create session.
- Event decode with `pi-codes` models into a session view model (messages, tool calls, streaming text).
- The crate must build for `wasm32-unknown-unknown` with the native feature off (one server, browser fetch and WebSocket). Plan for this from the start.

## Acceptance criteria

- Tests against a fake server (axum in-process) for two servers at the same time, reconnect, and resync.

## Log

### Plan (reviewed by a codex design delegate)

- Modules: `store` (state, commands, `Change` notifications), `actor` (one task per server), `seq` (ordering of events), `session` (view model), `cache` (SQLite and memory), `credentials`, `auth` (native sign-in), `http`, `ws`, `rt`.
- Targets: feature `native` (default) uses tokio, `tokio-tungstenite`, `rusqlite` (bundled), `keyring` and `reqwest` with rustls. Without it (wasm32) the crate uses `reqwest` (browser fetch), `gloo-net` WebSocket, `gloo-timers`, `spawn_local` and the memory cache. A `compile_error!` blocks wrong feature and target pairs.
- Notifications use `futures` unbounded channels. They work on tokio and in the browser. The store never holds a lock across `await`.
- Keys are `(ServerId, protocol id)`. `ServerId` is a local integer from the registry.
- `pi-codes` 1.7.0 with `default-features = false, features = ["types"]` compiles for wasm32. No local decoder is needed.
- Sync: each open session has a `SeqBuffer`. It orders events, drops duplicates and detects holes. A hole sends a new `resync`. A `gap`, a lower server `last_seq` than the one that the client sent (runner restart), or a replay that stays behind causes a reload from `GET /sessions/{s}/entries`. After a reload the baseline is the `last_seq` of the `resync_result`.
- Opening a session loads the entries first, then subscribes and sends `resync(0)`. Live message events are deduplicated by message identity (kind and timestamp, or tool call ID), so replaying over loaded entries is safe.
- The cache keeps the registry, workspaces, projects, sessions and the last 200 view messages of each session. A new store starts from it.

### Done

- Everything in the scope, except as listed under "Not done".
- Tests (all in-process, no network): two fake axum servers at once with a same-ID session on both, cache-first start from SQLite with the server away, live events and unknown pi events, hole handling, reconnect with replay, gap with entries reload, runner restart (sequence reset), failed reload retry, commands (prompt, create session, UI request and answer), server removal, missing and bad token, workspace push, change notifications, and the desktop sign-in (success, wrong state, timeout, store integration).
- Checks: `cargo fmt --check`, `cargo clippy -p perry-client-core --all-targets -- -D warnings`, `cargo test -p perry-client-core` (13 + 4 + 12 unit tests), `cargo build -p perry-client-core --target wasm32-unknown-unknown --no-default-features` and the same with clippy.

### Code review (codex review delegate) and result

Fixed:

1. No TLS backend for `reqwest` on native. Added `rustls-tls`.
2. A failed reload could leave a stale view that later showed `Live` after a plain replay. Now a failed reload resets the sync state, so the next connection loads the entries again. Test added.
3. A live event between the replay and the `resync_result` looked like a runner restart. The check now compares the result with the `last_seq` that the client sent.
4. After a runner restart, new events with small numbers were dropped as duplicates before the reset was seen. The buffer now holds them during a resync and re-applies them if the reset is confirmed. Unit tests added.
5. A `close_session` during the initial load could be undone by a queued `Open`. The actor now checks the open set before and after the entries load.
6. Entry loading dropped distinct messages that had the same timestamp. Only live events are deduplicated now.

Not fixed (test gaps): no integration test for the live-event-before-result order and for close during load. Unit tests cover the buffer part of both.

### Not done

- The web (wasm) sign-in and cookie flow is not tested. Only the build is checked. The wasm code paths (`gloo-net` WebSocket, `fetch_credentials_include`) did not run in a browser.
- No `abort`, set-model, rename or archive command, no workspace, project, schedule, member, config or secret management calls. Only the commands in the scope exist.
- `keyring` has no Linux Secret Service backend (only `linux-native`, the kernel keyutils). The real keychain is not tested.

## Follow-ups

- Protocol (WI-010 / design 9.2): `GET /sessions/{s}/entries` has no sequence watermark. The client cannot know which events the entries already contain. The client uses the `last_seq` of `resync_result` and deduplicates by message identity. In-progress streaming content can be missed or doubled in a rare race. Proposal: return `last_seq` (the newest `seq` that the entries include) in `EntriesResponse`.
- Protocol: define an epoch or a restart marker for `seq`. The client now infers a runner restart when the server `last_seq` is lower than the value it sent.
- Protocol: the server does not resend pending UI requests after a reconnect. The client keeps the old ones while the session status is `waiting_ui`. A resend, or `ui_requests` in the `Session` or in the `resync_result`, would be exact.
- Protocol: the response body of `POST /projects/{p}/sessions` is not in the README. The client expects a `Session`.
- Protocol: the client only handles the error code `unauthorized` on the WebSocket. Confirm the code with WI-010 and WI-011.
- Client core: add commands for abort, model, archive and rename, and REST calls for the settings screens (WI-015).
- Client core: `ClientStore` has no `Drop` that stops the actors. Call `shutdown()` before the app exits.
- Client core: the actor loads `GET /sessions/{s}/entries` without a cursor. Use the saved `cursor` for incremental loads when the server supports it.
- Client core: add a Linux Secret Service keyring feature when the desktop app targets Linux. Add a `wasm-bindgen-test` run for the browser code.
- Tests: add tests for the live-event-before-result order and close during load (they need a fake server that can delay messages).
