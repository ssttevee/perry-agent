# WI-121: The environment of the executor service

- Status: done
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

What I did:

- `config.toml` has an optional `[env]` table (`Config.env`). An empty table is not written. Old configs stay valid. `install` with a new `--token` keeps the old table.
- `ShellSpec` has an `env` field. `run_command` (exec), `spawn_pty` (terminal) and the `doctor` shell checks apply it. The executor sets `PERRY_CACHE_DIR`, `TERM` and `COLORTERM` after the table, so the table cannot change them.
- `$PATH` (Unix) and `%PATH%` (Windows, any case) in a value expand to the `PATH` of the executor process. `$PATH_X` is not a token. No other variable is expanded. An unset `PATH` is empty.
- `install` writes the `PATH` of the installing process into the launchd plist and the systemd unit. `service::merge_path` puts the fixed list after it and drops copies and empty entries. `--no-capture-path` keeps the old behavior (fixed list on macOS, no line on Linux). A Scheduled Task gets no `PATH` line.
- The systemd `PATH` line uses its own quote function (`%` doubles, `$` stays). `install` refuses a `PATH` with a control character or bytes that are not UTF-8.
- `doctor` shows the `[env]` keys (never the values) and the `PATH` that the service file sets. It reads this from the plist or unit file. It is the configured value, not the live `PATH` of the process. `doctor --dev` takes `ZIG` from `[env]` first.
- `config.toml` is now written with mode `0600` on Unix, because `[env]` can hold secrets. (Found in review.)
- `docs/executors.md`: new section "The environment of the service", and notes in the macOS, Linux and Windows sections.
- Tests: `[env]` parse (literal Windows path, old config, round trip, mode), `$PATH` expansion, a real command with the table, `merge_path`, plist and unit text with the captured `PATH`, readback of the `PATH` from the service text, the `doctor` env line (no values).

What I did not do:

- I could not build the Windows target on this Mac. `cargo check --target x86_64-pc-windows-msvc` fails in the C code of `ring` (no MSVC headers). The Windows code is the `%PATH%` branch of `expand_path_token` and its unit test in `exec.rs`. I read it with care. The orchestrator must run `scripts/check-all.sh` on Windows.
- I did not run `install` or `uninstall`, and I did not touch the live launchd agent.
- The Linux run of `scripts/check-all.sh` was not possible here. I ran it on this Mac (macOS): all steps passed.

What the orchestrator must check:

- Run `scripts/check-all.sh` on Windows (the `%PATH%` test) and Linux.
- On the Mac: run `perry-executor install` from a shell where Zig is on the `PATH`. Then `perry-executor doctor --dev` from the service environment must find Zig. Check the plist has your `PATH` first.

What the user must test:

- Windows: put `[env]` with `ZIG = 'C:\Tools\Zig\zig.exe'` in `config.toml`, restart the task, and run `doctor --dev`.
- A secret in `[env]` must not show in `doctor` output.

## Follow-ups

- `doctor` cannot show the live `PATH` of the running service. A later item can add a status command that the running executor answers.
- An `[env]` change needs a restart of the service. A later item can reload the config on a signal.

### 2026-12-01, orchestrator check on the Mac

- A repeat `install` failed with "Bootstrap failed: 5: Input/output error". The cause: `launchctl bootout` returns before the old job has stopped. I added a retry of `bootstrap` (20 tries, 500 ms apart) with two tests (commit "executor: try launchctl bootstrap again while the old job stops"). The failed tries still print the launchctl message once.
- After the fix, `install` from my shell wrote my shell `PATH` into the plist, with no hand edit. `doctor --dev` in the service environment finds Zig 0.17.0, Node and both toolchains.
- Not checked: Windows and Linux `check-all.sh` with `run_on` (the Windows executor is offline). This stays open for WI-117.
