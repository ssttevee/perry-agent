# WI-009: Server SQLite storage

- Status: in-progress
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

## Follow-ups
