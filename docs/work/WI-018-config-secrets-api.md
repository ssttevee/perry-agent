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

### Plan decisions

A Codex plan review (gpt-6.1-terra, high) gave the plan. The main decisions:

- Endpoints: `GET /config/global/files`, `GET /workspaces/{ws}/config/files` (list), and `GET|PUT|DELETE` on `.../files/{*path}`. `GET /workspaces/{ws}/secrets` (list), and `GET|PUT|DELETE` on `.../secrets/{name}`. No response has a secret value.
- Roles: the global layer (read and write) is for instance admins. The workspace layer: read for all members, write for owner, editor and admin (`ManageWorkspaceConfig`). Secrets: read and write for owner and admin (`ManageSecrets`). A stranger gets 404. A member with a low role gets 403. An archived workspace rejects writes.
- Layer paths: the server and the runner both validate paths (no empty part, `.`, `..`, absolute path, backslash or NUL). Both reject `auth.json` as the file name. The server also limits the sizes, and builds the whole candidate layer with `perry-layers` before it saves a file. So a conflict or a bad `settings.json` fails with 400 and nothing is saved.
- Secret names: `provider.<name>` is a pi provider API key. `git.<host>` is a git credential (value `user:password`, or only a token for the user `x-access-token`). Other names are rejected. `perry.*` is reserved: it is hidden from all reads and rejected on write and delete.
- One new runner message `sync_config` carries the full snapshot of both layers and the merged secrets. The runner applies it in one plan, so layers and secrets stay at the same revision, and stale files go away after a reconnect. The delta message `write_layers` stays. The plan proposed a separate secrets message. I chose one combined message because two messages can fail one by one.
- `auth.json`: Perry owns only the providers that it wrote. A runner file `.config/.perry-auth-owned.json` lists them. All other entries (for example OAuth) stay as they are, in `write_layers` and in `sync_config`.
- Git credentials: the runner writes `.config/git-credentials` (mode 0600, git credential-store format) and sets `credential.helper` for its git processes with `GIT_CONFIG_*` environment variables. The value never goes in an argument or a log.
- Push: `perry_server::layers::push_workspace` reads fresh state inside a per-workspace lock, and sends one `sync_config`. A global change calls `push_all`. A failed push does not roll back the database. The response has the header `x-perry-sync: pending`, and the next runner connect pushes again.

## Follow-ups
