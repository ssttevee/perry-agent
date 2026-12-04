# WI-145: "database is locked" during a large import

- Status: review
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

### Cause

- No transaction stays open across a runner call or file I/O. The import route (`api/imports.rs`, `run` at line 602, `make_worktree` at line 831) calls the runner between the database calls. Each call (`create_worktree`, `create_imported_session`) opens, writes and commits its own short transaction.
- The error is the deferred start. `insert_session` (`db/sessions.rs:93`) used `pool.begin()`. It reads (`SELECT workspace_id FROM projects`) and then writes. When another connection commits between the read and the write, SQLite gives `SQLITE_BUSY` (code 5) at once and does not call the busy handler.
- The long waits are not explained. The code shows no writer that holds the lock for 15 to 28 s. We think that many deferred writers fought for the lock, and that a slow disk or a checkpoint made each commit slow. We cannot prove this without data from the live server.

### What I did

- Added `Db::begin_write` (`db/mod.rs`). It calls `pool.begin_with("BEGIN IMMEDIATE")`. All 24 former `pool.begin()` call sites in `db/` use it now. No `pool.begin()` call remains.
- Raised the busy timeout from 5 s to 30 s (`BUSY_TIMEOUT` in `db/mod.rs`). A write is a few statements, so a wait is normally a few milliseconds. A failed write in the middle of an import is worse than a late write, because the route must undo its work. A wait near 30 s shows a bug, and the `slow statement` log shows it.
- Checked the other long writers. The executor heartbeat (`touch_executor`) and `touch_user` are single statements. The scheduler claim has a short transaction. None holds a transaction over an `await` on a runner call.
- Added tests in `db/tests.rs` with a file database in a temporary folder:
  - `begin_write_takes_the_write_lock_at_once`: a second connection with no busy timeout cannot start a write transaction. A deferred start would pass this check, so the test fails for it.
  - `a_read_then_write_transaction_waits_for_another_writer`: a session create waits for a held write lock and then succeeds.
  - `imports_succeed_while_other_connections_write_in_a_loop`: 60 worktree and imported session creates run while three connections write in a loop. No call fails.
  - `the_busy_timeout_is_long_enough_for_a_queue_of_writers`.

### What I did not do

- I did not find what holds the lock for 15 to 28 s. I did not add timing logs for the pool acquire, the transaction start and the commit.
- I did not change the small `secrets_key.rs` database (5 s timeout). It has one writer.
- I did not check the live server. The acceptance test on the live server is open.
- No schema change was needed.

### Decisions

- 30 s fits the longest legal write with a large margin. The pool has 8 connections. A queue of 8 writers at a few milliseconds each cannot reach it.
- Slow statements that remain: none are known from tests. The live log after the next large import must show them.

### Review

- Codex found one problem: the wait test did not prove that the writer reached the lock before the holder committed. I added a start signal to that test and the `begin_write_takes_the_write_lock_at_once` test.

### Orchestrator checks after the merge

- `main` at `417c3cba` (WI-145 to WI-148 and WI-151 merged): `scripts/check-all.sh` on Linux (11 steps) and Windows (10 steps) ok. macOS ok on the branch.

## Follow-ups

- Add timing logs for the pool acquire, the `BEGIN IMMEDIATE` wait and the commit, to find the cause of the long waits on the live server.
- Run the 165-thread import on the live server and read the `slow statement` lines.
- Check the disk and the WAL size on the live server (`PRAGMA wal_checkpoint`) if waits of more than 1 s remain.
