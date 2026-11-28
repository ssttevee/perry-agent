# WI-020: End-to-end stack with Authelia

- Status: todo
- Wave: 3
- Depends on: WI-010, WI-011, WI-012, WI-013
- Path: `deploy/`
- Branch: –

## Goal

Give a `docker compose` stack for a home lab: perry-server, Authelia (file users), and a reverse proxy, plus an end-to-end test script.

## Notes from earlier items

- WI-005: add a live test that runs the generated agent dir through a real pi (behind `PERRY_PI_BIN`).
- WI-007: test the runner image on amd64 and on a native Linux host. Pin the base image digests and Docker apt versions.

## Acceptance criteria

- The stack starts. A scripted test signs in, creates a workspace, starts a session with the fake pi or a real model key, and reads events.

## Log

## Follow-ups
