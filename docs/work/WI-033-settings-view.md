# WI-033: Settings view

- Status: done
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

### Review (codex/gpt-6.1-terra, high)

- Section changes skip the unsaved-text guard (high): not changed. A section switch keeps every view alive, so no text is lost. The guard applies when the user leaves the settings, as before. The test `the_editor_keeps_text_on_a_switch_a_failed_save_and_a_reload` covers the switch.
- A removed server drops a dirty editor (high): not changed. The user removed the server on purpose, and the text cannot be saved to a server that is gone. The pane falls back to the app settings.
- Stale admin state after a sign-in (high): fixed. The pane asks `GET /me` again at each new connection, and it drops an answer of an old target. Test `the_admin_state_is_asked_again_after_a_reconnect` (written, see "Not done").
- No sign-out on the web (medium): not changed. The web host has no sign-out call. See the follow-ups.
- "Global config" on the Servers page for a non-admin (medium): not changed. It has the same behavior as the old Servers tab. The page then says that only admins can read it.
- The sidebar still uses `views/sidebar/servers.rs` (medium): expected. WI-032 deletes it. See the follow-ups.

### Done

- Client core: `Cache::rename_server` (memory and SQLite), `ClientStore::rename_server`, `ClientStore::sign_out`, `Api::recreate_workspace` and `ClientStore::recreate_runner` (it updates the cached workspace). Tests for rename and sign out.
- Fixture: `POST /workspaces/{ws}/recreate` (admin only) and `FixtureServer::recreate_count`.
- `views/settings/`: `SettingsTarget::App` (no server), `Section` with `AppGeneral`, `Servers`, `WorkspaceGeneral` and `GlobalConfig`, the 240 px navigation (App, the workspace, Instance for admins), the 48 px header, the 896 px column. App > General has the theme. `servers.rs` has the server list (sign in, sign out, rename, reconnect, global config, remove with a confirm, "Add server" through the shell dialog). Workspace > General has the name, role, runner state and "Recreate runner" (admins, two presses). The Instance page uses its own `ConfigView`.
- `common.rs`: `section_card`, `settings_row` (one column below 512 px), `content_width`, `rows_stack`. `card` and `title` have the new radius and padding. The old section views use them, so they have the new look without logic changes.
- Narrow layout (below 700 px): the navigation is a list page. A section is a second page with "Back" (`back_to_list`). `open_settings` with a section starts on the page.
- The shell: the settings open with no server (`mod+,` and a "Settings" button in the empty state). The theme buttons of the empty state are gone. The pane falls back to the app settings when its server is removed (`close_settings_if_gone` is gone). `SettingsEvent` has `AddServer` and `Open`.
- Tests: 12 new GPUI tests (navigation and groups, editor and admin groups, recreate for non-admin and admin, servers functions, no server and theme, Escape with and without unsaved text, narrow pages, row stacking, admin state after reconnect). The old settings tests changed only for the new default page.

### Not done

- The disk of this machine became full (127 MiB free) during the work. After the last full checks of the settings tests (41 passed, clippy clean, before the last two edits), I could not build again. So these did not run on the final commit: `scripts/check-all.sh` as a whole, the wasm check, `ui/web/build-web.sh release`, and the new test `the_admin_state_is_asked_again_after_a_reconnect` (the code compiled in the clippy run, the test did not run). Status is `review` for this reason.
- No check by eye in a real window. The restyle of the old section views is only the card and title style (no per-row layout).
- No search field in the navigation (the reference has one; the design does not ask for it).

### Follow-ups

- WI-032: delete `views/sidebar/servers.rs`, its `mod` line and call in `sidebar/mod.rs`, and in `shell.rs` the now unused `signing_in`, `confirm_remove`, `start_sign_in` and `remove_server`.
- Web: add a host call for sign-out (the web host has one server and a cookie), then show "Sign out" when `single_server()`.
- Restyle the rows of members, projects, schedules, config and secrets with `settings_row`.
- Gate the "Global config" button of the Servers page with the admin state of each server.

### Orchestrator notes (after the merge)

- The checks that the full disk stopped ran on main after the merge. The new test `the_admin_state_is_asked_again_after_a_reconnect` failed each time: the view reads snapshots of the store, and a quick reconnect goes from `Connected` to `Connected` between two snapshots, so the pane never saw a "not connected" state. Fix: client core counts the connections of each server (`ServerInfo::connections`, copied into `ServerSnapshot`), and the pane asks `GET /me` again when the count goes up.
