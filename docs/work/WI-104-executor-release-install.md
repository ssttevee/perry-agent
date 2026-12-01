# WI-104: Executor binaries and one-command install

- Status: in-progress
- Wave: 30
- Depends on: —
- Path: `crates/perry-executor`, `scripts/release/executor*`, `scripts/install-executor.sh`, `scripts/install-executor.ps1`, `.github/workflows/executor.yml`, the Add runner dialog in `ui/perry-ui/src/views/settings/`, the install section of `docs/executors.md`
- Branch: ssttevee/executor-release-install

## Goal

See `docs/design-v7.md` sections 3, 4 and 5. A user must be able to set up a runner on Linux, macOS or Windows with one copy-paste command from the Add runner dialog.

## Scope

- Release binaries for the six targets of design-v7 section 4. Linux uses musl (static). Check that the dependencies allow it (TLS: rustls; no OpenSSL).
- `perry-executor install`, `uninstall [--purge]` and `doctor` as in design-v7 section 5. Keep `enroll` and `run` as they are. The service runs `perry-executor run` and writes a log file. The install command is safe to run again (it replaces the service and keeps the key unless a new token is given).
- `scripts/install-executor.sh` (Linux and macOS) and `scripts/install-executor.ps1` (Windows): detect the OS and the CPU, download the archive from `https://github.com/ssttevee/perry-agent/releases/download/v<version>/`, check the SHA-256 against `SHA256SUMS`, install to `~/.local/bin` (or `%LOCALAPPDATA%\Perry\bin`), and run `perry-executor install` with the given arguments. A `--version` option and a `PERRY_EXECUTOR_ARCHIVE` override (a local file) make a test without a release possible.
- `scripts/release/executor.sh <target>`: build and package one target, with the name of design-v7 section 4.
- `.github/workflows/executor.yml` (`workflow_call` and `workflow_dispatch`): a matrix on native runners (Linux musl with `cross` or `cargo-zigbuild`, `macos-14` for both macOS targets, `windows-latest` for both Windows targets). Upload the archives as workflow artifacts.
- The Add runner dialog: after the token is made, show tabs or rows with copy buttons for "Linux / macOS", "Windows (PowerShell)" and "Docker". The commands use the server URL of the client, the token, and the CA URL when the server has one (`PERRY_EXECUTOR_CA_URL`, WI-093). The server must give the release version, so that the commands download the matching binaries (`GET /api/v1/version` has it).
- `docs/executors.md`: put the one-command install first. Keep the manual steps after it.

## Acceptance criteria

- Unit tests for the service file text (launchd plist, systemd unit, Task Scheduler XML or command) and for the doctor checks.
- On this Mac: `perry-executor install` with a local archive (`PERRY_EXECUTOR_ARCHIVE`) against the live stack makes a launchd agent that connects; `uninstall --purge` removes it. Do not touch `~/Library/Application Support/perry-executor-test`; use another data directory and another name. Uninstall it at the end.
- The `x86_64-unknown-linux-musl` and `aarch64-unknown-linux-musl` builds pass locally (for example `cargo zigbuild` installed in a local directory, or in Docker).
- `actionlint` passes. Write what the user must test on Windows.
- `scripts/check-all.sh` passes.

## Log

## Follow-ups
