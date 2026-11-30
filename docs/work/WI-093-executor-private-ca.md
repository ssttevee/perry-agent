# WI-093: Executor enroll with a private CA

- Status: done
- Wave: 26
- Depends on: 092
- Path: `crates/perry-executor`, `crates/perry-server/src/api/executors.rs`, `deploy/`, `docs/executors.md`
- Branch: ssttevee/executor-private-ca-enrollment

## Goal

A user enrolled a Windows executor against the local stack (private CA, LAN mode) with the command from Settings > Instance > Runners. It failed with `enroll: cannot reach the server: error sending request for url (...)`. The real cause (the machine does not trust the private CA) was not in the message. The commands on the Runners page also do not tell the user to get the CA and pass `--ca-cert`.

## Scope

- `perry-executor`: every error that wraps a `reqwest`, `tungstenite`, `rustls` or IO error shows the full `source()` chain (for example `... : invalid peer certificate: UnknownIssuer`). This applies to `enroll` and to the connect loop of `run`. When the cause is an unknown issuer, add a hint: "the server uses a CA that this machine does not trust; pass --ca-cert <file>".
- Server: when the instance uses a private CA, the enrollment commands include the CA step:
  - If a download URL for the CA is configured (for example `PERRY_EXECUTOR_CA_URL`, which `deploy/lan.sh` sets to `http://<ip>:<ca port>/perry-ca.crt`), each command first downloads the CA (curl on macOS and Linux, `Invoke-WebRequest` on Windows) and passes `--ca-cert` with that file.
  - Decide with the plan how the server knows about a private CA when there is no download URL (for example a config path to the CA file, and a note in the answer that tells the user to copy it). Keep it simple.
- The UI shows the new commands without code changes if the API shape stays the same. If a field is added (for example a note), show it on the Runners page.
- `deploy/lan.sh` sets the new variable for the server in LAN mode, and clears it in `off`.
- `docs/executors.md`: the private CA step for macOS, Linux and Windows.

## Acceptance criteria

- A unit test shows that an enroll against a TLS server with an unknown CA gives an error text with the cause and the `--ca-cert` hint.
- Server tests for the commands with and without the CA URL.
- `scripts/check-all.sh` passes.
- Live: with LAN mode on, the commands from the Runners page enroll a second macOS executor from a clean `PERRY_EXECUTOR_HOME` (no manual CA step). Revoke it after the check.

## Log

What I did:

- Executor: `format_error_chain` in `error.rs` shows the full `source()` chain. It adds the hint `the server uses a CA that this machine does not trust; pass --ca-cert <file>` when a cause is `UnknownIssuer`. `enroll` and the connect loop of `run` use it. Test: `tests/private_ca.rs` enrolls against a local TLS server with an unknown CA (rcgen and tokio-rustls as dev-dependencies).
- Server: `PERRY_EXECUTOR_CA_URL` (`[api] executor_ca_url`) adds a CA download to each command (curl, `Invoke-WebRequest`). `PERRY_EXECUTOR_CA_FILE` (`executor_ca_file`) is for a server without a download URL. The answer then has the new optional field `note`, and the Runners page shows it. The URL wins when both are set. An empty variable is ignored.
- The CA file goes to `~/.perry-executor/<host>_<port>/ca.crt` (`%USERPROFILE%` on Windows). One directory for each server, because `enroll` stores the path in `config.toml`.
- All values in the commands are quoted (POSIX and PowerShell). A failed download or enroll stops `run`. Unit tests cover no CA, URL, file, quotes and directory names.
- `deploy/lan.sh on` sets `PERRY_EXECUTOR_CA_URL` in the env file (the bind address, or the LAN address when the bind is 0.0.0.0). `off` restores the local env file, so the variable is gone. `compose.yaml` passes the variable to the server.
- `docs/executors.md`: private CA section with the steps for macOS, Linux and Windows, and the fingerprint advice.
- A codex review found 3 real points: one CA path for all servers, an empty compose variable that hid the config value, and the CA URL host in LAN mode. All three are fixed.

What I did not do:

- I did not run `deploy/lan.sh on` or `off` on the live stack. I checked the syntax with `bash -n` only. I added the CA URL line to the live `compose.env` by hand, the same line that `on` writes.
- I did not test the Windows command in PowerShell. I wrote it with `$ErrorActionPreference` and `$LASTEXITCODE` and checked it by reading only.
- The CA download uses plain HTTP. See the follow-ups.

Live results (LAN mode on, new server image built from this branch, `perry-executor-linux-1` and the existing macOS executor not touched):

- I got an admin session cookie with a scripted Authelia login. `POST /executors/enrollments` returned the new commands with the CA download.
- The macOS command ran with a clean `HOME` and a clean `PERRY_EXECUTOR_HOME`, and no manual CA step. It downloaded the CA, enrolled as `ca-check`, and `run` connected (`connected to the server as ca-check`).
- `enroll` without `--ca-cert` now fails with `... client error (Connect): invalid peer certificate: UnknownIssuer (the server uses a CA that this machine does not trust; pass --ca-cert <file>)`.
- I stopped the executor and revoked `ca-check` (`DELETE /executors/{id}`). The temporary files are removed.

## Follow-ups

- Run `deploy/lan.sh on` and `off` on a test stack, to check the `compose.env` handling and the rollback with the new variable.
- Test the Windows command on a Windows machine.
- The CA download uses HTTP. Consider a fingerprint option, for example `--ca-sha256`, so that the executor can check the file.
- Make `deploy/executor.sh` and the Docker executor service use the same CA URL.
