# WI-115: Executor upgrade, protocol range and the cache dir

- Status: done
- Wave: 33
- Depends on: —
- Path: `crates/perry-executor`, `crates/perry-protocol` (executor protocol range), `crates/perry-server` (executor connection check), `docs/executors.md`
- Branch: ssttevee/executor-upgrade

## Goal

See `docs/design-v8.md` sections 6 (item 1) and 8. An executor can replace itself with a new program. The server and the executor accept a range of protocol versions. Commands on an executor share a warm cache for each workspace.

## Scope

- `perry-executor upgrade --binary <path>` and `--release <version>` (download from the GitHub release, check `SHA256SUMS`). Check the new program with `--version` first. Swap when no command runs; a running executor gets the request through a file or a local signal, so that `upgrade` can run inside a `run_on` command. Linux and macOS: `exec` with the same arguments. Windows: rename the running `.exe` to `.old`, move the new one in, start it and exit; the next start deletes `.old`. Check that the installed services (systemd, launchd, Scheduled Task) keep working.
- Protocol range: `EXECUTOR_PROTOCOL_MIN` and `EXECUTOR_PROTOCOL_VERSION`. The server accepts the range; the executor accepts the same range for the server. Document the two-step rule in `crates/perry-protocol`.
- `PERRY_CACHE_DIR=<root>/cache/<workspace id>` for each command. `doctor` shows the cache size. `uninstall --purge` removes it.
- `docs/executors.md`: upgrade.

## Acceptance criteria

- Tests: upgrade with a good and a bad program, the wait while a command runs, the Windows rename steps (unit test of the steps), the protocol range on both sides, the cache dir in the command environment.
- On this Mac: `run_on` a build of the executor, then `perry-executor upgrade --binary`, and the executor comes back with the new build (orchestrator check).
- `scripts/check-all.sh` passes.

## Log

### What was done

- Protocol: `EXECUTOR_PROTOCOL_MIN` (1), `protocol_supported()` and the two-step rule in `crates/perry-protocol/src/executor.rs`. The server accepts the range (`executor_conn.rs`). `hello_ack` has a new optional field `protocol` (the server sends it; a missing field means 1). The executor checks it with `conn::check_server_protocol`.
- `perry-executor upgrade --binary <path> | --release <version>` (`upgrade.rs`, `release.rs`, `main.rs`):
  - The new program is copied to `<exe>.new-<pid>-<time>` (`<stem>.new-<tag>.<ext>` on Windows), then checked with `--version`. A failure deletes the copy and changes nothing.
  - A release comes from `<base>/v<version>/` (`PERRY_EXECUTOR_RELEASE_URL` or the hidden `--release-url`, default the GitHub release). `SHA256SUMS` decides before anything is unpacked. Unpacking uses the system `tar` (also reads zip on Windows 10 and later). No new crate except `sha2`.
  - A running executor holds the run lock. `upgrade` then writes `<root>/upgrade-request.json` and returns at once, so it works inside `run_on`. `run` polls the file every 0.5 s, closes a gate (new execs get the error `executor_upgrading`), waits for the running execs, waits 1 s for the last messages, and swaps.
  - One `upgrade` runs at a time (`<root>/upgrade.lock`). A new request replaces the old one and deletes its staged file. After staging, `upgrade` looks at the run lock again, so a stopped executor does not leave a request.
  - Unix: save the old program as `.old` (hard link), rename the new one over the installed file, and `exec` with the same arguments (same PID; the lock file is close-on-exec). If `exec` fails, the old program comes back. Windows: `windows_swap` renames to `.old`, moves the new file in, starts it, exits. The old process keeps the run lock until the new one starts; the new one waits for the lock (`PERRY_EXECUTOR_UPGRADE=1`). A failed start puts the old file back. The next `run` start deletes `.old`.
  - Without a running executor, `upgrade` swaps the files directly.
  - `run` writes `<root>/executor.exe-path`, so that `upgrade` replaces the right file even when started from another copy. `--target` overrides.
- `PERRY_CACHE_DIR=<root>/cache/<workspace id>` for each exec command (`job.rs`, `exec.rs`). `doctor` prints a `cache` line with the size. `uninstall --purge` removes `<root>/cache`.
- `docs/executors.md`: sections "Upgrade an executor" and "Caches".
- Tests: unit tests in `upgrade.rs`, `release.rs`, `doctor.rs`, `install.rs`, `conn.rs`; `tests/upgrade.rs` (a real executor process swaps after its exec, a bad program, offline swap, release download from a local HTTP server, wrong checksum, missing entry); the cache dir test in `tests/executor.rs`; the range tests in `wire.rs` and `perry-server/tests/executors.rs`.

