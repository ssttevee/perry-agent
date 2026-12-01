# WI-116: check-all on macOS and Windows, the summary and the agent instructions

- Status: done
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

What I did:

- `scripts/check-all.sh` now runs every step, also after a failure. It prints a summary at the end (from an `EXIT` trap, so also after an interrupt): one line for each step with `ok`, `FAILED` or `skipped`, the time, and the failed tests (at most 14 names, then a count). The summary has 40 lines or less (about 12 + 17 lines at most). The last line is `All checks passed.` or `N step(s) failed.` The exit code is 1 when a step failed. The test output stays in the log unchanged, so `scripts/ci-check.sh` still parses the `test ... FAILED` lines (it now also removes a `\r`). I checked this with a fake `cargo` that fails 32 tests.
- `PERRY_CACHE_DIR`: the root workspace uses `$PERRY_CACHE_DIR/target`, `ui/` uses `$PERRY_CACHE_DIR/ui-target`. A `CARGO_TARGET_DIR` that is set already wins for the root and `ui/` then uses `$CARGO_TARGET_DIR/ui`. On Windows the cache path goes through `cygpath -m`.
- Zig missing or of the wrong version: the ui steps `clippy`, `test` and `wasm` now show `FAILED` with the reason (before, the script stopped). `PERRY_SKIP_UI=1` shows them as `skipped`.
- Windows: `perry-git`, `perry-runner` and `perry-server` use `std::os::unix` and do not build on Windows (I checked with `cargo check --target x86_64-pc-windows-gnu`: `perry-protocol`, `perry-scheduler` and `perry-layers` build, `perry-git` fails; `ring` needs a C cross compiler, so I could not check `perry-executor` and `perry-client-core`). So on Windows the root steps use `--workspace --exclude perry-git --exclude perry-runner --exclude perry-server`, with a note in the output. The tests of `perry-executor` and `perry-layers` already have `#[cfg(unix)]` where they need it.
- `.gitattributes`: `*.sh text eol=lf`, so a Windows checkout with autocrlf does not break the scripts. `.gitignore`: `/.perry-cache`.
- `perry-executor doctor --dev`: rustup, the toolchains `stable` and `1.100.0` (constant `PINNED_TOOLCHAINS`, keep it in step with the two `rust-toolchain.toml` files), Zig 0.17, Node 20 or later, and on Windows Git Bash. It runs the tools in the shell of the executor, like `run_on` does. Unit tests cover the pure parts.
- Real bug fixed: on Windows the `shell` value was split at spaces, so `C:\Program Files\Git\bin\bash.exe` could not work. `exec::parse_shell_command` accepts a program in double quotes (with a test).
- Real bug (test timing) fixed: `a_running_executor_waits_for_its_exec_and_then_becomes_the_new_program` (crates/perry-executor/tests/upgrade.rs, WI-115) failed in one of three runs on this Mac. The first start of a new script took more than 30 s (log: 14 s between two starts of the script). I raised the wait to 120 s. This is a load effect of the machine (other children build at the same time), not a bug of the swap.
- `docs/executors.md`: "Executors for Perry development". `AGENTS.md`: "Checks on three OSes".

Checks on this Mac (macOS, aarch64):

- `PERRY_CACHE_DIR=$PWD/.perry-cache scripts/check-all.sh`: all steps `ok` (last run). Earlier runs failed only on flaky tests: `removes_only_old_checkouts`, `resize_and_limits`, `manage_servers_keeps_the_workspace_and_instance_groups`, and the upgrade test above.
- Without `PERRY_CACHE_DIR` (final script): all steps `ok` on the second run. The first run failed only on the flaky `removes_only_old_checkouts`.
- An interrupted run (for example a time limit of `run_on`) shows `INTERRUPT <step>` and `Interrupted: the checks did not finish.`, and the exit code is not 0.
- I did not touch the `mac` test executor.

What I did not do:

- I did not run anything on Windows or Linux. I did not add CI jobs.
- `ui:` steps on Windows are not verified (the desktop workflow builds `perry-desktop` on Windows with Zig, so I expect that they work).
- I installed a second Rust toolchain in `$HOME/.cache/perry-tools/rustup` (`RUSTUP_HOME`) for the Windows `cargo check`. The `rustup` self-update ran once and updated `~/.cargo/bin/rustup` to 1.29.3.

What the orchestrator must check (Windows executor; I expect `ok` for all steps except possibly `ui:`; send me the summary if a step fails):

1. On the Windows machine: `perry-executor doctor --dev`. Each tool must show `OK`. Git Bash needs the `shell` of `config.toml` like this: `shell = '"C:\Program Files\Git\bin\bash.exe" -lc'`.
2. `run_on` with `target=os=windows`, `timeout_s=7200`, command `scripts/check-all.sh`. The end of the output has the summary. The first run builds everything and takes long. Expected note at the start of the root steps: `on Windows the root steps skip perry-git, perry-runner and perry-server`.
3. Run the same command with `target=os=macos` and the local run on Linux in the same turn.

What the user must test: the same three-`run_on` turn from a Perry session, and that a failed step shows in the last lines of the result.

## Follow-ups

- CI: `ci.yml` has only a Linux job. A macOS job (`macos-15`) needs: Zig 0.17 for `aarch64-macos` (checksum from the download index), the Rust toolchains (rustup is installed), `PERRY_CACHE_DIR` set to a cached directory, and `scripts/ci-check.sh`. A Windows job (`windows-latest`) needs: Zig `x86_64-windows` (zip, with a checksum), the Visual Studio Build Tools (present on the runner), `defaults.run.shell: bash` (Git Bash), `git config --system core.longpaths true`, a short cache path, and the cache keys by OS. Expect a long first run on both.
- The server, runner and git crates (`perry-git`, `perry-runner`, `perry-server`) have no Windows build. If this must change, `perry-git` needs `cfg(unix)` code paths first.
- `perry-executor doctor --dev` lists Node as required, but `check-all.sh` does not need it. Make it advisory if that causes noise.
- `ci-check.sh` does not know the upgrade test flake. Add it to the flaky list if it shows in CI.
