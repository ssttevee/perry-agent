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
