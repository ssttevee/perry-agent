# WI-104: Executor binaries and one-command install

- Status: review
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

What I did:

- `perry-executor install`, `uninstall [--purge]` and `doctor` (`crates/perry-executor/src/{service,install,doctor}.rs`). `service.rs` has pure functions for the launchd plist, the systemd unit (system and user) and the Windows Task XML. A `System` trait does the side effects, so the unit tests use a fake.
- `install` enrolls (with `--token`), saves the CA file (`--ca-url`), and installs the service. A repeat without `--token` keeps the key. With a new `--token`, the old key and config move aside and come back when the new enrollment fails. The record of the service is in `service.toml` in the config directory.
- The server (`api/executors.rs`) now makes install commands from the server version: `curl ... install-executor.sh | sh -s -- --url ... --token ... [--ca-url ...]`, a PowerShell `& ([scriptblock]::Create(...))` command, and a `docker run` command. `EnrollmentCommands` has a new `docker` field (`serde(default)`, not sent when empty). This is the only server change. It reads `CARGO_PKG_VERSION` and does not touch `GET /api/v1/version` (WI-106).
- The Add runner dialog shows "Linux / macOS", "Windows (PowerShell)" and "Docker" rows with copy buttons.
- `scripts/release/executor.sh <target>` and `--installers` (stamps the version in the install scripts), `scripts/install-executor.sh`, `scripts/install-executor.ps1`, `.github/workflows/executor.yml`, and the "Quick install" section of `docs/executors.md`.

Checks I ran:

- Unit tests for the plist (`plutil -lint` in an integration test), the unit, the task XML, the paths, the fake-system install and uninstall, the doctor checks, and the server commands. `actionlint` and `shellcheck` pass.
- On this Mac: `scripts/install-executor.sh` with `PERRY_EXECUTOR_ARCHIVE` against the live stack, with `--ca-url http://<host LAN IP>:9080/perry-ca.crt`, a temporary `PERRY_EXECUTOR_HOME` and the service name `gg.perry.wi104`. The runner `wi104-mac` came online, `doctor` was all OK, a repeat install kept the key, and `uninstall --purge` removed the agent and the files. The runner entry on the live stack was revoked at the end.
- `x86_64-unknown-linux-musl` and `aarch64-unknown-linux-musl` build with `cargo-zigbuild` (see below).

What I did not do:

- `--labels` of the design: the enroll API has no labels, so a label needs a protocol and server change. See the follow-ups.
- A Windows service for an administrator shell. Windows uses only the Scheduled Task.
- Tests on Windows or Linux with systemd (no such host). The Windows paths compile only on Windows; I checked the text with unit tests.
- No `SHA256SUMS` in the workflow. Each archive has a `.sha256` file. WI-108 must join them into `SHA256SUMS`.
- No UI test for the new rows (the fixture has no commands text).

For the orchestrator to check:

- Build zig: the Linux builds need `cargo-zigbuild` 0.24 or newer. Version 0.18 passes a linker argument (`--fix-cortex-a53-843419`) that zig 0.17 refuses on aarch64. CI installs 0.24.1 and `ziglang` 0.15.1 from pip (not run here).
- `GET /api/v1/version` is not changed by me.

For the user to test (Windows and Linux):

- Windows: build or download the `.zip` for the CPU, set `PERRY_EXECUTOR_ARCHIVE` and `PERRY_EXECUTOR_SHA256SUMS`, then run `scripts/install-executor.ps1 --url <server> --token <token>` in PowerShell. Check: the Scheduled Task `gg.perry.executor` exists (`schtasks /Query /TN gg.perry.executor`), the runner is online, the log file `%APPDATA%\perry-executor\executor.log` has text, the task starts again after a sign-out and sign-in, and after `taskkill` of the program (restart on failure). Then run `perry-executor.exe doctor` and `perry-executor.exe uninstall --purge`. Also check a user name or path with a space or `&`. Check the one-line command of the dialog (the `Invoke-WebRequest | scriptblock` form passes `--url` as plain arguments).
- Linux: run the dialog command as a normal user and as root. Check `systemctl --user status gg.perry.executor` (or the system unit), `loginctl show-user $USER | grep Linger`, a reboot, and `uninstall --purge`.
- A private CA: use a dialog command with a CA URL (`deploy/lan.sh on`).

## Follow-ups

- `install --labels`: add optional user labels to the enroll request and validate them on the server (WI for protocol and server).
- A Windows service (administrator shell) as an option next to the Scheduled Task.
- `doctor`: a full authenticated handshake check (now it checks the key file and `GET /api/v1/version` with the CA).
- WI-108: join the `.sha256` files and the installers into `SHA256SUMS`, and add the `executor.yml` call to `release.yml`.
- The installers do not stop a running service before they replace the binary on Windows (they rename the old file). A first-class `perry-executor upgrade` can stop and start the service.
