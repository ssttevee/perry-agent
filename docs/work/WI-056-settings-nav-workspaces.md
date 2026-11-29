# WI-056: Settings navigation and workspaces

- Status: done
- Wave: 15
- Depends on: —
- Path: `ui/perry-ui` (settings, sidebar switcher, shell), `crates/perry-client-core`, `ui/fixture`
- Branch: `ssttevee/settings-nav-workspaces`

## Goal

Keep all settings sections visible, add a workspace switcher to the settings nav, let users make, rename and archive workspaces, and remove the repeated page headers. See `docs/design-v4.md` section 3 and part 1 of `docs/research/settings-and-side-chats.md`.

## Scope

- Settings nav order and groups as in section 3. "Manage servers…" opens App > Servers and keeps the target. "Global config" opens Instance > Config files.
- Move the switcher popover out of `sidebar/switcher.rs` into a shared widget. Use it at the top of the settings nav. A pick keeps the section when it exists. Keep the unsaved-text guard.
- An empty state when the user has no workspace on a server.
- Client core: `create_workspace`, `update_workspace`, `archive_workspace`, `delete_workspace` (check the REST routes in `crates/perry-server/src/api/workspaces.rs`), and a subscribe command so that a new workspace shows at once.
- "New workspace…" in both switchers (per server) and on server rows in App > Servers. The dialog: name, slug (from the name, editable, a-z 0-9 -, 1 to 64), and for admins the owner and the runner image.
- Workspace > General: Rename and Archive (owner or admin).
- Remove the page `title(...)` calls in Members, Projects, Schedules, Secrets, Config files and Servers. The main list uses a card without a title.
- This item owns the settings nav lists and the switcher widget. Leave clear places where WI-058 ("Pi settings") and WI-059 ("Extensions") add nav entries.
- UI fixture: `POST /workspaces`, `PATCH`, archive.

## Acceptance criteria

- GPUI tests: "Manage servers…" keeps the workspace and Instance groups; the settings switcher changes the workspace and keeps the section; a new workspace from the dialog shows in the sidebar switcher and in settings; the rename shows at once; no page shows its label twice.
- Client core test: create, then the store has the workspace and gets its updates.
- Root and `ui/` pass fmt, clippy and tests.

## Log

### Plan

Codex plan (gpt-6.1-terra), short form:

- Keep `SettingsTarget` as the scope. The pane changes it through `SettingsEvent::Open`, and the shell applies the unsaved-text guard.
- Client core: add REST calls and store methods (create, update, archive, delete) and `ActorCmd::WatchWorkspace`. Handle the command in all actor states.
- Move the popover tree into a shared widget. The widget takes a snapshot, the filter input and the current workspace. The host owns the popover state and handles the actions.
- `NewWorkspaceDialog` is a shell modal like `AddServerDialog`. The sidebar, the settings switcher and the server rows emit one action with the server.
- Nav order: workspace group, Instance group (named with the server), App group.
- Pick keeps the section when the new target has it. Cancel of the guard leaves everything as it was.
- Remove the page titles. Use a card without a title for the main list.
- Tests: client core create then update push; GPUI tests for each criterion.

### Review

Codex review (gpt-6.1-terra). It found five P2 items and no P1 item. All are fixed:

- A new workspace could vanish when a workspace list was in flight at the connect. `WatchWorkspace` now carries the workspace, and the actor puts it back before it loads the lists.
- "Keep editing" in the guard left the sidebar on the new workspace. The shell now moves the sidebar only when the settings open, after the guard.
- An archive result could override a later move of the user. The pane now moves only when it is still on the archived workspace.
- Escape closed the settings while the switcher was open. The shell now closes the switcher first (test added).
- In the narrow layout the popover covered its button. The popover now sits 48 px lower there.

### Done

What I did:

- Client core: `create_workspace`, `update_workspace`, `archive_workspace`, `delete_workspace` and `ActorCmd::WatchWorkspace`. A test covers create, the push and the rename.
- Fixture: `POST /workspaces` and `PATCH /workspaces/{ws}`.
- A shared switcher widget (`views/workspace_switcher.rs`). The sidebar and the settings nav use it. Each server has a "New workspace…" row.
- Settings nav: order workspace, Instance · server, App. "Manage servers…" keeps the target. "Global config" keeps the workspace on the same server. A pick keeps the section when it exists. The empty state shows "No workspace" and "Make a workspace".
- `NewWorkspaceDialog` (shell modal): name, slug from the name, and for admins the owner and the image. A "New workspace…" button is on each server row in App > Servers.
- Workspace > General has Rename and Archive (owner or admin). After an archive the pane moves to another workspace.
- Removed the repeated titles in Members, Projects, Schedules, Secrets, Config files and Servers. The main list is now a card without a title.
- Marked the places for "Pi settings" (WI-058) and "Extensions" (WI-059) in `Section` and `nav_groups`.

What I did not do:

- No test for the archive result that arrives after the user moved, and none for the actor race that the review found. Both fixes are small and checked by reading.
- No check in a real browser or at phone width. The orchestrator checks the UI after the merge.
- `delete_workspace` has no UI. The server route exists, and the call is in client core.
- The "no page repeats its label" test reads the source files. GPUI tests have no helper to read the rendered text.

Test results: `scripts/check-all.sh` passes (root and `ui/`, fmt, clippy, tests, wasm check). `ui/web/build-web.sh release` passes.

### Orchestrator browser check (2026-11-29, Chrome, local stack)

- "Manage servers…" opens App > Servers and keeps the "Demo" group and "Instance · Perry". The switcher is at the top of the settings nav.
- Members has no repeated title.
- "New workspace…" from the settings switcher: the slug follows the name; "Make workspace" made "WI-056 test" and switched to it. Archive (two presses) archived it and moved back to Demo.
- Phone width (390 px): the nav shows all groups.
- Small findings (backlog): App > Servers shows "Sign in" for a server that is connected; at phone width the pane header repeats "Settings" under the top bar "Settings".

## Follow-ups

- Add a UI for "Delete workspace" (admin only, with a typed confirm). The client core call exists.
- Add a way to restore an archived workspace (`PATCH` with `archived: false`). Admins need a list of archived workspaces.
- A text helper for GPUI tests, so that tests can read the rendered page text.
- In the narrow layout the "Settings" page header and the switcher button are two rows. Check the layout on a phone (WI-067).
