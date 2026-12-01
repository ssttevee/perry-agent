# WI-121: The environment of the executor service

- Status: in-progress
- Wave: 36
- Depends on: 115
- Path: `crates/perry-executor` (`service.rs`, `install.rs`, `config.rs`, `exec.rs`, `doctor.rs`), `docs/executors.md`
- Branch: ssttevee/executor-service-env

## Goal

An executor that runs as a service finds the same tools as the shell of the user who installed it. Today the launchd agent gets a fixed short `PATH` (`LAUNCHD_PATH`), so a tool that only `~/.zshrc` adds (for example Zig) is missing. The orchestrator had to edit the plist by hand on the Mac.

## Scope

- `config.toml` gets an optional table `[env]`. Each command (exec and terminal) gets these variables. A value can use `$PATH` (or `%PATH%` on Windows) to add to the old value. Example: `[env] ZIG = 'C:\Tools\Zig\zig.exe'`.
- `perry-executor install` writes the `PATH` of the shell that runs it into the service (launchd `EnvironmentVariables`, systemd `Environment=`), instead of the fixed list. Add the fixed list at the end, so the usual places stay. A new option `--no-capture-path` keeps the old behavior. Windows: the Scheduled Task already gets the user environment; write this in the docs.
- `perry-executor doctor` shows the `[env]` keys (not the values) and the `PATH` of the service.
- Keep old configs valid: no `[env]` table means no change.
- Update `docs/executors.md` (macOS, Linux and Windows sections).

## Acceptance criteria

- Unit tests for the `[env]` parse, the `$PATH` expansion and the plist and unit text with the captured `PATH`.
- `scripts/check-all.sh` passes (Linux). The orchestrator runs it on macOS and Windows with `run_on`.
- The orchestrator installs the service again on the Mac without a hand edit, and `doctor --dev` from the service environment finds Zig.

## Log

## Follow-ups
