# WI-014: Client core (many servers, cache)

- Status: in-progress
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

## Follow-ups
