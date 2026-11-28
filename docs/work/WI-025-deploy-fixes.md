# WI-025: Server fixes for home-lab deployment

- Status: in-progress
- Wave: 5
- Depends on: WI-020, WI-024
- Path: `crates/perry-server`, `docker/server`, `deploy/`
- Branch: ssttevee/server-home-lab-fixes

## Goal

Fix the server gaps that the end-to-end stack (WI-020) and the app integration (WI-023) found, so that a home-lab user can run the stack without build switches.

## Scope

- Auth: add `auth.ca_file` (a PEM bundle) for the OIDC client, and use the system roots plus that file. Then remove `SERVER_NATIVE_ROOTS` from `docker/server/Dockerfile`, `deploy/compose.yaml` and `deploy/setup.sh`.
- Login redirect: a browser without a session on the proxy grant route, or on the main host, goes to the login flow and back. API clients still get JSON 401 (decide by `Accept` header).
- Runner containers: detect an image change and recreate the container on the next start; add a `recreate` admin operation; add an orphan clean-up (containers and volumes with the `perry.workspace` label and no workspace row) as a CLI subcommand of `perry-server`.
- Idle stop: hold an `ActivityGuard` while a session runs, so that the idle stop does not stop a runner during a long tool call (WI-023 follow-up).

## Acceptance criteria

- `deploy/e2e.sh` passes without `SERVER_NATIVE_ROOTS`.
- Tests for the CA file, the redirect rules, image change detection (fake Docker), orphan clean-up (fake Docker) and the activity guard.

## Log

## Follow-ups
