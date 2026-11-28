# WI-022: Settings UI

- Status: todo
- Wave: 4
- Depends on: WI-015, WI-016, WI-018
- Path: `ui/perry-ui`, `crates/perry-client-core`
- Branch: –

## Goal

Add the settings screens to the UI (design section 13.2).

## Scope

- Workspace settings: members and roles, projects (add by git URL or init), schedules (cron, time zone, prompt, worktree mode, overlap, catch-up, run now, run history), workspace config layer files (a file list and a text editor), secrets (names only, set and delete).
- Instance admin: global config layer files.
- The client core REST calls for these screens.

## Acceptance criteria

- Each screen works against a server in dev mode.

## Log

## Follow-ups
