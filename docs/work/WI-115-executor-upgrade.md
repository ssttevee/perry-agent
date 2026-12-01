# WI-115: Executor upgrade, protocol range and the cache dir

- Status: in-progress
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

## Follow-ups