### What was not done

- Open terminals are not waited for. They end at the swap (the connection restarts). Only execs delay the swap.
- No test on a real Windows machine. The Windows steps have a unit test of the renames (it runs on all systems), but the spawn, the Scheduled Task behavior and the `.old` cleanup on a real `.exe` are not tested.
- `--release` was not run against the real GitHub release (no network in tests).
- `check-all.sh` does not use `PERRY_CACHE_DIR` yet. That is WI-116.
- A checksum from the same release detects damage. It does not prove that the release is genuine.

### For the orchestrator to check

The executor on this Mac was not touched. Steps for the live check (use the build of this branch; do not use the installed program to build):

1. Build: `cargo build --release -p perry-executor` (on the executor itself, with `run_on`, or locally).
2. Find the installed program: the path in the launchd plist of the Perry executor service (`ProgramArguments`). Call it `$EXE`.
3. Note the old version: `$EXE --version`, and the PID of the service (`launchctl list | grep perry`).
4. Run (as `run_on` on this executor, or in a shell with the same `PERRY_EXECUTOR_HOME`): `$EXE upgrade --binary <path to the new build>`. Expected: "The new program (<version>) works. The running executor swaps ...".
5. After a few seconds: `$EXE --version` shows the new build, the PID is the same, the Executors page shows the runner online again, and `$EXE doctor` shows a `cache` line.
6. For the full loop, send `upgrade` inside a `run_on` command. The command must end first. Then the swap follows.
7. Also check that a command now has `PERRY_CACHE_DIR` (`run_on` with `echo $PERRY_CACHE_DIR`).
8. Check that the launchd service still runs the program after a restart of the job (`launchctl kickstart -k`).

### For the user to test

- On a Windows executor: `perry-executor upgrade --binary <new .exe>` while the Scheduled Task runs. Check that the executor comes back online with the new version, that `perry-executor.exe.old` goes at the next start, and that a Task restart still works. Task Scheduler may stop child processes when the task ends; if the new program does not stay up, report it (follow-up below).
- `perry-executor upgrade --release 0.0.1` on macOS and Linux against the real GitHub release.

### Orchestrator check (2026-12-01)

- On this Mac, a release build ran as the executor `mac` from a scratch copy (`PERRY_EXECUTOR_HOME` = the test root), against the live server (old code, protocol 1 only). It connected with protocol 1.
- `upgrade --binary target/debug/perry-executor` on the running executor: the swap came 1 s later, the process id stayed the same (36287), the installed file got the hash of the new build, `.old` was removed, and the executor connected again 0.6 s after the swap.
- Not checked yet: the upgrade from inside a `run_on` command and `PERRY_CACHE_DIR` in a command. They need an agent session; do them in WI-116 or WI-117.

### Test fix

The test `a_running_executor_waits_for_its_exec_and_then_becomes_the_new_program` failed with "timeout while waiting for the new program". I could not find a bug in the executor. I changed no code.

- The in-process `exec` idea is wrong. The new program starts in the executor process. This process is a child of the test process. A failed `exec` in `a_failed_exec_puts_the_old_program_back` can change the signal state of the test process only. A child that `Command` starts gets a clean signal state.
- The run does not depend on the test order. I ran the whole file 17 times on this Mac. The test passed each time. This includes a run with `--nocapture` and a time measure.
- The measure: the time from "upgrading to 9.9.9" to the marker file was 1.1 s, 1.5 s, 1.6 s, 1.8 s, 1.1 s and one time 7.3 s. The swap itself adds a fixed grace of 1 s. The load average of the Mac was 49 at that time, because other worktrees ran builds and browsers.
- So the start of the new program (a freshly written shell script, then `exec sleep`) is slow under load, and the time changes a lot from run to run. The macOS scan of a new file (syspolicyd, XProtect) is a likely part of it. With a heavier load, the 30 s limit of `wait_for` is too short. The runs that took 35 s match this.
- The production code is not affected. The swap does what it must do: the log shows `upgrading to 9.9.9`, then the process becomes the new program. A late start of the new program does not lose data, and the old program does not run after the `exec`.
- The fix is a longer wait in `wait_for` (the WI-116 branch sets it to 120 s). I did not change it here, to avoid a merge conflict.

## Follow-ups

- Windows: confirm that the Scheduled Task keeps the process that the old one starts. If it does not, use `schtasks /End` and `/Run` for a task-based service (or a helper process).
- Let `scripts/check-all.sh` use `PERRY_CACHE_DIR` (WI-116).
- Optional: wait for open terminals, or tell the user before the swap ends them.
- Optional: sign the releases, so that the checksum has a trust root.
