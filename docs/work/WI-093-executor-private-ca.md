# WI-093: Executor enroll with a private CA

- Status: in-progress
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

## Follow-ups
