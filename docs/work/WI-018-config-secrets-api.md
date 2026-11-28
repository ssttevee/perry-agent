# WI-018: Config layer and secrets API

- Status: done
- Wave: 3
- Depends on: WI-005, WI-010, WI-012
- Path: `crates/perry-server`, `crates/perry-runner`, `crates/perry-layers`, `crates/perry-protocol`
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

### What I did

- `perry-layers`: `Secrets.preserved` keeps `auth.json` entries that Perry does not own.
- `perry-protocol`: new `ServerToRunner::SyncConfig {id, layers, secrets}`, `RunnerSecrets` and `GitCredential` (`Debug` hides the values). README updated.
- `perry-runner`: `layer_ops::sync_config`, `daemon/secret_ops.rs` (owner list, git credential file, safe file write), a `RunnerClient::sync_config` method, and the `conn.rs` handler. The runner git processes use the credential file. `write_layers` now keeps all unowned `auth.json` entries and rejects `auth.json` as a layer path.
- `perry-server`: module `layers` (`rules`, `push_workspace`, `push_all`, `lock_layer`, `check_candidate`), `RunnerClient::sync_config` (default body returns `Unavailable`), a `FakeRunner` that records `Call::SyncConfig`, handlers `api/config.rs` and `api/secrets.rs`, and the route lines. Dependency `perry-layers` added to `perry-server`. A small `pub mod layers;` line in `lib.rs`.
- Tests: `perry-server/tests/config_api.rs` (roles, paths, sizes, secrets, reserved names, push content, failures, order, concurrency), `perry-runner/tests/secrets.rs`, a wire test, and a layers test.

### Wiring notes for WI-021 and the orchestrator

- The real `RunnerClient` adapter must implement `sync_config(workspace, layers, secrets)`. Call `perry_runner::client::RunnerClient::sync_config` (the WI-012 client). Without it, every push returns `Unavailable`.
- Call `perry_server::layers::push_workspace(&db, runner.as_ref(), workspace_id)` each time a runner connects (on `ClientEvent::Connected`), before the server starts sessions. The API handlers already call it after each change. A push is safe to repeat.
- Call `perry_server::layers::push_all` after any other change of the global layer. The global handlers already do it.
- A failed push does not fail the request. The response header `x-perry-sync` is `ok` or `pending`. The orchestrator may retry `push_workspace` on a timer for a workspace that stays connected after a `Timeout` or `Rejected` error.
- Secret names: `provider.<name>` (API key for `auth.json`) and `git.<host>` (`user:password` or a token). WI-015 must show this naming in the UI.

### Review findings

A Codex review (gpt-6.1-terra, high) gave three findings. I fixed all of them.

- High: a failed sync could claim an OAuth entry and delete it at the next sync. Fixed: the runner claims a name that has an unowned entry only after the apply works. Test: `a_failed_sync_does_not_claim_an_oauth_entry`.
- High: two parallel writes could save paths that conflict (`skills/foo` and `skills/foo/bar`). Fixed: `lock_layer` holds a lock from the check to the save. Test: `concurrent_conflicting_writes_cannot_both_succeed`.
- Medium: the server accepted `git.foo_bar` but the runner rejected the host. Fixed: the server uses the same host rule (lower case letters, digits, dot, hyphen).

### Test results

`cargo fmt --check`, `cargo clippy --workspace --all-targets --all-features -- -D warnings` and `cargo test --workspace --all-features` all pass.

### What I did not do

- No UI (moved to WI-015).
- No API for global secrets. The push merges global secret rows if they exist, but nothing writes them.
- Git credentials work for runner git operations only. Git that a pi session runs does not use the credential file.

## Follow-ups

- WI-021: implement `RunnerClient::sync_config` in the real adapter and call `push_workspace` on runner connect (see wiring notes).
- Global secrets API (`/config/global/secrets/...`, admin only), if wanted.
- Pi sessions: give the pi process the git `credential.helper` environment (`GIT_CONFIG_*`, see `secret_ops::git_env`) so that git in a session uses the credentials. SSH deploy keys are not supported.
- Sync state: a retry timer or a stored "pending" flag per workspace. Now only the `x-perry-sync` header and the connect push exist.
- Design section 14: add the list endpoints, the `sync_config` message, the secret naming and the `x-perry-sync` header.
- A secret row that cannot be decrypted makes every push of its workspace fail (`PushError::Secret`). Consider a report to the admin.
- Resource array entries with a glob or a `!`, `+` or `-` prefix (WI-005 note): the layer API accepts any `settings.json`. Check how pi resolves them before WI-015 offers them.
- A user-scope secret (`SecretScope::User`) is not used yet.
