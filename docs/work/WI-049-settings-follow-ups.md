# WI-049: Settings follow-ups

- Status: done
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

### Code review (codex/gpt-6.1-terra, high) and result

Fixed:

1. P1: a file that was deleted and made again could get an old revision back, so a stale `If-Match` passed. Each config write now takes the next value of the table `revision_counter` (migration `0009`), in one transaction. A revision is never used twice. Test: a deleted and recreated file rejects all old revisions.
2. P2: a conflict on a new file could not be solved with Reload. Reload now turns the new-file editor into the editor of the existing file (`Editor::adopt_existing`). The text stays, and the next save replaces the file. GPUI test extended.
3. P2: after a reload found that the file was deleted, the save was unconditional. The editor now has `recreate`: the save uses create-only (`If-None-Match: *`). If someone made the file again, the save gets a 412 and the conflict flow starts. Model test added.

### What I did

- Server: `GET /users?query=` (admins and owners of a workspace, public fields, at most 20, escaped `LIKE`, empty query gives an empty list). Config files and schedules have `revision`. `PUT` of a config file and `PATCH` of a schedule take `If-Match: <revision>`. A config `PUT` also takes `If-None-Match: *`. A mismatch gives 412 `precondition_failed`. The schedule revision is a new column `edit_revision`, so scheduler commits do not change it. Migration `0009`. The wire format is in `crates/perry-protocol/README.md`. Protocol version constants are unchanged.
- Client core: `ConfigWrite` (`Any`, `Create`, `Replace`), `update_schedule(.., revision)`, `search_users`, `Error::is_precondition_failed`. The store applies `schedule_run` into a run cache for each server and schedule (`Change::ScheduleRuns`, `live_schedule_runs`). History answers are merged in the store, so an event that comes during the call is kept, and an old event does not replace a newer state.
- UI: the five sections use `section_card` and `settings_row`. Add member searches by name or email (a pasted user ID still works). The secret input is masked (`*` for each byte, copy and cut off) with an eye button (Lucide `eye` and `eye-off`), and it is cleared when the user leaves the section, goes back to the list or loses the right. The config editor and the schedule form show "Changed by someone else" with a Reload button and keep the user text. The run history shows live runs and reloads after a reconnect.
- Fixture: revisions, 412, the user lookup, `change_config_file`, `change_schedule` and `push_run`.
- Tests: 5 server tests (`tests/revisions_api.rs`), client core tests for the headers, the 412 error and the run merge, 6 new GPUI tests and 2 model tests.
- Checks: `scripts/check-all.sh` and `ui/web/build-web.sh release` pass.

### Not done and decisions

- `If-Match` is optional. A missing header is an unconditional write (old clients and the parallel items keep working). The UI always sends it. A 428 for a missing header is a later choice.
- Reload after a schedule conflict refills the form with the server version, so the draft is dropped at that point (by the user's choice). The form does not merge fields.
- The fixture keeps a revision for each file, not a global counter, so it can give an old number back after a delete.
- The masked input draws one `*` for each byte, so a non-ASCII character shows as 2 to 4 stars.
- Not checked by eye in a window. The orchestrator checks the UI in Chrome after the merge.
- The test `a_list_that_was_made_before_an_event_does_not_remove_the_new_session` (`perry-client-core/tests/rev.rs`) is flaky on `main` too (it failed 2 of 4 runs at `f51635e`: timeout "reconnect"). I did not change it.

## Follow-ups

- Fix the flaky `rev.rs` test above (WI-044 code).
- A 428 for a missing `If-Match` once all clients send it (WI-050 uses the schedule revision for git checks).
- `If-Match` for config file `DELETE`, and for the project and member `PATCH` calls.
- UI: edit a project (name, default branch) and restore an archived project; "Leave workspace"; keep a schedule form draft when the user leaves the section (from WI-022, still open).
- Secret names for an archived workspace (read-only) (from WI-022, still open).
