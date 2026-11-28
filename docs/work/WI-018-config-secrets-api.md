# WI-018: Config layer and secrets API

- Status: in-progress
- Wave: 3
- Depends on: WI-005, WI-010, WI-012
- Path: `crates/perry-server`, `crates/perry-ui`
- Branch: `ssttevee/config-secrets-api`

## Goal

Edit the global and workspace layers and the secrets from the API and the UI, and push the changes to the runners (design section 10).

## Notes from earlier items

- WI-005: reject `auth.json` as a layer file name. The server generates it from secrets.
- WI-005: resource array entries with a glob or a `!`, `+` or `-` prefix are copied without change. Check how pi resolves them before the UI allows them.
- WI-002: add `GET /workspaces/{ws}/secrets` (list names, no values). `SecretInfo` exists in `perry-protocol`.
- WI-013: hide the reserved secret name `perry.runner_token` from the secrets API. Reject writes to names that start with `perry.`.
- Parallel items: WI-016 owns `src/scheduler/` and the schedule handlers. WI-018 owns the config and secrets handlers and the layer push. WI-021 owns `main.rs`, `src/app/` and the real `RunnerClient` adapter. A new `RunnerClient` trait method must have a default body that returns `RunnerError::Unavailable`, so that the parallel branches still build after the merge. The orchestrator connects the parts after the merges.
- Scope change: this item covers the server and the runner only. The UI for layers and secrets moves to WI-015.
- WI-012: there is no runner message to send provider keys or git credentials. Add one (small, additive protocol change) and the runner handler. The runner must write `auth.json` from it, and keep OAuth entries that Perry does not own.
- WI-012: `worktree_remove` has no `force`. Not in this item; leave it for WI-021.
- Expose a function that pushes all layers and secrets to one workspace runner (for example on runner connect). The orchestrator calls it from the app wiring.

## Acceptance criteria

- A change to a workspace layer file shows in the runner agent dir. A change to the global layer reaches all runners.

## Log

## Follow-ups
