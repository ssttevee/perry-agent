# WI-150: Environment settings: settings pages

- Status: in-progress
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
