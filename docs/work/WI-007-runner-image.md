# WI-007: Runner container image (DinD)

- Status: in-progress
- Wave: 1
- Depends on: WI-001
- Path: `docker/runner`
- Branch: `ssttevee/runner-container-image`

## Goal

Build the container image for a workspace runner (design section 8).

## Scope

- Multi-stage `Dockerfile`:
  - a build stage that builds `perry-runner` (the binary is a stub until WI-012; build whatever `crates/perry-runner` produces),
  - a runtime stage on a Debian bookworm base with Docker Engine (`dockerd`, CLI, compose plugin), Node 22, pi (pinned version, `npm install -g --ignore-scripts`), git, openssh-client, ripgrep, build-essential, python3, curl, jq.
- An entrypoint script that starts `dockerd` in the background, waits until `docker info` works, and then runs `perry-runner` (or a `sleep infinity` fallback if the runner binary is a stub).
- Env defaults: `PI_CODING_AGENT_DIR=/ws/.agent`. Volumes `/ws` and `/var/lib/docker`.
- A `docker/runner/README.md` with build and run commands, including `--privileged` and the two volumes.
- A smoke test script `docker/runner/smoke-test.sh` that builds the image, starts it, runs `docker run hello-world` inside it, runs `pi --version` inside it, and removes it.
- Multi-arch notes (arm64 and amd64).

## Out of scope

- Creating containers from the server (WI-013).
- Sysbox (later hardening).

## Acceptance criteria

- The smoke test passes on the local Docker.
- Image size is noted in the log.

## Log

## Follow-ups
