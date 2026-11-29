# WI-049: Settings follow-ups

- Status: in-progress
- Wave: 12
- Depends on: WI-043
- Path: `crates/perry-protocol`, `crates/perry-server`, `crates/perry-client-core`, `ui/perry-ui` (`views/settings/`, `model/settings.rs`), `ui/fixture`
- Branch: ssttevee/settings-follow-ups

## Goal

Do the settings row of `docs/design-v3.md` section 7.

## Scope

- Rebuild the rows of Members, Projects, Schedules, Config files and Secrets with the settings row and card layout of WI-033.
- `GET /users?query=` (instance admins, and owners of a workspace for "Add member"): a search by name or email. The "Add member" form uses it.
- Masked secret input (show and hide).
- Conditional writes: config files and schedules get a `revision`; `PUT`/`PATCH` with `If-Match: <revision>` answers 412 on a mismatch; the UI shows "changed by someone else" and offers a reload. Migration `0009`. This item owns the schedule revisions and the schedule `PATCH` check (WI-050 does not change them).
- The client store applies the `schedule_run` WebSocket event, and the schedules section shows new runs at once.

## Acceptance criteria

- Server tests: user lookup rights, the 412 path, revisions.
- GPUI tests: the new rows, add a member through the lookup, masked secret toggle, the conflict message, a live run row.
- Root and `ui/` pass fmt, clippy and tests.

## Log

### Plan (codex/gpt-6.1-terra, high)

1. User lookup: `Db::search_users` (name and email, escaped wildcards, limit, stable order). `GET /users?query=` for admins and for owners of at least one workspace. Empty query gives an empty list. Typed call in client core. The add-member form selects a user from the result and ignores stale answers.
2. Conditional writes: migration `0009` adds `config_files.revision`. `revision` is a decimal integer in the JSON of `ConfigFile` and `Schedule` and in `If-Match`. 400 for a bad header, 412 for a mismatch. `If-Match: *` on a new config file means "create only". The write is atomic (conditional SQL), and the config layer lock covers the check and the write.
3. UI conflicts: client core keeps 412 as its own error. The editor and the schedule form keep the revision of the loaded object, and show "Changed by someone else" with a Reload action. Unsaved text stays. The fixture applies the same rules.
4. Live runs: the client store applies `schedule_run` into a run cache (by server and schedule), upserts by run ID, and sends a change. The schedules section merges a history answer with newer events.
5. Rows: `section_card` and `settings_row` in the five views. Masked input mode with the real value kept. Lucide `eye` and `eye-off` icons. Secrets are masked by default and cleared when the user leaves the section.
6. Tests: server (lookup rights, search, revisions, 412, races), client core, GPUI (rows, lookup, mask, conflict, live run).

### Decisions that differ from the plan

- Schedules get a new column `edit_revision` in migration `0009`. The existing `revision` column counts scheduler commits too, and each tick would give a false 412 to an open form. `Schedule.revision` on the wire is `edit_revision`.
- `If-Match` is optional (a missing header means an unconditional write). A required header (428) would break old clients and the parallel items. The UI always sends it.
