# WI-007: Runner container image (DinD)

- Status: done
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

### Plan (Codex plan review, accepted with changes)

- Build stage: `rust:1.100.0-bookworm`. `RUSTUP_TOOLCHAIN=1.100.0` stops rustup from reading `rust-toolchain.toml`, so no wasm32 download. BuildKit cache mounts replace cargo-chef (simpler, the runner has no dependencies yet).
- Runtime: `node:22.23.5-bookworm`. pi 1.7.0 (build arg `PI_VERSION`), installed with `npm install -g --ignore-scripts`.
- Docker Engine from the signed Docker apt repo (`docker-ce`, `containerd.io`, buildx, compose). Not version-pinned. Tested: Docker 29.10.1, containerd 2.4.2, compose 5.8.1, iptables 1.8.9 (nft).
- `tini` is PID 1. `entrypoint.sh` is the supervisor. It clears stale pid and socket files, sets up cgroup v2, starts `dockerd`, waits for `docker info`, and runs `perry-runner`. Stub mode (`PERRY_RUNNER_STUB=1`, the image default) runs `sleep infinity`, because the binary only prints a version and exits.
- Declined from the plan: pinning apt package versions and image digests (record the tested versions instead), and testing amd64 (no amd64 host here).

### Done

- Added `docker/runner/{Dockerfile,entrypoint.sh,smoke-test.sh,README.md}` and a root `.dockerignore`.
- Smoke test passes on Docker Desktop (macOS arm64, Docker 29.8.2): build, start, inner `hello-world`, `pi --version` (1.7.0), `docker compose version`, `docker kill` and `docker start` (stale file cleanup), clean `docker stop` (exit code 0 in 2 s).
- Image size: 1,609,462,388 bytes (about 1.6 GB, arm64).

### Review (Codex, `gpt-6.1-terra`)

- Fixed: cgroup `mkdir` failure no longer aborts startup (warning, skip).
- Fixed: shutdown uses one shared deadline (`PERRY_STOP_TIMEOUT`, default 40 s). The runner gets half. Note that `docker stop` uses 10 s by default, so the server (WI-013) must set a stop timeout of 45 s or more.
- Fixed: the readiness check uses the inner socket and the `default` context, not `DOCKER_HOST`.
- Fixed: the smoke test captures output before `grep` (no SIGPIPE with `pipefail`). The stop timeout is 60 s.
- Fixed: the log now has the smoke test result and image size.

### Not done

- amd64 build and test. Only arm64 ran.
- Native Linux host test. Only Docker Desktop ran.
- No second review round (the fixes were small).

## Follow-ups

- WI-012: remove `PERRY_RUNNER_STUB=1` from the Dockerfile when the runner daemon exists.
- WI-013: create the container with `--privileged`, the two volumes, and a stop timeout of 45 s or more.
- Pin Docker apt versions and base image digests for release builds.
- Test amd64 and a native Linux host. Test with Sysbox later.
- The image is large (1.6 GB). Consider a slimmer base or a split of toolchains later.
