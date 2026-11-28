# WI-020: End-to-end stack with Authelia

- Status: in-progress
- Wave: 3
- Depends on: WI-010, WI-011, WI-012, WI-013
- Path: `deploy/`
- Branch: `ssttevee/authelia-e2e-stack`

## Goal

Give a `docker compose` stack for a home lab: perry-server, Authelia (file users), and a reverse proxy, plus an end-to-end test script.

## Notes from earlier items

- WI-005: add a live test that runs the generated agent dir through a real pi (behind `PERRY_PI_BIN`).
- WI-007: test the runner image on amd64 and on a native Linux host. Pin the base image digests and Docker apt versions.
- WI-013: run the server in a container on `perry-net`, or add a dev mode that reaches runners through published ports. A host process cannot resolve `perry-ws-<id>` on Docker Desktop.
- WI-013: add image-change detection and a `recreate` operation for runner containers, and an orphan clean-up command.
- WI-011: login state and desktop codes are in memory. A restart cancels sign-ins in progress. Run one server instance.
- WI-011: rate limit `/api/v1/auth/login` at the reverse proxy (see `docs/authelia.md`).
- WI-014: test that the client resyncs and shows the pending UI requests after a server restart.
- WI-019: the stack needs wildcard DNS and a wildcard TLS certificate for the proxy base domain, for example `*.apps.lab.example`. Test one proxied dev server through the stack.
- WI-021 and WI-023: run the server with `docs/perry-server.example.toml` as a base. `[proxy]` needs a resolver for Docker (`DockerResolver`) when `base_domain` is set.
- WI-023: test the `[proxy]` section through the real binary in the stack. No test did this yet.
- Add a server image (`docker/server/Dockerfile`), so that the server runs on `perry-net` and can reach `perry-ws-<id>` (WI-013 note). The server needs the Docker socket of the host to manage runner containers.

## Acceptance criteria

- The stack starts. A scripted test signs in, creates a workspace, starts a session with the fake pi or a real model key, and reads events.

## Log

## Follow-ups
