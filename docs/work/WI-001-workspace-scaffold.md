# WI-001: Cargo workspace scaffold

- Status: done
- Wave: 0
- Depends on: –
- Path: `Cargo.toml`, `crates/*`
- Branch: main

## Goal

Create the Cargo workspace and empty crates, so that wave 1 items can work in parallel without edits to the root `Cargo.toml`.

## Acceptance criteria

- `cargo build`, `cargo clippy --all-targets -- -D warnings` and `cargo test` pass.
- Crates: `perry-protocol`, `perry-runner`, `perry-git`, `perry-layers`, `perry-scheduler`, `perry-server`, `perry-client-core`.

## Log

- 2026-11-28: The orchestrator created the scaffold. The UI crates and apps come in WI-015 and WI-017, because they pin a Zed git revision.

## Follow-ups

- None.
