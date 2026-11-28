# WI-015: Desktop UI

- Status: review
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

### Done

- `ui/` workspace: `perry-ui` (theme, widgets, views, pure `model` modules), `desktop` (tokio runtime, SQLite cache, OS keychain, sign-in through the system browser) and `fixture` (a fake Perry server). Pinned Zed revision and Rust 1.100.0. `perry-ui` also passes `cargo check --target wasm32-unknown-unknown`.
- Client core: `abort_session`, `set_model`, `rename_session`, `archive_session` (REST calls, store methods, fake server routes, one test).
- Views: server list (add, sign in, reconnect, remove with confirm, connection state), sidebar tabs (Tree, Active, Recent, Servers), session view (markdown subset, code blocks, tool rows that expand, bash rows, thinking rows, streaming, follow-tail, header with worktree branch, model, cost, sync state), prompt box (prompt, steer, follow-up), abort, rename, archive, model and thinking dialog, extension UI dialogs (confirm, select, input, editor), new session dialog.
- Widgets: text input from the spike (single-line mode, wheel scroll, no clear on submit), selectable text (drag selection across rows, copy with Cmd+C), buttons, modal.
- Decision: the desktop thread enters the tokio runtime, so views poll store futures on the GPUI executor without `Send` bounds. One store reader task coalesces changes for 33 ms.
- Decision: tokens never reach the views. Sign-in runs in the `Host` trait. The app has no token field.
- Decision: the new transcript rows are diffed against the old rows, and only the changed range goes to `ListState::splice`.

### Checks (all pass)

- `ui/`: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test` (32 unit and headless render tests, one end-to-end test).
- Root: `cargo test -p perry-client-core`, `cargo build -p perry-client-core --target wasm32-unknown-unknown --no-default-features`.
- The end-to-end test (`ui/desktop/tests/two_servers.rs`) uses two in-process fixture servers (not the real server) with the real client store: sign-in, merged views, streaming, tool call, UI request, abort, rename, model, archive and a new worktree session.
- Headless GPUI tests (`ui/perry-ui/src/views/tests.rs`) draw the app, the session pane with a selection and the four dialogs on the GPUI test platform.
- The desktop binary starts with two seeded servers and exits cleanly (`PERRY_SMOKE_EXIT_MS`). No one looked at the window.
- I did not run the real `perry-server` (WI-021 is not done).

### Code review (codex review delegate) and result

Fixed:

1. A successful send cleared a new draft that the user typed during the request. Now it clears only if the text is the same.
2. A network error said "not sent", but the server may have the prompt. The message now says that the result is not known and asks the user to check first.
3. A transcript refresh could move a selection to other text. The selection is now cleared unless the selected blocks only grew at the end. Unit test added.

Declined or open:

4. Worktree status shows branch and base only. Commits ahead or behind and uncommitted changes need a status API that the protocol does not have. See follow-ups.
- Test gap: no test drags a selection over virtual rows with a real mouse. No test for a delayed prompt response.
- The review did not run the tests. I ran them after the fixes.

### Needs a human check in the running app

- Open the app, sign in to both fixture servers (README in `ui/`), and use the tree, Active and Recent tabs.
- Select text by drag in the message list, also across rows and while the stream runs. Copy with Cmd+C.
- Scroll a long session (Long session in the fixture, 800 messages) with a trackpad. Check follow-tail during a stream.
- Real IME input in the prompt box, and Enter during composition.
- Look at the layout, fonts, colors and window resize.
- Sign in against a real server with dev auth, and the OS keychain (not used in tests).

## Follow-ups

- Protocol and server: an API for worktree status (commits ahead or behind, uncommitted changes) for the session header (design section 11).
- Protocol: an API for the list of models and providers, so the model dialog can offer a list instead of free text.
- UI: tool output and bash output are not selectable. Add selectable blocks that follow the expand state.
- UI: links in markdown are only styled. Open them with `Host::open_url`.
- UI: drag auto-scroll for selection in the message list and in the input. Clear the selection when the user clicks on empty space or presses Escape.
- UI: keyboard focus order and Escape to close dialogs.
- UI: prompt images, sender name next to each user message (needs `session_prompts` data from the server), settings screens (WI-022), schedules.
- UI: `SessionView` is cloned for every refresh. Add a cheaper read API if long sessions are slow.
- Client core: the keychain on Linux, and reload of pending UI requests after reconnect (see WI-014 follow-ups) still apply.
- Tooling: `gpui` `test-support` needs the extra git dependency `zed-scap`. Some Git setups need `GIT_CONFIG_GLOBAL=/dev/null CARGO_NET_GIT_FETCH_WITH_CLI=true` for the first fetch.
