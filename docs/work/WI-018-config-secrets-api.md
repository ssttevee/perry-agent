# WI-018: Config layer and secrets API

- Status: todo
- Wave: 3
- Depends on: WI-005, WI-010, WI-012
- Path: `crates/perry-server`, `crates/perry-ui`
- Branch: –

## Goal

Edit the global and workspace layers and the secrets from the API and the UI, and push the changes to the runners (design section 10).

## Notes from earlier items

- WI-005: reject `auth.json` as a layer file name. The server generates it from secrets.
- WI-005: resource array entries with a glob or a `!`, `+` or `-` prefix are copied without change. Check how pi resolves them before the UI allows them.
- WI-002: add `GET /workspaces/{ws}/secrets` (list names, no values). `SecretInfo` exists in `perry-protocol`.
- WI-013: hide the reserved secret name `perry.runner_token` from the secrets API. Reject writes to names that start with `perry.`.

## Acceptance criteria

- A change to a workspace layer file shows in the runner agent dir. A change to the global layer reaches all runners.

## Log

## Follow-ups
