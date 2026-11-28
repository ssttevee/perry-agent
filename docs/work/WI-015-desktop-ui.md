# WI-015: Desktop UI

- Status: todo
- Wave: 3
- Depends on: WI-008, WI-014
- Path: `crates/perry-ui`, `apps/desktop`
- Branch: –

## Goal

Build the desktop app with GPUI (design section 13.2).

## Scope

- Server list and sign-in, sidebar tree, merged Active and Recent views, session view, prompt box, extension UI dialogs, new session dialog (checkout or worktree), worktree status.
- Use the Zed revision and `gpui-kit` decision from WI-008.

## Notes from earlier items

- WI-014: `perry_client_core::ClientStore` is the state and command API. It sends `Change` values on a `futures` channel. Call `shutdown()` before the app exits.
- WI-014: abort, set model, archive, rename and the settings REST calls are not in the client core yet. Add them in this item.
- WI-014: `keyring` has no Linux Secret Service backend yet. The real OS keychain was not tested.
- SQLite: the server uses sqlx 0.8 (libsqlite3-sys 0.30). Keep `rusqlite` at 0.32 in the client, or both cannot link.

## Acceptance criteria

- The app connects to two servers (dev auth) and shows sessions from both.

## Log

## Follow-ups
