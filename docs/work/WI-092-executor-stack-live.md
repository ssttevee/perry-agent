# WI-092: Stack, Linux executor image, docs and live checks

- Status: in-progress
- Wave: 25
- Depends on: 088, 089, 090, 091
- Path: `deploy/`, `docs/executors.md`, `README.md`
- Branch: ssttevee/executor-stack-live-checks

## Goal

Put executors into the stack, write the docs, and check the whole flow live with a native macOS executor and a Linux executor in a container. See `docs/design-v6.md` section 8.

## Scope

- Compose: publish the private executor listener; a profile `executors` with the service `executor-linux` from `docker/executor/Dockerfile` (token from the env, key in a volume, connects to the server on the compose network).
- The proxy (Caddy) lets `/executor/connect` past Authelia.
- A helper script `deploy/executor.sh` (make an enrollment token through the API, start the Linux executor, print the macOS commands).
- `docs/executors.md`: what executors are, install on macOS (build, enroll, run, an optional launchd plist), Linux (Docker and native), Windows (build, enroll, run as a scheduled task or service, Git for Windows), the private listener with LAN or Tailscale, the security notes.
- Live checks: a native macOS executor and the Linux container both online in Settings > Instance > Runners; a Hello session runs `run_on` on both (`uname -a`, a small build, `sync_back` of a generated file, a forced `.env`); a terminal on each runner; revoke ends the connection.

## Acceptance criteria

- The live checks pass and the log has the commands and the results.
- `scripts/check-all.sh` passes.

## Log
