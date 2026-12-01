# WI-116: check-all on macOS and Windows, the summary and the agent instructions

- Status: in-progress
- Wave: 34
- Depends on: 115
- Path: `scripts/check-all.sh`, `scripts/ci-check.sh`, `AGENTS.md`, `docs/executors.md`, `crates/perry-executor` (`doctor --dev`)
- Branch: ssttevee/three-os-checks

## Goal

See `docs/design-v8.md` section 6. An agent runs the Perry checks on Linux, macOS and Windows with three `run_on` calls in one turn and reads the result from the end of the output.

## Scope

- `scripts/check-all.sh`: use `CARGO_TARGET_DIR=$PERRY_CACHE_DIR/target` (and a separate dir for `ui/`) when `PERRY_CACHE_DIR` is set. Run on macOS and on Windows (Git Bash); skip the parts that do not apply with a clear message. Write a summary at the end: each step with pass, fail or skipped, and the failed tests. Keep `scripts/ci-check.sh` working.
- Find and fix the test failures on Windows and macOS. A test that cannot work on an OS gets `#[cfg]` with a reason. Fix real bugs; list each one in the log.
- `perry-executor doctor --dev`: check rustup, the pinned toolchains, Zig, Git Bash on Windows, Node.
- `docs/executors.md`: "Executors for Perry development" (setup on macOS and Windows).
- `AGENTS.md`: "Checks on three OSes" (local run, plus `run_on` with `os=macos` and `os=windows` in one turn; how to read the summary).

## Acceptance criteria

- `scripts/check-all.sh` passes on this Mac with `PERRY_CACHE_DIR` set, and on the Windows executor through `run_on` (orchestrator check, or give the exact steps).
- The summary is in the last 40 lines of the output.
- `scripts/check-all.sh` passes on Linux (GitHub CI).

## Log

## Follow-ups
