# WI-009: Server SQLite storage

- Status: done
- Wave: 1
- Depends on: WI-001
- Path: `crates/perry-server` (module `db` only)
- Branch: `ssttevee/server-sqlite-storage`

## Goal

Create the SQLite schema and a typed data access layer for the server (design section 5).

## Scope

- `sqlx` with SQLite, WAL mode, foreign keys on, embedded migrations (`sqlx::migrate!`). Use the runtime query API or offline-checked macros; do not require a live database at build time.
- Migrations for all tables in design section 5, with indexes for the main lookups (sessions by workspace and project, schedules by `next_run_at`, members by user).
- Repository functions for each table: create, get, list with filters, update, archive or delete.
- Access checks as functions: `member_role(user, workspace)`, `can(user, action, workspace)` from the table in design section 7.
- Secret values are encrypted at rest with a key from config (`secrets_key`, 32 bytes). Use an AEAD (for example `chacha20poly1305`).
- Local model structs in the `db` module. Mapping to `perry-protocol` types happens in WI-010.

## Out of scope

- HTTP handlers (WI-010). Auth flows (WI-011).

## Acceptance criteria

- Tests on an in-memory or temp SQLite database for each repository and for the access rules.
- Migrations run twice without error.

## Log

### What I did

- Added `crates/perry-server/src/db/` and `migrations/0001_init.sql`. All tables of design section 5 exist, with CHECK enums, indexes and ON DELETE rules.
- `Db` holds a `sqlx` pool and the secrets key. `Db::open` (file, WAL, foreign keys on) and `Db::open_memory` (tests). `Db::migrate` uses `sqlx::migrate!`. It is safe to run twice.
- Repositories are methods on `Db`, one file per table group: users and tokens, workspaces and members, projects and worktrees, sessions and prompts, schedules and runs, config files and secrets.
- Queries use the runtime API. The build needs no database.
- `member_role` and `can` follow design section 7. `Action` and `role_allows` are public.
- Secrets use XChaCha20-Poly1305. Format: `version || 24-byte nonce || ciphertext`. The associated data binds the secret ID, scope, owner and name. A copied or renamed row fails to decrypt.
- 20 tests. Result: `cargo fmt --check`, `cargo clippy -p perry-server --all-targets -- -D warnings` and `cargo test -p perry-server` all pass.

### Plan review (codex gpt-6.1-terra) and decisions

- Accepted: TEXT IDs and fixed-format times, RESTRICT for user references, CASCADE for owned rows, partial unique indexes for config and secrets, an owner check for the polymorphic `secrets.owner_id`, XChaCha20 with AAD, three-state update fields, `claim_schedule_run` as an atomic compare-and-swap, typed enums.
- Accepted with changes: workspace, project and session checks are in transactions, not composite foreign keys (simpler migrations).
- Declined: `runner_state` and run `outcome` stay free text. WI-013 and WI-016 define the values. `uuid` and `chrono` are used by hand, not through sqlx features.
- `member_role` returns the real membership role. An instance admin gets `None` when not a member. `can` applies the admin rule.
- `workspaces.owner_id` is the creating owner and never changes. Current owners are the members with role `owner`. The last owner cannot leave or be demoted or deleted.
- Triggers delete the secrets of a deleted workspace or user, because one column cannot hold two foreign keys.

### Code review (codex gpt-6.1-terra) and result

- Fixed: deleting a user who is the last owner member of a workspace left the workspace without an owner. `delete_user` now returns `Conflict`.
- Fixed: a session could link to a schedule run of another workspace or project. `create_session`, `set_session_schedule_run` and `update_schedule_run` now check both ends.
- Fixed: `can(admin, <workspace action>, None)` returned true. It now returns false.
- Fixed (partly): added `get_session_prompt` and `delete_schedule_run`. Declined: update and delete of single prompts. Prompts are an append-only audit record. Deleting a session deletes its prompts.
- Added tests for each fix. No second review: the fixes were small.

### Not done

- Pagination only exists for session lists and schedule run lists.
- No key rotation tool for `secrets_key`.
- The first commit of the item (`d6cf920`) does not build alone: `mod.rs` names the `tests` module that the next commit adds. The head builds.

## Follow-ups

- WI-013: define the values of `workspaces.runner_state` and add a CHECK if wanted.
- WI-016: define the values of `schedule_runs.outcome`. Use `claim_schedule_run` for the due loop. Link a session and a run in this order: claim the run, create the session with `schedule_run_id`, then call `update_schedule_run` with `session_id`.
- WI-010: add an API for workspace owner transfer if needed (`owner_id` never changes in this layer).
- WI-011: store a hash of the token, never the raw token. `get_api_token_by_hash` does not check `expires_at`.
- Design: section 5 does not define `runner_state` values, run outcomes, a last-owner rule or secret key rotation. Add them to `docs/design.md`.
- Add a key rotation command for `secrets_key` (re-encrypt all rows).
- Config: the server config must pass `secrets_key` as 32 bytes (`SecretsKey::from_slice`) or 64 hex characters (`SecretsKey::from_hex`).
