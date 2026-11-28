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

## Commits

- Commit often. Make each commit one logical change that builds.
- Message format: `<scope>: <imperative summary>` in 72 characters or less, for example `runner: add pi process supervisor`. Add a short body only when the reason is not clear from the summary.
- Scope is the crate name without `perry-` (`protocol`, `runner`, `server`, `ui`, `desktop`, `web`, ...), or `docs`, `docker`, `build`, `spike`.

## Work items

- Work items live in `docs/work/WI-NNN-<slug>.md`. The index is `docs/work/README.md`.
- When you start an item, set `Status: in-progress` and the `Branch:` field.
- When you finish, set `Status: done` (or `review` if open findings remain), and add notes to the `## Log` section: what you did, what you did not do, and the follow-up items.
- If you find new work, add it to the `## Follow-ups` section of your item. Do not create new item files. The orchestrator does that.
