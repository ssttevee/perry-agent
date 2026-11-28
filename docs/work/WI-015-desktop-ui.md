# WI-015: Desktop UI

- Status: in-progress
- Wave: 3
- Depends on: WI-008, WI-014
- Path: `ui/` (new Cargo workspace: `ui/perry-ui`, `ui/desktop`)
- Branch: ssttevee/desktop-ui

## Goal

Build the desktop app with GPUI (design section 13.2): connect to many servers, list sessions from all of them, and work in a session.

## Scope

- Create the `ui/` Cargo workspace with `rust-toolchain.toml` (1.100.0), the Zed pin from WI-008, and path dependencies on `perry-client-core` (feature `native`) and `perry-protocol`.
- `perry-ui`: theme, fonts (bundled), and Perry's own widgets. Start from the spike code in `spikes/gpui-web/src` (`input.rs` for the multi-line text input). Add a selectable text widget for message text.
- Views:
  - Server list: add a server, sign in (desktop loopback flow from WI-014), remove a server, connection state.
  - Sidebar tree: Server → Workspace → Project → Session, and merged Active and Recent views.
  - Session view: message stream (markdown-like text, code blocks, tool calls and results, streaming deltas), prompt box with prompt, steer and follow-up, abort, model and thinking controls, extension UI dialogs (confirm, select, input, editor), worktree status.
  - New session dialog: checkout or worktree from a base branch, title, model, first prompt.
- `ui/desktop`: the native entry point. Store data in the OS data directory.
- Keep views free of native-only APIs where possible, so WI-017 can build them for the web.
- Add the client core commands that are missing (abort, set model, archive, rename) in small, additive steps.

## Out of scope

- Settings screens (WI-022).
- The web build (WI-017).

## Notes from earlier items

- WI-014: `perry_client_core::ClientStore` is the state and command API. It sends `Change` values on a `futures` channel. Call `shutdown()` before the app exits.
- WI-014: abort, set model, archive, rename and the settings REST calls are not in the client core yet. Add them in this item.
- WI-014: `keyring` has no Linux Secret Service backend yet. The real OS keychain was not tested.
- SQLite: the server uses sqlx 0.8 (libsqlite3-sys 0.30). Keep `rusqlite` at 0.32 in the client, or both cannot link.
- WI-008: GPUI alone, own widgets, no gpui-kit. Zed pin `11e4141daab052916566e2f617f128b15b5b7d1c`, Rust 1.100.0. Static text is not selectable. Turn on the `EmojiAndCjk` font fallback. Read `spikes/gpui-web/REPORT.md`.

## Acceptance criteria

- The app connects to two servers (dev auth) and shows sessions from both in one sidebar and in the merged views.
- A user can create a session, send a prompt, see streamed events, answer a UI request, and abort.
- `cargo build`, `cargo clippy --all-targets -- -D warnings` and `cargo test` pass in `ui/`. The view model logic has unit tests.

## Log

### Plan (reviewed by a codex design delegate)

- Two crates in `ui/`: `perry-ui` (theme, widgets, views and pure `model` modules) and `desktop` (tokio runtime, paths, keychain, entry point). `perry-ui` has no tokio and no native-only API. It reaches the store through a small `Backend` trait that `desktop` implements.
- The desktop owns one tokio runtime for the app lifetime. It builds `ClientStore` inside that runtime. Commands run as tokio tasks. Results go back to the GPUI foreground executor. No entity update happens on a tokio thread.
- One root task reads the store `Change` channel. It collects ready changes and refreshes the views at most every 33 ms. This bounds redraws during streaming.
- View logic (tree, merged lists, navigation, dialog state, prompt rules, follow-the-tail rule, selection ranges, markdown parsing) lives in pure modules with unit tests.
- Widgets: the spike input (with wheel scroll added), a selectable text widget, and the spike virtual list. A small markdown subset: paragraphs, inline code, fenced code, links.
- Client core: add `abort`, `set_model`, `update_session` (rename, archive) as typed REST calls and store methods, with tests on the in-process fake server.
- Testing: a fixture server (example in `ui/desktop`) with two fake servers for a manual run.

## Follow-ups
