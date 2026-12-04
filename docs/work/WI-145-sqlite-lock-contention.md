# WI-145: "database is locked" during a large import

- Status: in-progress
- Wave: 47
- Depends on: –
- Path: `crates/perry-server/src/db/` (`mod.rs` pool options, all `pool.begin()` call sites, `sessions.rs` `create_imported_session`), `crates/perry-server/src/api/imports.rs`
- Branch: `ssttevee/sqlite-lock-contention`

## Goal

The live import of 165 threads (2026-12-04, dev.14) failed with 500. The server log:

```
WARN sqlx::query: slow statement ... "SELECT workspace_id FROM projects WHERE id = ?" elapsed=27.6s
WARN sqlx::query: slow statement ... "SELECT * FROM schedule_runs WHERE finished_at IS NULL ..." elapsed=15.8s
ERROR perry_server::api::error: internal error cause=database error: ... (code: 5) database is locked
WARN sqlx::query: slow statement ... "UPDATE executors SET last_seen_at = ? WHERE id = ?" elapsed=15.2s
```

A second try of the same upload worked. So two problems exist:

1. Something holds the write lock of the database for many seconds during an import, so other statements wait (15 to 28 s).
2. A statement then fails with `SQLITE_BUSY` instead of a wait. The pool uses WAL and `busy_timeout(5 s)`, and all write transactions start with `pool.begin()` (a `DEFERRED` transaction). A deferred transaction that reads and then writes gets `SQLITE_BUSY` at once when another connection holds the write lock: the busy timeout does not apply to that upgrade.

## Scope

1. Find what holds the write lock during an import. Check whether a transaction stays open while the route waits for the runner (staging, `Commit`, `CommitLinked`) or does other slow work. No transaction may span a runner call or file I/O.
2. Start each write transaction with `BEGIN IMMEDIATE` (sqlx `begin_with` or the equivalent), so a writer waits with the busy timeout instead of a failed upgrade. Check all `pool.begin()` call sites.
3. Choose a busy timeout that fits the longest legal write (for example 15 to 30 s), and write the reason.
4. Check the other long writers (the scheduler, the executor heartbeat) for the same pattern.
5. Tests: a deferred read-then-write that collides with another writer now waits and succeeds; an import while another connection writes in a loop succeeds. Use a file database in a temporary folder, not `:memory:`, for the lock tests.
6. Log the slow statements that remain after the fix in the work item.

## Acceptance criteria

- `scripts/check-all.sh` passes on Linux, macOS and Windows.
- On the live server, an import of the same size works on the first try.

## Log
