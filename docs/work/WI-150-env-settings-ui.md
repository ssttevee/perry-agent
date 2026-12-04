# WI-150: Environment settings: settings pages

- Status: done
- Wave: 48
- Depends on: – (the contract is `docs/design-v9.md` section 11.5)
- Path: `crates/perry-protocol` (the REST types, shared with WI-149), `crates/perry-client-core` (the API), `ui/perry-ui/src/views/settings/` (two new pages and the navigation)
- Branch: `ssttevee/env-settings-ui`

## Goal

Implement section 11.6 of `docs/design-v9.md`: Settings > Instance > Environment and Settings > workspace > Environment.

## Scope

1. REST types for the routes of section 11.5 in one new, clearly named place in `perry-protocol` (for example `env_settings.rs`), with the shapes exactly as in the design, so the merge with WI-149 is easy.
2. Client core: get and put for both levels, with the revision and the 409 conflict.
3. The Instance page (admins): a table of name and value, add, change, delete, save, and a short note on `{WORKSPACE}` and `${NAME}`.
4. The workspace page: the inherited variables as read-only rows with "Override" and "Unset", the own variables, and the effective result with the source of each value. Owners and admins can change it; viewers can read it.
5. The error texts (`invalid_name`, `reserved_name`, `value_too_long`, `too_many`, a conflict) and a clear text for an old server (404).
6. Tests with the fixture server: both pages, override, unset, a conflict, the rights, an old server.

## Acceptance criteria

- `scripts/check-all.sh` passes on Linux, macOS and Windows.

## Log

### What I did

- Protocol: `crates/perry-protocol/src/env_settings.rs` holds the REST types of section 11.5: `EnvVar`, `WorkspaceEnvVar`, `EffectiveEnvVar`, `EnvSource`, `GlobalEnv`, `PutGlobalEnv`, `WorkspaceEnv`, `PutWorkspaceEnv`, and the four error codes. The revision is a `u64`. The file is small and marked as shared with WI-149, so the merge is easy.
- Client core: `Api` and `ClientStore` have `global_env`, `put_global_env`, `workspace_env` and `put_workspace_env`. A 409, a 400 and a 404 stay as `Error::Api` with the status and the code.
- UI: one view (`views/settings/env.rs`) serves two pages: Instance > Environment (admins) and workspace > Environment. The workspace page shows the inherited variables (read-only, with "Override" and "Unset"), the own variables, and the effective result with the source of each value. Owners and admins edit. Other members read.
- The page keeps a draft and sends the whole list with the loaded revision. The draft is part of the unsaved-edit guard of the settings pane.
- A 409 keeps the draft. The user can press "Keep my edits and reload" (only the edits of the user go on top of the new list) or "Drop my edits".
- Error texts for `invalid_name`, `reserved_name`, `value_too_long`, `too_many`, 409 and 403. A 404 gives "This server does not support environment settings, or the workspace is not available. Update the server."
- Fixture: `ui/fixture/src/env_settings.rs` has both routes, the rules of the design (rights, validation, revisions, `{WORKSPACE}`) and the start row `XDG_CACHE_HOME`. A test can make the routes answer 404.
- Tests: client core (calls, request shape, error codes, 404) and 15 page tests (both pages, override, unset, add, remove, conflict with both choices, each error text, rights for viewer and editor, an old server, a refresh that keeps edits, a lost right).

### What I did not do

- No real server routes. WI-149 adds them. The page uses the shapes of section 11.5 only.
- No push of changes by WebSocket. The design has no event for these lists. The page loads again when it opens, if the user has no edits.
- The effective list is the last saved result. It does not show a preview of the draft.

### Decisions

- The Environment page of a workspace needs `manage_members` (owner or admin) to change. An archived workspace has no write rights (the general rule of `caps`).
- `Keep my edits` merges by name: a row that the user did not change comes from the new list, so the edits of another user stay. A rename counts as a remove and an add.
- Codex review 1 (4 findings, all fixed): a refresh could replace new edits; an old load could replace a saved list (a save now drops older answers); "Keep my edits" could delete the changes of another user (now a merge); a lost right hid the unsaved edits (the dirty state no longer depends on the right).
- Codex review 2 (1 finding, fixed): the merge joined draft rows with the same name. It now keeps both rows, so the user can fix the names.
- Checks on macOS: the first run failed in `ui: cargo clippy` (fixture, large `Err` type). A later run failed once in `manage_servers_keeps_the_workspace_and_instance_groups` (the target was the instance, not the workspace). The test passed three times after that, so it looks flaky and is not part of this item. The last run passed all steps. I used `CARGO_PROFILE_DEV_DEBUG=0`, `CARGO_PROFILE_TEST_DEBUG=0` and `GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_SYSTEM=/dev/null`. Only macOS ran, as the task said. Linux and Windows are open.

### Orchestrator checks after the merge

- `main` at `d7e831d8`: `scripts/check-all.sh` on Linux (11 steps) and Windows (10 steps) ok. macOS ok on the branch. Deployed as dev.15; the routes answer.

## Follow-ups

- WI-149: use the types of `perry_protocol::env_settings` (or tell WI-150 about a name change). Send a client event when a level changes, so an open page can show "newer data" at once.
- Run `scripts/check-all.sh` on Linux and Windows (the orchestrator).
- The test `manage_servers_keeps_the_workspace_and_instance_groups` failed once: check for a race in `open_manage_servers` before the workspace list loads.
- Live check of the pages against the real server (the tests use the fixture).
