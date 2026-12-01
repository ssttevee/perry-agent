# Agent instructions for Perry

Read `docs/design.md` before you change code. Read your work item in `docs/work/` before you start it.

## Writing style

Write all prose in ASD-STE100 Simplified Technical English. This applies to docs, comments, commit messages and work item notes. Use short sentences, active voice and simple tenses. Do not apply this to code or identifiers.

## Repository rules

- The root `Cargo.toml` lists all workspace members and shared settings. Do not edit it in a work item unless the work item says so. Put dependencies in the `Cargo.toml` of your crate, with exact minor versions (for example `tokio = { version = "1.49", features = [...] }`).
- Use the Rust 2024 edition and the stable toolchain. The UI workspace in `ui/` pins Rust 1.100.0, because the pinned Zed revision needs it. `ui/` is a separate Cargo workspace; do not add UI crates to the root workspace.
- Libraries use `thiserror`. Binaries can use `anyhow`. Use `tracing` for logs.
- Every crate must pass `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings` and `cargo test`.
- Tests must not need network access, an LLM key or a global `pi` install. Use a fake pi script for pi tests. Put live tests behind an env var (for example `PERRY_PI_BIN`) and mark them `#[ignore]`.
- Do not install tools globally. Use a local directory (for example `npm install --prefix`) when you need pi.

## Database migrations

A self-update (design v8, section 7) can roll back to the old server. The old server must work with the database of the new version for one version. So follow these rules:

- Add tables and columns. Do not remove or rename a table or a column in the same version that stops using it. Remove it in a later version.
- A new column must have a default value or allow `NULL`, so that the old server can insert rows.
- Do not change the meaning of an existing column. Add a new column.
- A new migration file gets the number of its work item (for example `0114_updates.sql`), so parallel work items do not clash.
- An update that is rolled back also restores the database copy `perry.db.pre-<update id>`. The writes of the seconds between the copy and the rollback are lost. This is accepted.

## Checks on three OSes

Perry must work on Linux, macOS and Windows. Before you finish a work item that changes code, run `scripts/check-all.sh` on all three.

1. Run `scripts/check-all.sh` in your workspace (Linux). It runs fmt, clippy and tests of both workspaces, and the wasm check.
2. In the same turn, call `run_on` two times, one for `os=macos` and one for `os=windows`. Use the command `scripts/check-all.sh`. Set `timeout_s` to 7200. A cold build takes a long time; a warm cache is much faster.
3. The executor sets `PERRY_CACHE_DIR`. The script keeps the build output there, so the next run is fast. Do not change this variable.
4. Read the end of each result. The summary is in the last 40 lines. Each step shows `ok`, `FAILED` or `skipped`. A line `Failed tests:` names each failed test. The last line is `All checks passed.` or `N step(s) failed.`
5. The script runs all steps. A failure in one step does not hide the next steps.
6. Fix real failures. A test that cannot work on one OS gets `#[cfg]` with a comment that gives the reason. Do not skip a test only because it is flaky.
7. Run `scripts/check-all.sh` again on the OS that failed. Use `PERRY_SKIP_UI=1` only when Zig is not available, and say so in the log.

If an executor misses a tool, run `perry-executor doctor --dev` on it with `run_on`. See `docs/executors.md`.

## Commits

- Commit often. Make each commit one logical change that builds.
- Message format: `<scope>: <imperative summary>` in 72 characters or less, for example `runner: add pi process supervisor`. Add a short body only when the reason is not clear from the summary.
- Scope is the crate name without `perry-` (`protocol`, `runner`, `server`, `ui`, `desktop`, `web`, ...), or `docs`, `docker`, `build`, `spike`.

## Work items

- Work items live in `docs/work/WI-NNN-<slug>.md`. The index is `docs/work/README.md`.
- When you start an item, set `Status: in-progress` and the `Branch:` field.
- When you finish, set `Status: done` (or `review` if open findings remain), and add notes to the `## Log` section: what you did, what you did not do, and the follow-up items.
- If you find new work, add it to the `## Follow-ups` section of your item. Do not create new item files. The orchestrator does that.
