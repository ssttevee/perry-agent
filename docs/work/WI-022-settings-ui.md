# WI-022: Settings UI

- Status: review
- Wave: 4
- Depends on: WI-015, WI-016, WI-018
- Path: `ui/perry-ui`, `crates/perry-client-core`
- Branch: ssttevee/settings-ui

## Goal

Add the settings screens to the UI (design section 13.2).

## Scope

- Workspace settings: members and roles, projects (add by git URL or init), schedules (cron, time zone, prompt, worktree mode, overlap, catch-up, run now, run history), workspace config layer files (a file list and a text editor), secrets (names only, set and delete).
- Instance admin: global config layer files.
- The client core REST calls for these screens.

## Notes from earlier items

- WI-015: read `ui/README.md` and the WI-015 Log. Reuse the widgets, the view model pattern and the fixture server (`ui/fixture`). Extend the fixture for the settings endpoints.
- WI-016: schedules must have a project (v1). Outcomes: `success`, `failed`, `skipped`, `cancelled`. "Run now" returns 409 for `skip` or `queue` while a run is open.
- WI-018: secret names are `provider.<name>` and `git.<host>`. `perry.*` names are hidden. Config writes return the header `x-perry-sync: ok|pending`; show `pending` to the user.
- WI-018: the layer API checks the whole layer; a bad `settings.json` returns 400 with a message. Show it.

## Acceptance criteria

- Each screen works against a server in dev mode.

## Log

### Plan decisions (plan review by codex gpt-6.1-terra)

- The plan review and my own plan agreed. Settings data (members, schedules, runs, config files, secret names) is not cached. Each section reads it when it opens and after each change. Projects and workspaces stay in the store cache.
- Client core: typed REST calls in `http.rs`, store commands in `store.rs`, new module `settings.rs` (`SyncState`, `Synced<T>`, `ConfigTarget`, path encoding). `Api::send_raw` keeps the `x-perry-sync` header and accepts a 204 with no body.
- UI: one `SettingsPane` with one view for each section (`views/settings/`). Pure logic is in `model/settings.rs` (rights, request building, config editor state, error text).
- Rights come from `Workspace.my_role` and `GET /me` (`is_admin`). The secrets tab is hidden below owner. The global config entry is in the Servers tab. A non-admin gets a message and no request.
- The config editor never drops text: a file switch and a new file ask first when the text is unsaved, a reload keeps unsaved text and warns if the server version changed, a save keeps text typed during the request, a failed save keeps the text. The app also asks before it leaves the settings with unsaved text.
- Secret values: the input is cleared when the user presses Save. The value lives only in the request. No view keeps it. The fixture has no accessor that returns a value.

### What I did

- `perry-client-core`: `me`, members (list, add, set role, remove), projects (create, update, archive, reload), schedules (list, create, update, delete, runs, run now), config files (list, put, delete for the global and workspace layer), secrets (list names, put, delete). Tests in `tests/settings.rs` (9 tests) and unit tests.
- Fixture: settings routes with roles (`set_role`, `set_admin`), 400, 403, 404, 409 and 502 errors, `x-perry-sync` (`set_sync_pending`), hidden `perry.*` secrets, a run history and run-now 409.
- UI: members and roles (add by user ID, change role, remove with confirm), projects (clone or init, archive), schedules (form, enable, delete, run now, history, open the run session), config files (list and text editor, new file, delete, reload), secrets (names, set, delete), global config for admins. A `TextInput::editor` mode (Enter adds a line).
- Tests: 14 model unit tests and 10 headless GPUI tests that run the real views and the real client store against the fixture on 127.0.0.1.
- Checks: `ui/` fmt, clippy, test (56 unit and headless tests, 1 end-to-end), wasm check; root fmt, clippy, `perry-client-core` tests (all pass), wasm build. The desktop app starts against two fixture servers and exits cleanly (`PERRY_SMOKE_EXIT_MS`).

### Code review (codex gpt-6.1-terra) and result

Fixed:

1. High: unsaved editor text was treated as clean after a role change made the editor read-only. `is_dirty` no longer depends on write access. Test added.
2. Medium: an old project reload could replace a newer list. Reloads now use tickets per server and workspace. Unit test added.
3. Medium: a project change could look done while the list stayed stale if the reload failed. The change is now applied to the local list in that case.
4. Medium: the secret value was trimmed. It is now sent as typed (only an empty value is rejected). Test added.

Declined or open:

5. Low: an archived workspace hides the secret names from an owner (the server allows the list). The rights have no read-only secrets level. See follow-ups.
6. Low: the secret input is not masked, and an unsaved value stays in the section when the user switches tab. See follow-ups.
- No second review (the fixes were small). I ran the tests after the fixes.

### Needs a human check in the running app

- Open the app against the fixture (`ui/README.md`), sign in, and use Settings on a workspace: all five sections, a file edit with unsaved text and a file switch, a bad `settings.json`, "Run now" twice (409), a secret save.
- Look at the layout, the editor scroll and the long forms in a small window. No one looked at the window.
- Run against a real server with dev auth (WI-021 and WI-023 must be done): add a project by git URL, check `x-perry-sync` with a stopped runner, and check the global config as an admin.

## Follow-ups

- UI: a masked secret input (the input widget shows text as typed), and clear the value when the user leaves the section or loses the right. Show secret names for an archived workspace (read-only).
- Server and protocol: a user lookup or list API for "Add member" (now the user must type a user ID). A schedule revision check for `PATCH` (two editors can overwrite each other). A conditional write (version or ETag) for config files (the editor warns after a reload, but two parallel saves can still overwrite each other).
- Server and protocol: a way to read pending sync state without a write (the `x-perry-sync` header exists only on writes).
- Client core and UI: a `schedule_run` WebSocket event in the store, so the run history updates without a reload. Now the user presses Reload.
- UI: edit a project (name, default branch) and restore an archived project. The client core has `update_project`, but no screen uses it.
- UI: "Leave workspace" for a member (the server allows it). Escape and focus order in the new forms (see WI-015).
- UI: a schedule form draft is lost when the user leaves the section. Only the config editor is protected.
- UI: the schedule `fixed_branch` option is offered with a warning, because the runner cannot check out a branch yet (WI-016 follow-up).
