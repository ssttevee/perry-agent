# WI-056: Settings navigation and workspaces

- Status: in-progress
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

## Follow-ups
