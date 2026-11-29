# WI-033: Settings view

- Status: in-progress
- Wave: 9
- Depends on: WI-042
- Path: `ui/perry-ui` (`views/settings/`, `model/settings.rs`)
- Branch: ssttevee/wi-033-settings-view

## Goal

Make the settings a full window view with a left navigation, in the T3 Code style. See `docs/design-v2.md` sections 5 and 9.2.

## Scope

- Navigation groups App (General, Servers), Workspace (General, Members, Projects, Schedules, Config files, Secrets) and Instance (Global config, admins only).
- App General: the theme choice of WI-042.
- Servers: move the server list, add, rename, remove, sign in and sign out from the old Servers tab of the sidebar.
- Workspace General: name, runner state, "Recreate runner" for admins.
- Restyle the current section views with the section card and row layout. Keep the logic in `model/settings.rs`.
- "Back" and `Escape` return to the last main view. Keep the unsaved-text guard.
- The narrow layout: the navigation is a list page, and a section is a second page with "Back".

## Acceptance criteria

- The current settings tests pass (move them where needed).
- New GPUI tests: navigation, admin-only group, servers section functions, back with `Escape`, the unsaved-text guard.
- `ui/` passes fmt, clippy and tests, and the wasm check.

## Log

### Plan (codex/gpt-6.1-terra, high)

- Target: add `SettingsTarget::App` (no server). `server()` gives `Option<ServerId>`. Extend `Section` with `AppGeneral`, `Servers`, `WorkspaceGeneral` and `GlobalConfig`. The groups follow the target, the workspace rights and `GET /me`. Do not call `/me` for `App`.
- Pane: keep the lazy section entities. Add the narrow page state. All section changes go through the unsaved-text guard.
- Shell bridge: `SettingsEvent` gets an add-server action. The Servers view owns sign in, rename and remove, and talks to the store and the host. The shell keeps the add-server dialog.
- Workspace General: name and runner state from the snapshot; "Recreate runner" only when `/me` says admin.
- Client core: `Cache::rename_server` (memory and SQLite), `ClientStore::rename_server`, `Api::recreate_workspace`, `ClientStore::recreate_runner`. Fixture route for recreate.
- Layout helpers in `common.rs`: `section_card` and `settings_row`. Rows stack below 512 px. Narrow layout: nav list page, then a section page with "Back".
- Order of commits: client-core calls, target and nav, new sections, restyle, tests, notes.
- Risks: stale admin state in async calls, losing editor text on navigation or resize, conflicts with WI-032.
