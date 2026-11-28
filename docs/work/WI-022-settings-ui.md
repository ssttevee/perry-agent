# WI-022: Settings UI

- Status: in-progress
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

## Follow-ups
